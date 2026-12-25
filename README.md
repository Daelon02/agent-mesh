# Agent Mesh

Native desktop multi-agent workspace built in Rust (`iced` + Tokio + SQLite) for running isolated conversations across **ChatGPT**, **Claude**, **Gemini**, and **Antigravity**, linking agents within and across projects, and managing routing via an interactive graph and Mission Control inbox.

---

## Requirements

- **Rust** (stable toolchain with Cargo, edition 2021+): install via [rustup.rs](https://rustup.rs/)
- **Git**
- **OS:** Windows 10/11, macOS, or Linux *(Linux requires a running Secret Service daemon for OS keyring storage)*

---

## Clone & Build

```bash
git clone https://github.com/Daelon02/agent-mesh.git
cd agent-mesh
cargo build --release --bin agent-mesh
```

The compiled binary is created at:
- **Windows:** `target/release/agent-mesh.exe`
- **macOS / Linux:** `target/release/agent-mesh`

---

## Run

```bash
cargo run --release --bin agent-mesh
```

Or launch the built executable directly from `target/release/`.

---

## Verification & Tests

```bash
cargo fmt --all -- --check
cargo clippy --workspace --tests -- -D warnings
cargo test --release
```

---

## Data Directory & Environment Variables

By default, Agent Mesh stores its SQLite database (`agent_mesh.db`), level-separated logs (`logs/info.log`, `logs/warning.log`, `logs/error.log`), and local configuration in:

| OS | Default Data Directory |
| :--- | :--- |
| Windows | `%LOCALAPPDATA%\agent-mesh` |
| macOS | `~/Library/Application Support/agent-mesh` |
| Linux | `$XDG_DATA_HOME/agent-mesh` or `~/.local/share/agent-mesh` |

Optional environment overrides:
- `AGENT_MESH_DATA_DIR` — custom data directory path
- `AGENT_MESH_OAUTH_CONFIG` — custom path to `oauth_providers.json`
- `AGENT_MESH_CHROME_PATH` — custom path to Google Chrome executable
- `AGENT_MESH_ANTIGRAVITY_URL` — default loopback bridge URL for Antigravity

---

## Contributing & Security

- **Contributing:** See [CONTRIBUTING.md](CONTRIBUTING.md) and [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md). All changes to `main` require a Pull Request, passing CI checks, and maintainer approval.
- **Security:** Please report vulnerabilities privately as described in [SECURITY.md](SECURITY.md).

## License

Dual-licensed under either of:

- [MIT License](LICENSE-MIT)
- [Apache License, Version 2.0](LICENSE-APACHE)

at your option.
