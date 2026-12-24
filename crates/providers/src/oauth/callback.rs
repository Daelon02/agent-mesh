use super::{
    auth,
    config::{endpoint, ProviderConfig},
    AppResult,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    process::Command,
    time::timeout,
};
use url::Url;

const LIMIT: Duration = Duration::from_secs(180);
const MAX_REQUEST: usize = 16 * 1024;

fn random_value() -> AppResult<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| auth("OS randomness unavailable"))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}
pub(super) fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}
pub(super) struct Grant {
    pub code: String,
    pub verifier: String,
    pub redirect: String,
    pub issued_client: Option<String>,
    pub nonce: String,
}

pub(super) async fn browser(url: Url) -> AppResult<()> {
    if url.scheme() != "https" {
        return Err(auth("HTTPS is required for browser login"));
    }
    #[cfg(windows)]
    let mut command = {
        let mut cmd = Command::new("rundll32.exe");
        cmd.arg("url.dll,FileProtocolHandler");
        cmd
    };
    #[cfg(target_os = "macos")]
    let mut command = Command::new("open");
    #[cfg(not(any(windows, target_os = "macos")))]
    let mut command = Command::new("xdg-open");
    let mut child = command
        .arg(url.as_str())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| auth("Cannot start the default browser"))?;
    tokio::spawn(async move {
        let _ = child.wait().await;
    });
    Ok(())
}

pub(super) async fn authorize<F: std::future::Future<Output = AppResult<()>>>(
    config: &ProviderConfig,
    open: impl FnOnce(Url) -> F,
) -> AppResult<(Grant, TcpStream)> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, config.callback_port))
        .await
        .map_err(|_| auth("Cannot bind OAuth callback port"))?;
    let host = listener.local_addr()?.to_string();
    let redirect = format!("http://{host}/callback");
    let verifier = random_value()?;
    let state = random_value()?;
    let nonce = random_value()?;
    let mut url = endpoint(&config.authorize_url)?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &redirect)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256");
        if !config.scopes.is_empty() {
            query.append_pair("scope", &config.scopes.join(" "));
        }
        if let Some(aud) = &config.audience {
            query.append_pair("audience", aud);
        }
        if config.oidc_issuer.is_some() {
            query.append_pair("nonce", &nonce);
        }
        query.extend_pairs(&config.extra_auth_params);
    }
    open(url).await?;
    let (code, issued_client, browser) =
        timeout(LIMIT, receive(listener, &state, &host))
            .await
            .map_err(|_| auth("Login timed out. Try Login again."))??;
    Ok((
        Grant {
            code,
            verifier,
            redirect,
            issued_client,
            nonce,
        },
        browser,
    ))
}

async fn receive(
    listener: TcpListener,
    state: &str,
    host: &str,
) -> AppResult<(String, Option<String>, TcpStream)> {
    loop {
        let (mut socket, _) = listener.accept().await?;
        let Ok(Ok(raw)) = timeout(Duration::from_secs(4), headers(&mut socket)).await else {
            continue;
        };
        let Some(result) = parse(&raw, state, host) else {
            let _ = socket
                .write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n")
                .await;
            continue;
        };
        match result {
            Ok((code, client)) => return Ok((code, client, socket)),
            Err(error) => {
                finish(socket, false).await;
                return Err(error);
            }
        }
    }
}

// The browser only shows success after the token exchange and keyring write.
// No callback parameters or provider errors are reflected into the page.
pub(super) async fn finish(mut socket: TcpStream, success: bool) {
    let (status, title, message) = if success {
        (
            "200 OK",
            "Signed in",
            "You can close this tab and return to Agent Mesh.",
        )
    } else {
        (
            "400 Bad Request",
            "Sign-in failed",
            "Return to Agent Mesh for details and try again.",
        )
    };
    let Ok(nonce) = random_value() else { return };
    let html = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Agent Mesh · {title}</title>
<script nonce="{nonce}">history.replaceState(null, "", "/complete")</script>
<style nonce="{nonce}">body{{background:#0d141e;color:#e9eff9;font:16px system-ui;margin:15vh auto;padding:2rem;max-width:32rem}}b{{color:#61e2c1}}p{{color:#b4c5d9}}</style>
<b>Agent Mesh</b><h1>{title}</h1><p>{message}</p></html>"#
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nReferrer-Policy: no-referrer\r\n\
         Content-Security-Policy: default-src 'none'; script-src 'nonce-{nonce}'; style-src 'nonce-{nonce}'; frame-ancestors 'none'; base-uri 'none'\r\n\
         Connection: close\r\n\r\n{html}",html.len()
    );
    let _ = timeout(
        Duration::from_secs(2),
        socket.write_all(response.as_bytes()),
    )
    .await;
}

async fn headers(stream: &mut TcpStream) -> AppResult<String> {
    let mut buf = Vec::new();
    let mut chunk = [0; 1024];
    while buf.len() < MAX_REQUEST {
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        let offset = buf.len().saturating_sub(3);
        buf.extend_from_slice(&chunk[..n]);
        if buf[offset..].windows(4).any(|w| w == b"\r\n\r\n") {
            return String::from_utf8(buf).map_err(|_| auth("Invalid callback encoding"));
        }
    }
    Err(auth("Invalid callback request"))
}

fn parse(raw: &str, expected: &str, host: &str) -> Option<AppResult<(String, Option<String>)>> {
    let mut lines = raw.split("\r\n");
    let path = lines
        .next()?
        .strip_prefix("GET ")?
        .split_whitespace()
        .next()?;
    let query = path.strip_prefix("/callback?")?;
    let mut hosts = lines
        .take_while(|l| !l.is_empty())
        .filter_map(|line| line.split_once(':'))
        .filter(|(key, _)| key.eq_ignore_ascii_case("host"))
        .map(|(_, v)| v.trim());
    if hosts.next() != Some(host) || hosts.next().is_some() {
        return None;
    }
    let mut state = None;
    let mut code = None;
    let mut client = None;
    let mut declined = false;
    for (k, v) in url::form_urlencoded::parse(query.as_bytes()) {
        let field = match k.as_ref() {
            "state" => &mut state,
            "code" => &mut code,
            "client_id" => &mut client,
            "error" => {
                declined = true;
                continue;
            }
            _ => continue,
        };
        if field.replace(v.into_owned()).is_some() {
            return Some(Err(auth("Duplicate callback parameter")));
        }
    }
    if state.as_deref() != Some(expected) {
        return Some(Err(auth("OAuth state mismatch")));
    }
    if declined {
        return Some(Err(auth("Authorization declined")));
    }
    Some(
        code.filter(|v| !v.is_empty())
            .map(|v| (v, client))
            .ok_or_else(|| auth("Missing authorization code")),
    )
}
