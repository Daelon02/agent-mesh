# Agent Mesh Remote Control

The desktop process runs the HTTP and WebSocket server. Browser assets are compiled into the executable. No build step for the web UI, internet-facing relay or separate database is required.

## Connect a browser

1. Open **Settings → Remote Control** on the computer running Agent Mesh.
2. Select **This device only** for a browser on the same computer, or **Local Network & Tailscale** for another device. Choose a free TCP port (default 8787) and press **Apply**.
3. Select a reachable address. For a phone, use the computer’s LAN or VPN address. The loopback address always points to the device opening the link.
4. Scan **Show QR** or open the link from **Copy Pairing Link**. **Copy URL** alone opens the login page, where you can paste the pairing link or its token.
5. Compare the six digits on the phone with the request under **Trusted devices** on the computer. Choose **Trust** only if they match and you initiated the request. Reject unknown requests. Requests expire after five minutes.
6. Keep Agent Mesh open. Reopen the same address in the same browser profile for up to 90 days. Clearing cookies, changing browsers or connecting from an older release requires a new pairing.

Use **Revoke access** to disconnect a single browser, including its live sockets. **Rotate Token** invalidates all links, pending requests and trusted browsers. **Off → Apply** stops the listener and disables startup while retaining approved browsers.

LAN mode binds every IPv4 interface. Selecting an address changes the link and QR only. HTTP and WebSocket traffic has no built-in TLS. Restrict inbound traffic to trusted peers with the host firewall, preferably over Tailscale or WireGuard. Do not forward the port to the public internet. A paired device can see all projects and send messages using the desktop accounts. Treat pairing links, clipboard contents and visible QR codes as credentials.

## Shared drafts and attachments

Use **+** in a chat to pick photos or browse files. You can also drop files into the chat or paste an image into the composer. The desktop stores one shared draft per chat, including unsent files. Wait for the saved indicator before switching devices. If two editors change the same draft, choose which version to keep. Sending the shared draft clears it on both devices.

Each message accepts up to six files, 12 MiB total and 256 KiB of extracted text. Supported formats match the desktop client (JPEG, PNG, GIF, WebP, BMP, UTF-8 text and code, text-based PDF and DOCX). For a scan, attach a screenshot. Images require an image-capable provider. Browser uploads use the same chat database and provider pipeline as desktop messages.

Tap a thumbnail to view the image. Pinch, scroll or use the zoom controls. Tap a document to read and copy the extracted text. PDF and DOCX text becomes available after sending. **Download** saves the original file when available. Older messages may retain only a thumbnail.

## Session and API behavior

- The server stores its 32-byte random credential in the OS keyring as `remote_control_server_token`. Settings persist only the access mode and port. The shared key survives an ordinary restart.
- The browser removes the URL fragment and posts its token to `/api/v1/auth/pair`. The server sets an HttpOnly, SameSite=Strict cookie for this profile. A pending request receives HTTP 202 and can poll `GET /api/v1/auth/status`. Only the native desktop can grant access. The pairing token alone never authorizes the chat API or WebSocket.
- The OS keyring stores the approved credential digests and device metadata under `remote_control_trusted_devices`. Only approved device credentials are accepted as cookies or Bearer tokens. A copied credential can represent the same browser. The platform and pairing IP are informational.
- The server allows up to 32 entries including up to eight pending requests. Nine consecutive invalid pairing attempts from an IP within one minute trigger HTTP 429. Foreign browser origins are rejected. The client count reflects open WebSockets, including multiple tabs.
- Read `GET /api/v1/chats/{id}/draft` for text, attachments, revision, files_version and instance. Include the returned instance in the `X-Mesh-Instance` header for each draft write. Under that chat, use `PATCH /draft/{revision}` for JSON text, `PUT /draft/{revision}` to replace text and files with multipart form data, or `POST /draft/{revision}/send` to submit the saved version. A stale revision or server instance returns HTTP 412. Fetch the current draft before resolving a conflict. Read files at `GET /draft/{files_version}/files/{ordinal}/{kind}` with kind `original` or `preview`. The socket event `DraftChanged` carries the chat ID and revision only.
- Read `GET /api/v1/snapshot` for projects, agents, models, chats, runs, approvals and edges. Read `GET /api/v1/chats/{id}/messages` for committed messages and forwarding lineage.
- Create chats with `POST /api/v1/chats` (agent_id, title). Under `/api/v1/chats/{id}`, use `POST /messages` (prompt), `POST /cancel` or `PATCH /model` (model or null for the agent default).
- Use `POST /api/v1/forward`, `POST /api/v1/approvals/approve` or `POST /api/v1/approvals/reject` with source_message_id and edge_id. Forwarding and approval also accept target_chat_id.
- Send multipart form data to `POST /api/v1/chats/{id}/attachments` with one or more `file` parts and optional `prompt`. History lists attachment names, sizes, image flags and zero-based ordinals. Use authenticated `GET /api/v1/messages/{id}/attachments/{ordinal}/{kind}` with `thumbnail`, `preview` or `download` to fetch content on demand.
- Subscribe to `/ws/v1` and refresh the snapshot and current history on reconnect or a `Resync` event. Live deltas are transient. The committed answer is authoritative.
