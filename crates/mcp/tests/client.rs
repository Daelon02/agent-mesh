use axum::{
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use core_domain::*;
use mcp::{import_local, marketplace, registry::Registry, McpClient};
use serde_json::{json, Value};
use std::{fs, sync::Arc, time::Duration};
use storage::{InMemorySecretStore, SecretStore};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;
fn server() -> McpServerConfig {
    McpServerConfig {
        id: McpServerId(Uuid::new_v4()),
        name: "search".into(),
        description: String::new(),
        transport: McpTransport::Stdio {
            command: "node".into(),
            args: vec![],
            env_secret_keys: Default::default(),
        },
    }
}
fn missing() -> AppError {
    AppError::Validation("fixture".into())
}
async fn listen(app: Router) -> AppResult<String> {
    let l = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    let base = format!("http://{}", l.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(l, app).await;
    });
    Ok(base)
}
#[tokio::test]
async fn registry_pages_metadata_and_encoded_latest() -> AppResult<()> {
    let url=listen(Router::new().fallback(get(|uri:Uri|async move{
 let entry=json!({"server":{"name":"org.test/search","description":"search","version":"1","packages":[{"registryType":"npm","identifier":"@org/search","environmentVariables":[{"name":"TEST_FIELD","isRequired":true}]}],"remotes":[{"type":"streamable-http","url":"https://example.org","headers":[{"name":"Authorization"}]}]}});
 if uri.path()=="/v0.1/servers/org.test%2Fsearch/versions/latest"{return Json(entry)}
 match uri.query(){
 Some("search=a+b&limit=30")=>Json(json!({"servers":[entry],"metadata":{"nextCursor":"next+"}})),
 Some("search=a+b&limit=30&cursor=next%2B")=>Json(json!({"servers":[],"metadata":{}})),
 _=>Json(Value::Null)
 }
 }))).await?;
    let registry = Registry::at(&url)?;
    let p = registry.search("a b", None).await?;
    assert_eq!(p.servers.len(), 1);
    assert!(registry
        .search("a b", p.next_cursor.as_deref())
        .await?
        .servers
        .is_empty());
    let latest = registry.latest("org.test/search").await?;
    let configs = latest.configs();
    assert_eq!(configs.len(), 2);
    assert!(matches!(
        &configs[0].transport,
        McpTransport::Http {
            auth_secret_key: Some(_),
            ..
        }
    ));
    assert!(
        matches!(&configs[1].transport,McpTransport::Stdio{env_secret_keys,..} if env_secret_keys.contains_key("TEST_FIELD"))
    );
    Ok(())
}
#[test]
fn marketplaces_and_local_sources_discard_values() -> AppResult<()> {
    for src in [
        json!("./plugins/dev"),
        json!({"source":"local","path":"./plugins/dev"}),
    ] {
        let raw =
            json!({"plugins":[{"name":"Dev","source":src},{"name":"escape","source":"../bad"}]});
        let items = marketplace::parse("owner/repo", raw.to_string().as_bytes())?;
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, "plugins/dev");
    }
    let dir = tempfile::tempdir()?;
    let home = dir.path();
    let marker = Uuid::new_v4().to_string();
    let json =
        json!({"mcpServers":{"one":{"command":"node","env":{"EXAMPLE":marker}}}}).to_string();
    let toml=format!("[mcp_servers.two]\nurl='https://example.org'\n[mcp_servers.two.http_headers]\nAuthorization='{marker}'");
    let anti=json!({"mcpServers":{"three":{"serverUrl":"https://example.org","headers":{"Authorization":marker}}}}).to_string();
    for (file, raw) in [
        ("Claude/claude_desktop_config.json", json.as_str()),
        (".claude/settings.json", &json),
        (".codex/config.toml", &toml),
        (".gemini/antigravity/mcp_config.json", &anti),
        (".agents/plugins/plugin/.mcp.json", &json),
        (".claude/plugins/plugin/.mcp.json", &json),
        (
            ".gemini/config/skills/test/SKILL.md",
            "---\nname: Test\ndescription: Local\n---\nInstructions",
        ),
    ] {
        let path = home.join(file);
        fs::create_dir_all(path.parent().ok_or_else(missing)?)?;
        fs::write(path, raw)?
    }
    let bundle = import_local::scan(home, Some(home));
    assert_eq!(bundle.servers.len(), 6);
    assert_eq!(bundle.skills[0].body, "Instructions");
    assert!(!serde_json::to_string(&bundle.servers)
        .map_err(|_| missing())?
        .contains(&marker));
    assert_eq!(fs::read_to_string(home.join(".codex/config.toml"))?, toml);
    Ok(())
}
#[test]
fn rejects_shell_credentials_and_insecure_destinations() {
    for url in [
        "file:///tmp/x",
        "http://example.org",
        "http://localhost.attacker.invalid",
        "https://user@example.org",
        "https://example.org/?key=value",
        "http://[::1]",
    ] {
        assert!(validate_mcp_url(url).is_err())
    }
    for (cmd, arg) in [
        ("cmd.exe", ""),
        ("bash", ""),
        ("node;exit", ""),
        ("npx.cmd", ""),
        ("node", "-e"),
        ("node", "&&"),
        ("node", "--token"),
        ("node", "$(date)"),
    ] {
        let mut s = server();
        s.transport = McpTransport::Stdio {
            command: cmd.into(),
            args: vec![arg.into()],
            env_secret_keys: Default::default(),
        };
        assert!(s.validate().is_err())
    }
}
async fn exercise(client: McpClient) -> AppResult<()> {
    client.initialize().await?;
    client.health().await?;
    assert_eq!(client.list_tools().await?[0].name, "lookup");
    let output = client
        .call_tool("lookup", json!({}), CancellationToken::new())
        .await?;
    assert_eq!(output.content[0]["text"], "found");
    let token = CancellationToken::new();
    let (result, ()) = tokio::join!(
        client.call_tool("lookup", json!({"delay":true}), token.clone()),
        async {
            tokio::time::sleep(Duration::from_millis(35)).await;
            token.cancel()
        }
    );
    assert!(matches!(result, Err(AppError::Cancelled)));
    Ok(())
}
#[tokio::test]
async fn stdio_with_injected_env_and_cancellation() -> AppResult<()> {
    let d = tempfile::tempdir_in(std::env::current_exe()?.parent().ok_or_else(missing)?)?;
    let exe = d
        .path()
        .join(format!("peer{}", std::env::consts::EXE_SUFFIX));
    let status = std::process::Command::new("rustc")
        .args(["--edition", "2021", "tests/support/stdio.rs", "-o"])
        .arg(&exe)
        .status()?;
    assert!(status.success());
    let mut c = server();
    let key = c.secret_key("TEST_FIELD");
    let store = Arc::new(InMemorySecretStore::default());
    store.set_secret(&key, &Uuid::new_v4().to_string())?;
    c.transport = McpTransport::Stdio {
        command: exe.to_string_lossy().into(),
        args: vec![],
        env_secret_keys: [("TEST_FIELD".into(), key)].into(),
    };
    exercise(McpClient::new(c, store)?).await
}
async fn rpc(h: HeaderMap, Json(v): Json<Value>) -> Response {
    if !h.contains_key("authorization")
        || (v["method"] != "initialize"
            && (!h.contains_key("mcp-protocol-version") || !h.contains_key("mcp-session-id")))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let result = match v["method"].as_str() {
        Some("initialize") => json!({"protocolVersion":"2025-11-25"}),
        Some("notifications/initialized") => return StatusCode::ACCEPTED.into_response(),
        Some("tools/list") => json!({"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}),
        Some("tools/call") => {
            if v["params"]["arguments"]["delay"] == true {
                tokio::time::sleep(Duration::from_secs(10)).await
            }
            json!({"content":[{"type":"text","text":"found"}]})
        }
        _ => json!({}),
    };
    let response = json!({"jsonrpc":"2.0","id":v["id"],"result":result});
    if v["method"] == "tools/list" {
        return (
            [("Content-Type", "text/event-stream")],
            format!(": ok\r\n\r\ndata: {response}\r\n\r\n"),
        )
            .into_response();
    }
    ([("Mcp-Session-Id", "fixture")], Json(response)).into_response()
}
#[tokio::test]
async fn http_session_json_sse_and_cancellation() -> AppResult<()> {
    let url = listen(Router::new().route("/", post(rpc))).await?;
    let mut c = server();
    let key = c.secret_key("bearer");
    let store = Arc::new(InMemorySecretStore::default());
    store.set_secret(&key, &Uuid::new_v4().to_string())?;
    c.transport = McpTransport::Http {
        url,
        auth_secret_key: Some(key),
    };
    exercise(McpClient::new(c, store)?).await
}
