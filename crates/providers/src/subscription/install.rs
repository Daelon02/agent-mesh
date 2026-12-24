//! Install only on interactive Login. No shell, admin rights, PATH edits or vendor scripts.
use super::*;
use reqwest::{Client as Http, Response, Url};
use serde::Deserialize;
use sha2::{Digest, Sha256, Sha512};
use std::{
    collections::HashMap,
    env::consts::{ARCH, EXE_SUFFIX, OS},
    path::PathBuf,
};
use tempfile::TempPath;
use tokio::{
    fs,
    io::{AsyncWriteExt, BufWriter},
    sync::Mutex,
};

static GOOGLE: Mutex<()> = Mutex::const_new(());
static CLAUDE: Mutex<()> = Mutex::const_new(());
const MAX_FILE: u64 = 768 * 1024 * 1024;
const MAX_METADATA: usize = 256 * 1024;
const NETWORK: &str = "Cannot download the official CLI. Check your connection and retry Login.";
const INVALID: &str = "Invalid CLI release metadata. Update Agent Mesh or retry Login.";
const UNSUPPORTED: &str = "No native subscription client available for this platform.";
const INTEGRITY: &str = "CLI download failed integrity verification. Retry Login.";

#[derive(Deserialize)]
struct GoogleManifest {
    url: String,
    sha512: String,
}
#[derive(Deserialize)]
struct ClaudeManifest {
    platforms: HashMap<String, ClaudeBuild>,
}
#[derive(Deserialize)]
struct ClaudeBuild {
    binary: String,
    checksum: String,
}

struct Release {
    url: Url,
    checksum: String,
    archive: bool,
}

fn platform(kind: ProviderKind, os: &str, arch: &str) -> AppResult<String> {
    let google = kind == ProviderKind::Gemini;
    let os = match os {
        "macos" => "darwin",
        "windows" if !google => "win32",
        "linux" | "windows" => os,
        _ => return Err(failure(UNSUPPORTED)),
    };
    let cpu = match arch {
        "x86_64" if google => "amd64",
        "x86_64" => "x64",
        "aarch64" => "arm64",
        _ => return Err(failure(UNSUPPORTED)),
    };
    if google {
        return Ok(format!("{os}_{cpu}"));
    }
    let suffix = if cfg!(target_env = "musl") && os == "linux" {
        "-musl"
    } else {
        ""
    };
    Ok(format!("{os}-{cpu}{suffix}"))
}

fn parse_url(value: &str) -> AppResult<Url> {
    Url::parse(value)
        .ok()
        .filter(|u| {
            u.scheme() == "https"
                && u.host_str().is_some()
                && u.username().is_empty()
                && u.password().is_none()
                && u.fragment().is_none()
        })
        .ok_or_else(|| failure(INVALID))
}

fn google_release(bytes: &[u8]) -> AppResult<Release> {
    let m: GoogleManifest = serde_json::from_slice(bytes).map_err(|_| failure(INVALID))?;
    let url = parse_url(&m.url)?;
    let prefix = parse_url(env!("AGENT_MESH_AGY_ARTIFACTS"))?;
    if url.origin() != prefix.origin()
        || !url.path().starts_with(prefix.path())
        || !valid_hash(&m.sha512, 128)
    {
        return Err(failure(INVALID));
    }
    let archive = url.path().ends_with(".tar.gz");
    if cfg!(windows) && !url.path().ends_with(".exe") {
        return Err(failure(INVALID));
    }
    Ok(Release {
        url,
        checksum: m.sha512,
        archive,
    })
}
fn valid_hash(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn claude_version(bytes: &[u8]) -> AppResult<&str> {
    let v = std::str::from_utf8(bytes)
        .map_err(|_| failure(INVALID))?
        .trim();
    if v.split('.').count() != 3
        || !v.split('.').all(|part| {
            !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()) && part.len() <= 10
        })
    {
        return Err(failure(INVALID));
    }
    Ok(v)
}

async fn get(http: &Http, url: Url) -> AppResult<Response> {
    let response = http.get(url).send().await.map_err(|_| failure(NETWORK))?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(failure(NETWORK));
    }
    Ok(response)
}

async fn metadata(http: &Http, url: Url) -> AppResult<Vec<u8>> {
    let mut response = get(http, url).await?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| failure(NETWORK))? {
        if bytes.len() + chunk.len() > MAX_METADATA {
            return Err(failure(INVALID));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

async fn release(http: &Http, kind: ProviderKind) -> AppResult<Release> {
    let target = platform(kind, OS, ARCH)?;
    if kind == ProviderKind::Gemini {
        let manifest = parse_url(&format!("{}{target}.json", env!("AGENT_MESH_AGY_RELEASES")))?;
        return google_release(&metadata(http, manifest).await?);
    }
    let base = env!("AGENT_MESH_CLAUDE_RELEASES");
    let bytes = metadata(http, parse_url(&format!("{base}latest"))?).await?;
    let version = claude_version(&bytes)?;
    let dir = format!("{base}{version}/");
    let bytes = metadata(http, parse_url(&format!("{dir}manifest.json"))?).await?;
    let mut manifest: ClaudeManifest =
        serde_json::from_slice(&bytes).map_err(|_| failure(INVALID))?;
    let build = manifest
        .platforms
        .remove(&target)
        .ok_or_else(|| failure(UNSUPPORTED))?;
    if build.binary != format!("claude{EXE_SUFFIX}") || !valid_hash(&build.checksum, 64) {
        return Err(failure(INVALID));
    }
    Ok(Release {
        url: parse_url(&format!("{dir}{target}/{}", build.binary))?,
        checksum: build.checksum,
        archive: false,
    })
}

fn staged(dir: &Path) -> AppResult<(std::fs::File, TempPath)> {
    Ok(tempfile::Builder::new()
        .prefix(".agent-mesh-")
        .suffix(EXE_SUFFIX)
        .tempfile_in(dir)?
        .into_parts())
}

async fn download<D: Digest>(
    mut response: Response,
    dir: PathBuf,
    checksum: &str,
    report: &LoginProgress<'_>,
) -> AppResult<TempPath> {
    if response.content_length().is_some_and(|len| len > MAX_FILE) {
        return Err(failure(INTEGRITY));
    }
    let (file, path) = tokio::task::spawn_blocking(move || staged(&dir))
        .await
        .map_err(|_| failure("Cannot stage CLI"))??;
    let mut file = BufWriter::with_capacity(256 * 1024, fs::File::from_std(file));
    let mut digest = D::new();
    let mut total = 0;
    let mut last_percent = 0;
    let length = response.content_length().filter(|n| *n > 0);
    while let Some(chunk) = response.chunk().await.map_err(|_| failure(NETWORK))? {
        total += chunk.len() as u64;
        if total > MAX_FILE {
            return Err(failure(INTEGRITY));
        }
        digest.update(&chunk);
        file.write_all(&chunk).await?;
        if let Some(length) = length {
            let percent = (100 * total / length).min(100) as u8;
            if percent >= last_percent + 2 {
                report(LoginStage::DownloadPercent(percent));
                last_percent = percent;
            }
        }
    }
    file.flush().await?;
    file.get_ref().sync_all().await?;
    drop(file);
    report(LoginStage::Verifying);
    let actual: String = digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if total == 0 || !actual.eq_ignore_ascii_case(checksum) {
        return Err(failure(INTEGRITY));
    }
    Ok(path)
}

#[cfg(any(unix, test))]
fn unpack(archive: TempPath, dir: &Path) -> AppResult<TempPath> {
    let gz = flate2::read::GzDecoder::new(std::fs::File::open(&archive)?);
    for entry in tar::Archive::new(gz).entries()? {
        let mut entry = entry?;
        if entry.path()?.as_ref() != Path::new("antigravity") {
            continue;
        }
        if !entry.header().entry_type().is_file() || entry.size() > MAX_FILE {
            return Err(failure(INTEGRITY));
        }
        let (mut file, path) = staged(dir)?;
        if std::io::copy(&mut entry, &mut file)? != entry.size() {
            return Err(failure(INTEGRITY));
        }
        file.sync_all()?;
        return Ok(path);
    }
    Err(failure(INTEGRITY))
}

async fn publish(path: TempPath, destination: PathBuf) -> AppResult<()> {
    tokio::task::spawn_blocking(move || match path.persist_noclobber(&destination) {
        Ok(()) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(AppError::Io(e.error)),
    })
    .await
    .map_err(|_| failure("Cannot install CLI"))?
}

impl Client {
    pub(super) async fn ensure_installed(&self, report: &LoginProgress<'_>) -> AppResult<()> {
        report(LoginStage::CheckingClient);
        let lock = if self.kind == ProviderKind::Gemini {
            &GOOGLE
        } else {
            &CLAUDE
        };
        let _guard = lock.lock().await;
        if self.find().await?.is_some() {
            return Ok(());
        }
        report(LoginStage::Downloading);
        self.install(report).await.map_err(|err| match err {
            AppError::Io(_) => failure(
                "Cannot install CLI. Check free space and permissions in the app data folder.",
            ),
            other => other,
        })
    }

    async fn install(&self, report: &LoginProgress<'_>) -> AppResult<()> {
        let http = Http::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(20))
            .read_timeout(Duration::from_secs(90))
            .timeout(Duration::from_secs(900))
            .build()
            .map_err(|_| failure(NETWORK))?;
        let release = release(&http, self.kind).await?;
        let dir = self
            .managed
            .parent()
            .ok_or_else(|| failure("Missing CLI directory"))?
            .to_owned();
        fs::create_dir_all(&dir).await?;
        let response = get(&http, release.url).await?;
        let payload = if self.kind == ProviderKind::Gemini {
            download::<Sha512>(response, dir.clone(), &release.checksum, report).await?
        } else {
            download::<Sha256>(response, dir.clone(), &release.checksum, report).await?
        };
        let path = if release.archive {
            #[cfg(unix)]
            {
                tokio::task::spawn_blocking(move || unpack(payload, &dir))
                    .await
                    .map_err(|_| failure(INTEGRITY))??
            }
            #[cfg(not(unix))]
            {
                return Err(failure(INVALID));
            }
        } else {
            payload
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).await?;
        }
        let mut check = self.command_at(&path).await?;
        let status = timeout(Duration::from_secs(30), check.arg("--version").status()).await;
        if !matches!(status,Ok(Ok(s)) if s.success()) {
            return Err(failure(
                "The downloaded CLI could not start on this system.",
            ));
        }
        publish(path, self.managed.clone()).await?;
        if !process::usable(&self.managed).await {
            return Err(failure(
                "Cannot launch installed CLI. Check the app data folder.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn release_metadata_is_restricted_to_vendor_paths() -> AppResult<()> {
        assert_eq!(
            platform(ProviderKind::Gemini, "windows", "x86_64")?,
            "windows_amd64"
        );
        assert_eq!(
            platform(ProviderKind::ClaudeDesktop, "macos", "aarch64")?,
            "darwin-arm64"
        );
        assert_eq!(claude_version(b"2.1.3\n")?, "2.1.3");
        for input in ["../x", "2.1.4/../../", "2.1.", "<html>"] {
            assert!(claude_version(input.as_bytes()).is_err());
        }
        let manifest =
            |url: &str, hash: &str| serde_json::json!({"url":url,"sha512":hash}).to_string();
        let url = format!("{}test/client.exe", env!("AGENT_MESH_AGY_ARTIFACTS"));
        let hash = "a".repeat(128);
        assert!(google_release(manifest(&url, &hash).as_bytes()).is_ok());
        for bad in [
            url.replace("https:", "http:"),
            url.replace("test", "../../../../other"),
            url.replace("://", "://invalid.invalid/"),
        ] {
            assert!(google_release(manifest(&bad, &hash).as_bytes()).is_err());
        }
        assert!(google_release(manifest(&url, "").as_bytes()).is_err());
        Ok(())
    }

    #[test]
    fn unpack_only_the_expected_unix_binary() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let (file, path) = staged(dir.path())?;
        let gz = flate2::write::GzEncoder::new(file, flate2::Compression::fast());
        let mut tar = tar::Builder::new(gz);
        for (name, bytes) in [("other", "ignored"), ("antigravity", "client")] {
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o755);
            h.set_size(bytes.len() as u64);
            tar.append_data(&mut h, name, bytes.as_bytes())?;
        }
        drop(tar.into_inner()?.finish()?);
        let bin = unpack(path, dir.path())?;
        assert_eq!(std::fs::read_to_string(bin)?, "client");
        assert!(!dir.path().join("other").exists());
        Ok(())
    }

    #[tokio::test]
    async fn broken_override_never_triggers_download() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let p =
            SubscriptionProvider::new(dir.path(), AgentId(Uuid::new_v4()), ProviderKind::Gemini)?
                .with_executable(&dir.path().join("missing"));
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        assert!(p
            .login_with_progress(&|s| {
                let _ = tx.send(s);
            })
            .await
            .is_err());
        assert_eq!(rx.try_recv(), Ok(LoginStage::CheckingClient));
        assert!(rx.try_recv().is_err());
        assert!(!p.client.managed.exists());
        Ok(())
    }

    #[tokio::test]
    async fn bad_digest_discards_payload_and_publication_never_overwrites() -> AppResult<()> {
        use tokio::net::TcpListener;
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let server = async {
            use tokio::io::AsyncReadExt;
            let (mut socket, _) = listener.accept().await?;
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") && headers.len() < 4096 {
                headers.push(socket.read_u8().await?);
            }
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc")
                .await?;
            AppResult::Ok(())
        };
        let http = crate::http_client()?;
        let (served, result) = tokio::join!(
            server,
            get(
                &http,
                Url::parse(&format!("http://{addr}/")).map_err(|_| failure(INVALID))?
            )
        );
        served?;
        assert!(
            download::<Sha256>(result?, dir.path().into(), &"0".repeat(64), &|_| {})
                .await
                .is_err()
        );
        assert!(std::fs::read_dir(dir.path())?.next().is_none());
        let dest = dir.path().join("client");
        for input in ["first", "second"] {
            let (file, path) = staged(dir.path())?;
            drop(file);
            fs::write(&path, input).await?;
            publish(path, dest.clone()).await?;
        }
        assert_eq!(fs::read_to_string(&dest).await?, "first");
        Ok(())
    }

    #[tokio::test]
    #[ignore = "downloads the two official clients into temporary storage and checks --version"]
    async fn vendor_install_smoke() -> AppResult<()> {
        let root = tempfile::tempdir()?;
        let run = |kind| {
            let dir = root.path();
            async move {
                let client = Client::new(dir, AgentId(Uuid::new_v4()), kind)?;
                client
                    .install(&|stage| eprintln!("{kind:?} {stage:?}"))
                    .await?;
                assert_eq!(client.find().await?.as_ref(), Some(&client.managed));
                client
                    .ensure_installed(&|s| assert_eq!(s, LoginStage::CheckingClient))
                    .await?;
                eprintln!("{kind:?} OK");
                AppResult::Ok(())
            }
        };
        let (g, c) = tokio::join!(run(ProviderKind::Gemini), run(ProviderKind::ClaudeDesktop));
        g?;
        c
    }
}
