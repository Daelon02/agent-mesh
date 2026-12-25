//! Stable releases only. Network metadata never supplies a path or an executable command.
use super::{settings, Msg};
use iced::Task;
use reqwest::{redirect, Client, Response};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{path::PathBuf, time::Duration};
use tokio::io::AsyncWriteExt;

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
const LATEST: &str = env!("AGENT_MESH_RELEASES_API");
const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
const MAX_METADATA: usize = 1024 * 1024;
const MAX_INSTALLER: u64 = 512 * 1024 * 1024;
const NETWORK: &str = "Download failed";
const INVALID: &str = "Installer verification failed";
const WRITE: &str = "Cannot save installer";
const CHECK: &str = "Could not check GitHub Releases. Try again later.";
type Result<T> = std::result::Result<T, &'static str>;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
}

#[derive(Clone)]
pub struct Installer {
    pub name: String,
    version: Version,
    size: u64,
    digest: String,
}

fn filename(v: &Version, os: &str, arch: &str) -> Option<String> {
    match (os, arch) {
        ("windows", "x86_64") => Some(format!("Agent-Mesh-{v}-Windows-x64.exe")),
        ("macos", "aarch64") => Some(format!("Agent-Mesh-{v}-macOS-arm64.pkg")),
        ("macos", "x86_64") => Some(format!("Agent-Mesh-{v}-macOS-x86_64.pkg")),
        ("linux", "x86_64") => Some(format!("agent-mesh_{v}_amd64.deb")),
        ("linux", "aarch64") => Some(format!("agent-mesh_{v}_arm64.deb")),
        _ => None,
    }
}

fn select(release: Release, current: &str, os: &str, arch: &str) -> Result<Option<Installer>> {
    let version =
        Version::parse(release.tag_name.strip_prefix('v').ok_or(CHECK)?).map_err(|_| CHECK)?;
    if release.draft || release.prerelease || !version.pre.is_empty() || !version.build.is_empty() {
        return Err(CHECK);
    }
    if version <= Version::parse(current).map_err(|_| CHECK)? {
        return Ok(None);
    }
    const MISSING: &str = "No verified installer for this platform.";
    let name = filename(&version, os, arch).ok_or(MISSING)?;
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == name && (1..=MAX_INSTALLER).contains(&a.size))
        .ok_or(MISSING)?;
    let digest = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(MISSING)?
        .to_ascii_lowercase();
    Ok(Some(Installer {
        name,
        version,
        size: asset.size,
        digest,
    }))
}

fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .user_agent(concat!("Agent-Mesh/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .redirect(redirect::Policy::custom(|attempt| {
            let target = attempt.url();
            if attempt.previous().len() <= 3
                && target.scheme() == "https"
                && matches!(
                    target.host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| NETWORK)
}

async fn check(current: &str) -> Result<Option<Installer>> {
    let mut response = client()
        .map_err(|_| CHECK)?
        .get(LATEST)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| CHECK)?;
    if !response.status().is_success() {
        return Err(CHECK);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| CHECK)? {
        if chunk.len() > MAX_METADATA - bytes.len() {
            return Err(CHECK);
        }
        bytes.extend_from_slice(&chunk);
    }
    select(
        serde_json::from_slice(&bytes).map_err(|_| CHECK)?,
        current,
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

async fn save(mut response: Response, folder: PathBuf, installer: &Installer) -> Result<PathBuf> {
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK);
    }
    let dest = folder.join(&installer.name);
    let temp = tokio::task::spawn_blocking(move || tempfile::NamedTempFile::new_in(folder))
        .await
        .map_err(|_| WRITE)?
        .map_err(|_| WRITE)?;
    let (file, path) = temp.into_parts();
    let mut out = tokio::fs::File::from_std(file);
    let mut remaining = installer.size;
    let mut sha = Sha256::new();
    while let Some(bytes) = response.chunk().await.map_err(|_| NETWORK)? {
        remaining = remaining.checked_sub(bytes.len() as u64).ok_or(INVALID)?;
        sha.update(&bytes);
        out.write_all(&bytes).await.map_err(|_| WRITE)?;
    }
    out.flush().await.map_err(|_| WRITE)?;
    drop(out);
    if remaining != 0 || hex::encode(sha.finalize()) != installer.digest {
        return Err(INVALID);
    }
    tokio::task::spawn_blocking(move || {
        path.persist_noclobber(&dest).map_err(|e| {
            if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                "File already exists. Choose another folder."
            } else {
                WRITE
            }
        })?;
        Ok(dest)
    })
    .await
    .map_err(|_| WRITE)?
}

async fn download(installer: Installer) -> Result<Option<PathBuf>> {
    let Some(folder) = rfd::AsyncFileDialog::new().pick_folder().await else {
        return Ok(None);
    };
    fetch(&installer, folder.path().to_owned()).await.map(Some)
}

async fn fetch(installer: &Installer, folder: PathBuf) -> Result<PathBuf> {
    let url = format!(
        "{REPOSITORY}/releases/download/v{}/{}",
        installer.version, installer.name
    );
    let response = client()?
        .get(url)
        .timeout(Duration::from_secs(300))
        .send()
        .await
        .map_err(|_| NETWORK)?;
    save(response, folder, installer).await
}

#[derive(Default)]
pub enum State {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Installer, Option<&'static str>),
    Downloading(Installer),
    Saved(PathBuf),
    Failed(&'static str),
}

#[derive(Clone)]
pub enum Input {
    Check,
    Checked(Result<Option<Installer>>),
    Download,
    Finished(Result<Option<PathBuf>>),
    OpenFolder,
}

impl State {
    pub fn available(&self) -> bool {
        matches!(
            self,
            Self::Available(..) | Self::Downloading(_) | Self::Saved(_)
        )
    }

    pub fn apply(&mut self, input: Input) -> Task<Msg> {
        match input {
            Input::Check if !matches!(self, Self::Checking | Self::Downloading(_)) => {
                *self = Self::Checking;
                return Task::perform(check(CURRENT), |r| Msg::Update(Input::Checked(r)));
            }
            Input::Checked(result) if matches!(self, Self::Checking) => {
                *self = match result {
                    Ok(Some(asset)) => Self::Available(asset, None),
                    Ok(None) => Self::Current,
                    Err(message) => Self::Failed(message),
                };
            }
            Input::Download => {
                if let Self::Available(asset, _) = self {
                    let task =
                        Task::perform(download(asset.clone()), |r| Msg::Update(Input::Finished(r)));
                    *self = Self::Downloading(asset.clone());
                    return task;
                }
            }
            Input::Finished(result) => {
                if let Self::Downloading(asset) = self {
                    *self = match result {
                        Ok(Some(path)) => Self::Saved(path),
                        other => Self::Available(asset.clone(), other.err()),
                    };
                }
            }
            Input::OpenFolder => {
                if let Self::Saved(path) = self {
                    let mut folder = path.clone();
                    folder.pop();
                    return Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || settings::open_folder(folder))
                                .await
                                .map_err(|_| WRITE.to_owned())?
                                .map_err(super::error)
                        },
                        |r| Msg::Settings(settings::Input::FolderOpened(r)),
                    );
                }
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::error::Error;

    fn release() -> Release {
        Release {
            tag_name: "v0.10.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "Agent-Mesh-0.10.0-Windows-x64.exe".into(),
                size: 4,
                digest: Some(format!("sha256:{}", hex::encode(Sha256::digest(b"test")))),
            }],
        }
    }

    #[test]
    fn stable_version_and_platform_must_match() -> std::result::Result<(), Box<dyn Error>> {
        let pick = |r| select(r, "0.9.9", "windows", "x86_64");
        assert!(pick(release())?.is_some());
        for current in ["0.10.0", "1.0.0"] {
            assert!(select(release(), current, "windows", "x86_64")?.is_none());
        }
        let v = Version::parse("0.10.0")?;
        for (os, arch, name) in [
            ("linux", "x86_64", "agent-mesh_0.10.0_amd64.deb"),
            ("macos", "aarch64", "Agent-Mesh-0.10.0-macOS-arm64.pkg"),
            ("macos", "x86_64", "Agent-Mesh-0.10.0-macOS-x86_64.pkg"),
        ] {
            assert_eq!(filename(&v, os, arch).as_deref(), Some(name));
            assert!(select(release(), "0.1.0", os, arch).is_err());
        }
        for tag in ["v2.0.0-beta.1", "v1.0.0/other", "latest"] {
            assert!(pick(Release {
                tag_name: tag.into(),
                ..release()
            })
            .is_err());
        }
        assert!(pick(Release {
            draft: true,
            ..release()
        })
        .is_err());
        assert!(pick(Release {
            prerelease: true,
            ..release()
        })
        .is_err());
        let mut unverified = release();
        unverified.assets[0].digest = None;
        assert!(pick(unverified).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn only_publish_verified_bytes_and_never_replace_a_file(
    ) -> std::result::Result<(), Box<dyn Error>> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let url = format!("http://{}", listener.local_addr()?);
        let router = axum::Router::new()
            .route("/ok", axum::routing::get(|| async { "test" }))
            .route("/wrong", axum::routing::get(|| async { "nope" }))
            .route("/short", axum::routing::get(|| async { "abc" }))
            .route("/extra", axum::routing::get(|| async { "abcde" }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await });
        let folder = tempfile::tempdir()?;
        let asset = select(release(), "0.1.0", "windows", "x86_64")?.ok_or("installer")?;
        let retrieve = |p: &str| reqwest::get(format!("{url}/{p}"));
        for route in ["wrong", "short", "extra"] {
            assert_eq!(
                save(retrieve(route).await?, folder.path().into(), &asset).await,
                Err(INVALID)
            );
            assert_eq!(std::fs::read_dir(folder.path())?.count(), 0);
        }
        let file = save(retrieve("ok").await?, folder.path().into(), &asset).await?;
        assert_eq!(std::fs::read(&file)?, b"test");
        std::fs::write(&file, b"keep")?;
        assert!(save(retrieve("ok").await?, folder.path().into(), &asset)
            .await
            .is_err());
        assert_eq!(std::fs::read(file)?, b"keep");
        server.abort();
        Ok(())
    }

    #[tokio::test]
    #[ignore = "Downloads the latest public installer to a temporary directory without running it"]
    async fn public_release_round_trip() -> std::result::Result<(), Box<dyn Error>> {
        let folder = tempfile::tempdir()?;
        let asset = check("0.0.0").await?.ok_or("no public release")?;
        let path = fetch(&asset, folder.path().into()).await?;
        assert_eq!(std::fs::metadata(path)?.len(), asset.size);
        Ok(())
    }
}
