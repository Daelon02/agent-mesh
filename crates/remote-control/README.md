# Agent Mesh Remote Control

The desktop hosts the browser UI, HTTPS API and WebSocket. Access is off by default. The desktop must remain open. The server uses TLS 1.3 by default, including on upgrades from older settings. Pair existing browsers again after upgrading.

## Connect a browser

1. Open **Settings → Remote Control** on the computer running Agent Mesh.
2. Keep **TLS (HTTPS/WSS)** on and select the interface. **This device only** binds IPv4 loopback. **VPN / Tailscale only** binds one assigned address in `100.64.0.0/10` and fails closed when none exists. **Local Network (LAN)** listens on all IPv4 interfaces. Specify a free port, choose 7, 30 (default) or 90 days, then press **Apply**.
3. Choose an address reachable from the phone. Selecting a LAN address changes the links only. Use the same address, port and browser profile when returning.
4. Use **Show QR** or **Copy Pairing Link**. Each link is single-use and expires after 90 seconds. At most three are live. **Hide QR** and **New QR** invalidate all unused links. **Copy URL** copies just the address.
5. Before accepting the local certificate, compare the SHA-256 fingerprint shown by the browser certificate viewer with the value on the desktop. If verification is unavailable or it differs, stop. A page served by an impostor can also display forged digits. The short comparison code alone cannot authenticate the page.
6. Compare the six digits on both screens under **Trusted devices**. Requests expire in five minutes. Check the key binding, choose the narrowest appropriate scope, then press **Trust** only for your own request. Reject unexpected requests.
7. Use **Revoke access** to disconnect one browser. **Rotate Token** revokes all approvals for devices and outstanding links. **Off → Apply** stops listening without forgetting approved devices.

## Security boundaries

- Use a private VPN and restrict inbound traffic with the host firewall. Do not expose the port to the internet. The VPN address range alone cannot verify which software owns an interface. Disabling TLS allows plaintext HTTP and WS. LAN browsers without WebCrypto can then use cookie-only pairing, which does not resist traffic interception.
- The local TLS identity uses P-256 with a key in the OS keyring under `remote_control_tls_key`. The certificate covers localhost, loopback and discovered private LAN and VPN IPv4 addresses. Changes to this set or renewal can change the fingerprint. Recheck it at each browser warning. The pure Rust TLS provider [rustls-rustcrypto](https://github.com/RustCrypto/rustls-rustcrypto) is pre-release and its authors caution against production use.
- HTTPS requires a browser key. A non-exportable WebCrypto private key lives in IndexedDB in the browser origin. This protects against copying a cookie alone. It does not protect a compromised browser or operating system. Clearing browser data requires another pairing.
- **Full access** includes all chats. **Approvals only** allows agent names, pending decisions and the approve/reject actions without previews or history. **Projects** restricts resources by the owning agent’s workspace, independent of sidebar grouping. Both endpoints of a visible edge must be allowed. An empty project selection grants access to no chats. Scope changes close active sockets and invalidate unused challenges for that browser.
- The desktop keyring stores trusted credential digests, public keys, expiry, scope and pairing metadata under `remote_control_trusted_devices`. The private generation secret `remote_control_server_token` invalidates old records upon rotation. It never grants browser access. Audit events omit prompts, credentials, key material, links and comparison codes.

## Shared drafts and attachments

Use **+** in a chat to pick photos or browse files. You can also drop files into the chat or paste an image into the composer. The desktop stores one shared draft per chat, including unsent files. Wait for the saved indicator before switching devices. If two editors change the same draft, choose which version to keep. Sending the shared draft clears it on both devices.

Each message accepts up to six files, 12 MiB total and 256 KiB of extracted text. Supported formats match the desktop client (JPEG, PNG, GIF, WebP, BMP, UTF-8 text and code, text-based PDF and DOCX). For a scan, attach a screenshot. Images require an image-capable provider. Browser uploads use the same chat database and provider pipeline as desktop messages.

Tap a thumbnail to view the image. Pinch, scroll or use the zoom controls. Tap a document to read and copy the extracted text. PDF and DOCX text becomes available after sending. **Download** saves the original file when available. Older messages may retain only a thumbnail.

## Session and API behavior

- The client removes the ticket fragment from the URL and posts `ticket` and `pubkey` (base64url DER SPKI) to `/api/v1/auth/pair`. The ticket is consumed under a lock. The response sets an HttpOnly, SameSite=Strict cookie with Secure and a host-only prefix on HTTPS. HTTP 202 means desktop approval is pending. Poll `GET /api/v1/auth/status` for this device only.
- The six-digit code uses SHA-256 over the uppercase colon-separated certificate fingerprint (empty for HTTP), SPKI bytes and the SHA-256 digest of the raw ticket. Interpret the result as a big-endian unsigned integer modulo one million and left-pad with zeroes.
- For each protected request, including reads and file downloads, POST to `/api/v1/auth/challenge` using the device cookie. Sign the UTF-8 string `mesh-v1\n{nonce}\n{METHOD}\n{path}` with ECDSA P-256 and SHA-256. Send the nonce in `X-Mesh-Nonce` and the base64url raw signature in `X-Mesh-Signature`. Nonces are single-use for 30 seconds. TLS provides body integrity.
- For WSS, make a signed POST to `/api/v1/auth/ws-ticket`. Use the returned `ws_ticket` once within 30 seconds as the `mesh.<ws_ticket>` WebSocket subprotocol with the same credential. Credentials never appear in URL queries.
- The server allows up to 32 entries including up to eight pending requests. Nine consecutive invalid pairing attempts from an IP within one minute trigger HTTP 429. Foreign browser origins are rejected. The client count reflects open WebSockets, including multiple tabs.
- Read `GET /api/v1/chats/{id}/draft` for text, attachments, revision, files_version and instance. Include the returned instance in the `X-Mesh-Instance` header for each draft write. Under that chat, use `PATCH /draft/{revision}` for JSON text, `PUT /draft/{revision}` to replace text and files with multipart form data, or `POST /draft/{revision}/send` to submit the saved version. A stale revision or server instance returns HTTP 412. Fetch the current draft before resolving a conflict. Read files at `GET /draft/{files_version}/files/{ordinal}/{kind}` with kind `original` or `preview`. The socket event `DraftChanged` carries the chat ID and revision only.
- Read `GET /api/v1/snapshot` for projects, agents, models, chats, runs, approvals and edges. Read `GET /api/v1/chats/{id}/messages` for committed messages and forwarding lineage.
- Create chats with `POST /api/v1/chats` (agent_id, title). Under `/api/v1/chats/{id}`, use `POST /messages` (prompt), `POST /cancel` or `PATCH /model` (model or null for the agent default).
- Use `POST /api/v1/forward`, `POST /api/v1/approvals/approve` or `POST /api/v1/approvals/reject` with source_message_id and edge_id. Forwarding and approval also accept target_chat_id.
- Send multipart form data to `POST /api/v1/chats/{id}/attachments` with one or more `file` parts and optional `prompt`. History lists attachment names, sizes, image flags and zero-based ordinals. Use authenticated `GET /api/v1/messages/{id}/attachments/{ordinal}/{kind}` with `thumbnail`, `preview` or `download` to fetch content on demand.
- Subscribe to `/ws/v1` and refresh the snapshot and current history on reconnect or a `Resync` event. Live deltas are transient. The committed answer is authoritative.
