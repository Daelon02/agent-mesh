use super::*;
use serde_json::Value;
use std::{env, path::PathBuf, process::Stdio};
use tokio::{
    fs,
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const FRAME_LIMIT: usize = 8 * 1024 * 1024;
pub(super) const TEXT_LIMIT: usize = 32 * 1024 * 1024;

pub(super) struct Client {
    pub kind: ProviderKind,
    pub dir: PathBuf,
    pub binary: Option<PathBuf>,
    pub(super) managed: PathBuf,
}

fn info(kind: ProviderKind) -> AppResult<(&'static str, &'static str, &'static str)> {
    match kind {
        ProviderKind::Gemini => Ok((
            "agy",
            "AGENT_MESH_AGY_PATH",
            "Check AGENT_MESH_AGY_PATH or clear it and click Login to install Antigravity CLI.",
        )),
        ProviderKind::ClaudeDesktop => Ok((
            "claude",
            "AGENT_MESH_CLAUDE_PATH",
            "Check AGENT_MESH_CLAUDE_PATH or clear it and click Login to install Claude Code.",
        )),
        _ => Err(AppError::Validation(
            "Unsupported subscription client".into(),
        )),
    }
}

pub(super) async fn usable(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    #[cfg(windows)]
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return false;
    }
    let Ok(meta) = fs::metadata(path).await else {
        return false;
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if meta.permissions().mode() & 0o111 == 0 {
            return false;
        }
    }
    meta.is_file()
}

pub(super) fn managed_path(root: &Path, kind: ProviderKind) -> AppResult<PathBuf> {
    let name = info(kind)?.0;
    Ok(std::path::absolute(root)?
        .join("bin")
        .join(format!("{name}{}", env::consts::EXE_SUFFIX)))
}

// None is the only case in which automatic installation is allowed.
pub(super) async fn discover(
    kind: ProviderKind,
    managed: &Path,
    override_path: Option<&Path>,
) -> AppResult<Option<PathBuf>> {
    let (name, var, help) = info(kind)?;
    if let Some(path) = override_path.map(Path::to_owned).or_else(|| {
        env::var_os(var)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }) {
        return if usable(&path).await {
            Ok(Some(path))
        } else {
            Err(failure(help))
        };
    }
    if usable(managed).await {
        return Ok(Some(managed.to_owned()));
    }
    let file = format!("{name}{}", env::consts::EXE_SUFFIX);
    let mut dirs = Vec::new();
    if let Some(home) =
        env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
    {
        dirs.push(home.join(".local/bin"));
        if name == "agy" {
            dirs.push(home.join(".antigravity/bin"));
            dirs.push(home.join(".gemini/bin"));
        }
    }
    if let Some(path) = env::var_os("PATH") {
        dirs.extend(env::split_paths(&path));
    }
    for dir in dirs {
        let path = dir.join(&file);
        if usable(&path).await {
            return Ok(Some(path));
        }
    }
    Ok(None)
}

impl SubscriptionProvider {
    /// Use a specific installed native client instead of PATH discovery.
    pub fn with_executable(mut self, path: &Path) -> Self {
        self.client.binary = Some(path.to_owned());
        self
    }
}

impl Client {
    pub fn new(root: &Path, id: AgentId, kind: ProviderKind) -> AppResult<Self> {
        let (name, _, _) = info(kind)?;
        Ok(Self {
            kind,
            dir: root.join("clients").join(name).join(id.to_string()),
            binary: None,
            managed: managed_path(root, kind)?,
        })
    }

    pub(super) async fn find(&self) -> AppResult<Option<PathBuf>> {
        discover(self.kind, &self.managed, self.binary.as_deref()).await
    }
    pub async fn command(&self) -> AppResult<Command> {
        let path = self
            .find()
            .await?
            .ok_or_else(|| failure("Click Login to install the subscription client."))?;
        self.command_at(&path).await
    }
    pub(super) async fn command_at(&self, path: &Path) -> AppResult<Command> {
        fs::create_dir_all(&self.dir).await?;
        let mut cmd = Command::new(path);
        cmd.current_dir(&self.dir)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        cmd.creation_flags(0x08000000); // CREATE_NO_WINDOW

        // Keep OS/browser/keyring settings. Do not inherit API, gateway or cloud billing overrides.
        for (key, _) in env::vars_os() {
            let name = key.to_string_lossy().to_ascii_uppercase();
            if [
                "ANTHROPIC_",
                "CLAUDE_",
                "GEMINI_",
                "GOOGLE_",
                "AGY_",
                "ANTIGRAVITY_",
                "AWS_",
                "CLOUDSDK_",
                "AZURE_",
                "VERTEX_",
                "OPENAI_",
                "AGENT_MESH_",
            ]
            .iter()
            .any(|p| name.starts_with(p))
                || matches!(name.as_str(), "CLAUDECODE" | "NODE_OPTIONS" | "GCP_PROJECT")
            {
                cmd.env_remove(key);
            }
        }
        Ok(cmd)
    }
}

pub(super) struct Pipe {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}
impl Pipe {
    pub fn spawn(cmd: &mut Command) -> AppResult<Self> {
        let mut child = cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn()?;
        let input = child
            .stdin
            .take()
            .ok_or_else(|| failure("Missing client input"))?;
        let output = BufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| failure("Missing client output"))?,
        );
        Ok(Self {
            child,
            input,
            output,
        })
    }
    pub async fn send(&mut self, msg: Value) -> AppResult<()> {
        let mut bytes =
            serde_json::to_vec(&msg).map_err(|_| failure("Cannot encode client request"))?;
        bytes.push(b'\n');
        self.input.write_all(&bytes).await?;
        self.input.flush().await?;
        Ok(())
    }
    pub async fn read(&mut self) -> AppResult<Value> {
        let mut line = Vec::new();
        loop {
            let bytes = timeout(Duration::from_secs(210), self.output.fill_buf())
                .await
                .map_err(|_| failure("Local client timed out"))??;
            if bytes.is_empty() {
                return Err(failure(
                    "Client stopped unexpectedly. Check the CLI version and login.",
                ));
            }
            let end = bytes.iter().position(|b| *b == b'\n');
            let len = end.unwrap_or(bytes.len());
            if len + line.len() > FRAME_LIMIT {
                return Err(failure("Client record too large"));
            }
            line.extend_from_slice(&bytes[..len]);
            self.output.consume(len + usize::from(end.is_some()));
            if end.is_some() {
                if line.iter().all(u8::is_ascii_whitespace) {
                    line.clear();
                    continue;
                }
                return serde_json::from_slice(&line)
                    .map_err(|_| failure("Invalid local client response"));
            }
        }
    }
    pub async fn stop(mut self) {
        drop(self.input);
        if timeout(Duration::from_millis(500), self.child.wait())
            .await
            .is_err()
        {
            let _ = self.child.kill().await;
        }
    }
}
