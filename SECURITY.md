# Security Policy

## Supported Versions

Only the latest state of the `main` branch is actively supported with security updates.

## Reporting a Vulnerability

**Please do not report security vulnerabilities through public GitHub issues or pull requests.**

Instead, report vulnerabilities privately using **GitHub Private Vulnerability Reporting**:

1. Open the **Security** tab of `Daelon02/agent-mesh`.
2. Select **Advisories** -> **Report a vulnerability**.
3. Provide a clear description of the issue, affected components, reproduction steps, and potential impact.

You can expect an acknowledgment within **72 hours**. Once verified, we will coordinate a fix and disclosure timeline with you.

## Security Architecture Highlights

- **Credential isolation:** OAuth grants, API keys, MCP server secrets, and Remote Control TLS/device keys are stored exclusively in the OS Keyring (`SecretStore`), never in SQLite or log files.
- **Remote Control zero-trust defaults:** Disabled by default (opt-in), TLS 1.3 enabled by default, VPN/Tailscale-only binding option (`100.64.0.0/10`), 90-second single-use pairing tickets, WebCrypto ECDSA P-256 device key binding with per-request nonces, and per-device access scopes.
- **Tool execution boundaries:** MCP servers run without shell interpolation, with cleared child environments and explicit approval policies (`AskInInbox` / `Auto`).
- **Log hygiene:** Logs are split by level (`info.log`, `warning.log`, `error.log`) with sensitive credential redaction.
