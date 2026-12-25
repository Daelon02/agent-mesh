use super::*;
use reqwest::Url;
use serde_json::json;
use std::{collections::HashMap, time::Duration};
use storage::InMemorySecretStore;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{TcpListener, TcpStream},
    sync::mpsc,
    time::timeout,
};
use uuid::Uuid;
use WireProtocol::*;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;
struct Request {
    socket: TcpStream,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}
impl Request {
    async fn reply(mut self, status: &str, body: &str) -> AppResult<()> {
        let kind = if body.starts_with('{') {
            "application/json"
        } else {
            "text/event-stream"
        };
        let headers=format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n",body.len());
        self.socket.write_all(headers.as_bytes()).await?;
        self.socket.write_all(body.as_bytes()).await?;
        Ok(())
    }
}
struct Fixture {
    listener: TcpListener,
    store: Arc<InMemorySecretStore>,
    provider: OAuthProvider,
    root: tempfile::TempDir,
    account: String,
    key: String,
}
impl Fixture {
    async fn new(protocol: WireProtocol) -> TestResult<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let root = tempfile::tempdir()?;
        let store = Arc::new(InMemorySecretStore::default());
        let (kind, slug) = match protocol {
            GeminiGenerateContent => (ProviderKind::Gemini, "gemini"),
            AnthropicMessages => (ProviderKind::ClaudeDesktop, "claudedesktop"),
            _ => (ProviderKind::ChatGpt, "chatgpt"),
        };
        let cfg = json!({format!("{kind:?}"):{
            "protocol":protocol,"client_id":Uuid::new_v4().to_string(),"authorize_url":format!("https://{addr}/authorize"),
            "token_url":format!("http://{addr}/token"),"api_base_url":format!("http://{addr}/v1"),
            "models_path":"models","scopes":["models","write"],"audience":"service","extra_auth_params":{"prompt":"consent"}
        }});
        let account = Uuid::new_v4().to_string();
        let key = format!("oauth_{slug}_{account}");
        let mut provider = OAuthProvider::new(root.path(), kind, &account, store.clone())?;
        provider.flow.path = root.path().join("config.json");
        tokio::fs::write(&provider.flow.path, cfg.to_string()).await?;
        Ok(Self {
            listener,
            store,
            provider,
            root,
            account,
            key,
        })
    }
    async fn receive(&self) -> TestResult<Request> {
        let (socket, _) = timeout(Duration::from_secs(4), self.listener.accept()).await??;
        let mut reader = BufReader::new(socket);
        let mut path = String::new();
        reader.read_line(&mut path).await?;
        let mut headers = HashMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await? == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let len = headers
            .get("content-length")
            .map(|s| s.parse::<usize>())
            .transpose()?
            .unwrap_or_default();
        let mut body = vec![0; len];
        reader.read_exact(&mut body).await?;
        Ok(Request {
            socket: reader.into_inner(),
            path,
            headers,
            body,
        })
    }
    async fn login(&self, expiry: i64) -> TestResult {
        let (tx, mut rx) = mpsc::channel(1);
        let code = Uuid::new_v4().to_string();
        let sent = code.clone();
        let login = self.provider.flow.login_with(move |url| async move {
            let params = params(&url);
            tx.send(params.clone())
                .await
                .map_err(|_| auth("test callback closed"))?;
            respond_callback(&params, &params["state"], &sent).await
        });
        let exchange = async {
            let request = self.receive().await?;
            let sent = rx.recv().await.ok_or("no authorize request")?;
            assert_eq!(sent["code_challenge_method"], "S256");
            assert_eq!(sent["audience"], "service");
            assert_eq!(sent["prompt"], "consent");
            assert_eq!(sent["scope"], "models write");
            assert_eq!(sent["state"].len(), 43);
            assert!(request.path.starts_with("POST /token "));
            let body: HashMap<_, _> = url::form_urlencoded::parse(&request.body)
                .into_owned()
                .collect();
            assert_eq!(body["grant_type"], "authorization_code");
            assert!(body["code"] == code && body["redirect_uri"] == sent["redirect_uri"]);
            assert_eq!(body["code_verifier"].len(), 43);
            assert!(callback::challenge(&body["code_verifier"]) == sent["code_challenge"]);
            let reply = json!({"access_token":Uuid::new_v4(),"refresh_token":Uuid::new_v4(),"expires_in":expiry,"account_id":self.account});
            request.reply("200 OK", &reply.to_string()).await?;
            TestResult::Ok(())
        };
        let (a, b) = tokio::join!(login, exchange);
        a?;
        b?;
        Ok(())
    }
    fn tokens(&self) -> TestResult<OAuthTokens> {
        Ok(serde_json::from_str(&self.store.get_secret(&self.key)?)?)
    }
}
fn params(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}
async fn respond_callback(
    query: &HashMap<String, String>,
    state: &str,
    code: &str,
) -> AppResult<()> {
    send_callback(query, state, code).await?;
    Ok(())
}

async fn send_callback(
    query: &HashMap<String, String>,
    state: &str,
    code: &str,
) -> AppResult<TcpStream> {
    let redirect = Url::parse(&query["redirect_uri"]).map_err(|_| auth("test redirect"))?;
    let host = &redirect[url::Position::BeforeHost..url::Position::AfterPort];
    let mut socket = TcpStream::connect(host).await?;
    socket
        .write_all(
            format!(
                "GET {}?state={state}&code={code} HTTP/1.1\r\nHost: {host}\r\n\r\n",
                redirect.path()
            )
            .as_bytes(),
        )
        .await?;
    Ok(socket)
}

#[test]
fn pkce_rfc7636_appendix_b_and_url_validation() {
    assert_eq!(
        callback::challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
        "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
    );
    for url in [
        "http://example.invalid",
        "https://example.invalid#fragment",
        "file:///tmp",
        "https://u@example.invalid",
        "https://example.invalid?state=a",
    ] {
        assert!(config::endpoint(url).is_err());
    }
}

#[tokio::test]
async fn first_start_creates_a_non_destructive_template() -> TestResult {
    let root = tempfile::tempdir()?;
    let path = config::create_template(root.path().join("oauth_providers.json")).await?;
    let template: Value = serde_json::from_slice(&tokio::fs::read(&path).await?)?;
    for kind in config::KINDS {
        assert_eq!(template[format!("{kind:?}")]["client_id"], "");
    }
    let store = Arc::new(InMemorySecretStore::default());
    let public = config::load(&path, ProviderKind::ChatGpt, store.clone()).await?;
    assert_eq!(public.protocol, OpenAiResponses);
    assert!(
        public.oidc_issuer.is_some() && public.extra_auth_params.contains_key("agent_name_hint")
    );
    assert!(
        config::load(&path, ProviderKind::ClaudeDesktop, store.clone())
            .await
            .is_err()
    );
    let id = format!("{}.apps.googleusercontent.com", Uuid::new_v4());
    assert!(save_google_client("invalid".into(), store.clone())
        .await
        .is_err());
    save_google_client(id.clone(), store.clone()).await?;
    let google = config::load(&path, ProviderKind::Gemini, store).await?;
    assert_eq!(google.protocol, GeminiGenerateContent);
    if std::env::var_os("AGENT_MESH_GEMINI_CLIENT_ID").is_none() {
        assert!(google.client_id == id);
    }
    assert_eq!(google.extra_auth_params["access_type"], "offline");
    tokio::fs::write(&path, "{}").await?;
    config::create_template(path.clone()).await?;
    assert_eq!(tokio::fs::read_to_string(&path).await?, "{}");
    Ok(())
}

#[tokio::test]
async fn browser_registration_verifies_identity_before_confirming_login() -> TestResult {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
    use jsonwebtoken::{encode, Algorithm, EncodingKey, Header};
    use rsa::{
        pkcs1::EncodeRsaPrivateKey, rand_core::OsRng, traits::PublicKeyParts, RsaPrivateKey,
    };
    let f = Fixture::new(OpenAiResponses).await?;
    let path = config::create_template(f.root.path().join("defaults.json")).await?;
    let mut cfg = config::load(&path, ProviderKind::ChatGpt, f.store.clone()).await?;
    let issuer = format!("http://{}", f.listener.local_addr()?);
    cfg.oidc_issuer = Some(issuer.clone());
    cfg.token_url = format!("{issuer}/token");
    cfg.api_base_url = format!("{issuer}/v1");
    cfg.extra_auth_params
        .insert("resource".into(), cfg.api_base_url.clone());
    tokio::fs::write(&f.provider.flow.path, json!({"ChatGpt":cfg}).to_string()).await?;
    let key = RsaPrivateKey::new(&mut OsRng, 2048)?;
    let jwks = json!({"keys":[{"kty":"RSA","kid":"test","alg":"RS256",
        "n":URL_SAFE_NO_PAD.encode(key.n().to_bytes_be()),
        "e":URL_SAFE_NO_PAD.encode(key.e().to_bytes_be())}]});
    let mut header = Header::new(Algorithm::RS256);
    header.kid = Some("test".into());
    let signing = EncodingKey::from_rsa_der(key.to_pkcs1_der()?.as_bytes());
    let client = Uuid::new_v4().to_string();
    for valid in [false, true] {
        let code = Uuid::new_v4().to_string();
        let query = format!("{code}&client_id={client}");
        let (tx, rx) = tokio::sync::oneshot::channel();
        let login = f.provider.flow.login_with(move |url| async move {
            let sent = params(&url);
            assert_eq!(url.scheme(), "https");
            assert!(sent.contains_key("agent_name_hint") && sent.contains_key("ext_agent_host_id"));
            let browser = send_callback(&sent, &sent["state"], &query).await?;
            tx.send((sent, browser))
                .map_err(|_| auth("test callback closed"))
        });
        let server = async {
            let (sent, mut browser) = rx.await?;
            let token = f.receive().await?;
            let fields: HashMap<_, _> = url::form_urlencoded::parse(&token.body)
                .into_owned()
                .collect();
            assert!(fields["client_id"] == client && fields["code"] == code);
            assert!(fields["resource"] == cfg.api_base_url);
            let expiry = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_secs()
                + 300;
            let nonce = if valid {
                sent["nonce"].as_str()
            } else {
                "wrong"
            };
            let claims =
                json!({"iss":issuer,"aud":client,"nonce":nonce,"sub":f.account,"exp":expiry});
            let id = encode(&header, &claims, &signing)?;
            token
                .reply(
                    "200 OK",
                    &json!({"id_token":id,"access_token":Uuid::new_v4(),
                "scope":sent["scope"], "expires_in":3600})
                    .to_string(),
                )
                .await?;
            let discovery = f.receive().await?;
            assert!(discovery
                .path
                .starts_with("GET /.well-known/openid-configuration "));
            discovery
                .reply(
                    "200 OK",
                    &json!({"issuer":issuer,"jwks_uri":format!("{issuer}/keys")}).to_string(),
                )
                .await?;
            f.receive()
                .await?
                .reply("200 OK", &jwks.to_string())
                .await?;
            let mut page = String::new();
            browser.read_to_string(&mut page).await?;
            assert!(
                page.contains("Cache-Control: no-store")
                    && !page.contains(&code)
                    && !page.contains(&sent["state"])
            );
            assert_eq!(page.contains("Signed in"), valid);
            assert_eq!(f.tokens().is_ok(), valid);
            TestResult::Ok(())
        };
        let (login, server) = timeout(Duration::from_secs(8), async {
            tokio::join!(login, server)
        })
        .await?;
        server?;
        if valid {
            login?;
            assert!(f.tokens()?.account_id.as_ref() == Some(&f.account));
        } else {
            assert!(matches!(login, Err(AppError::Auth(_))));
        }
    }
    let catalog = async {
        let request = f.receive().await?;
        assert!(request.headers["authorization"] == format!("Bearer {}", f.tokens()?.access_token));
        request
            .reply(
                "200 OK",
                &json!({"models":[{"slug":"available","visibility":"list"}]}).to_string(),
            )
            .await?;
        TestResult::Ok(())
    };
    let (server, models) = tokio::join!(catalog, f.provider.list_models());
    server?;
    assert_eq!(models?[0].model_id.0, "available");
    Ok(())
}

#[tokio::test]
async fn changed_api_does_not_receive_previous_grant_and_reserved_fields_are_rejected() -> TestResult
{
    let f = Fixture::new(OpenAiResponses).await?;
    f.login(3600).await?;
    let path = &f.provider.flow.path;
    let mut raw: Value = serde_json::from_slice(&tokio::fs::read(path).await?)?;
    raw["ChatGpt"]["api_base_url"] = json!("https://example.invalid/v2");
    tokio::fs::write(path, raw.to_string()).await?;
    assert_eq!(
        f.provider.health().await,
        ProviderHealth::AwaitingManualLogin
    );
    raw["ChatGpt"]["extra_auth_params"]["redirect_uri"] = json!("invalid");
    tokio::fs::write(path, raw.to_string()).await?;
    assert!(matches!(
        f.provider.flow.config().await,
        Err(AppError::Validation(_))
    ));
    f.provider.logout().await?;
    assert!(f.tokens().is_err());
    Ok(())
}

#[tokio::test]
async fn truncated_stream_never_commits_partial_output() -> TestResult {
    let f = Fixture::new(AnthropicMessages).await?;
    f.login(3600).await?;
    let mock = async {
        f.receive().await?.reply("200 OK","event: content_block_delta\ndata: {\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n").await?;
        TestResult::Ok(())
    };
    let (server, reply) = tokio::join!(
        mock,
        f.provider.stream_reply(chat(), CancellationToken::new())
    );
    server?;
    assert!(matches!(reply, Err(AppError::Provider(_))));
    Ok(())
}

#[tokio::test]
async fn rejects_wrong_state_and_never_exchanges_code() -> TestResult {
    let f = Fixture::new(OpenAiResponses).await?;
    let bad = f
        .provider
        .flow
        .login_with(
            |url| async move { respond_callback(&params(&url), "incorrect", "ignored").await },
        )
        .await;
    assert!(matches!(bad,Err(AppError::Auth(s)) if s.contains("state")));
    assert!(matches!(
        f.store.get_secret(&f.key),
        Err(AppError::NotFound(_))
    ));
    Ok(())
}

#[tokio::test]
async fn expired_grant_is_rotated_once_across_provider_instances_then_removed() -> TestResult {
    let f = Fixture::new(OpenAiResponses).await?;
    assert_eq!(
        f.provider.health().await,
        ProviderHealth::AwaitingManualLogin
    );
    f.login(3600).await?;
    let old = f.tokens()?;
    let mut raw: Value = serde_json::from_str(&f.store.get_secret(&f.key)?)?;
    raw["expires_at_ms"] = json!(1);
    f.store.set_secret(&f.key, &raw.to_string())?;
    let mut peer = OAuthProvider::new(
        f.root.path(),
        ProviderKind::ChatGpt,
        &f.account,
        f.store.clone(),
    )?;
    peer.flow.path = f.provider.flow.path.clone();
    let mock = async {
        let req = f.receive().await?;
        let fields: HashMap<_, _> = url::form_urlencoded::parse(&req.body)
            .into_owned()
            .collect();
        assert_eq!(fields["grant_type"], "refresh_token");
        assert!(fields.get("refresh_token") == old.refresh_token.as_ref());
        req.reply(
            "200 OK",
            &json!({"access_token":Uuid::new_v4(),"expires_in":3600}).to_string(),
        )
        .await?;
        TestResult::Ok(())
    };
    let (first, second, result) = timeout(Duration::from_secs(5), async {
        tokio::join!(f.provider.health(), peer.health(), mock)
    })
    .await?;
    result?;
    assert_eq!(
        (first, second),
        (ProviderHealth::Ready, ProviderHealth::Ready)
    );
    let new = f.tokens()?;
    assert!(new.access_token != old.access_token && new.refresh_token == old.refresh_token);
    assert!(new.account_id == Some(f.account.clone()));
    f.provider.logout().await?;
    assert!(f.tokens().is_err());
    assert_eq!(peer.health().await, ProviderHealth::AwaitingManualLogin);
    Ok(())
}

fn chat() -> ChatRequest {
    let mut req = ChatRequest::new("hello");
    req.model = Some(ModelId("demo".into()));
    req.system_prompt = Some("instruction".into());
    req.history.push(("earlier".into(), "reply".into()));
    req
}

#[tokio::test]
async fn catalogs_and_sse_for_four_protocols() -> TestResult {
    for (protocol, path, delta, end) in [
        (
            OpenAiResponses,
            "responses",
            json!({"type":"response.output_text.delta","delta":"Вітаю"}),
            json!({"type":"response.completed"}).to_string(),
        ),
        (
            OpenAiChatCompletions,
            "chat/completions",
            json!({"choices":[{"delta":{"content":"Вітаю"}}]}),
            "[DONE]".into(),
        ),
        (
            GeminiGenerateContent,
            "models/demo:streamGenerateContent?alt=sse",
            json!({"candidates":[{"content":{"parts":[{"thought":true,"text":"hidden"},{"text":"Вітаю"}]}}]}),
            json!({"candidates":[{"finishReason":"STOP"}]}).to_string(),
        ),
        (
            AnthropicMessages,
            "messages",
            json!({"type":"content_block_delta","delta":{"type":"text_delta","text":"Вітаю"}}),
            json!({"type":"message_stop"}).to_string(),
        ),
    ] {
        let f = Fixture::new(protocol).await?;
        f.login(3600).await?;
        let mock = async {
            let list = f.receive().await?;
            assert!(list.path.starts_with("GET /v1/models "));
            let catalog = match protocol {
                GeminiGenerateContent => {
                    json!({"models":[{"name":"models/demo","displayName":"Demo"}]})
                }
                OpenAiResponses => json!({"models":[{"slug":"demo","visibility":"list"}]}),
                _ => json!({"data":[{"id":"demo","display_name":"Demo"}]}),
            };
            let expected = format!("Bearer {}", f.tokens()?.access_token);
            assert!(list.headers["authorization"] == expected);
            list.reply("200 OK", &catalog.to_string()).await?;
            let req = f.receive().await?;
            assert!(req.path.starts_with(&format!("POST /v1/{path} ")));
            assert!(req.headers["authorization"] == expected);
            if protocol == AnthropicMessages {
                assert!(req.headers.contains_key("anthropic-version"));
            }
            let body = String::from_utf8_lossy(&req.body);
            assert!(
                body.contains("instruction") && body.contains("earlier") && body.contains("hello")
            );
            let value: serde_json::Value = serde_json::from_slice(&req.body)?;
            match protocol {
                OpenAiResponses => assert_eq!(
                    value["input"][2]["content"][1]["image_url"],
                    "data:image/png;base64,YWJj"
                ),
                OpenAiChatCompletions => assert_eq!(
                    value["messages"][3]["content"][1]["image_url"]["url"],
                    "data:image/png;base64,YWJj"
                ),
                GeminiGenerateContent => assert_eq!(
                    value["contents"][2]["parts"][1]["inlineData"]["data"],
                    "YWJj"
                ),
                AnthropicMessages => {
                    assert_eq!(value["messages"][2]["content"][1]["source"]["data"], "YWJj")
                }
            }
            let progress = if protocol == OpenAiResponses {
                let item = json!({"type":"response.output_item.added","item":{"type":"reasoning","content":"private"}});
                format!("data: {item}\n\n")
            } else {
                String::new()
            };
            req.reply(
                "200 OK",
                &format!(": ping\r\n\r\n{progress}data: {delta}\r\n\r\ndata: {end}\n\n"),
            )
            .await?;
            TestResult::Ok(())
        };
        let client = async {
            let list = f.provider.list_models().await?;
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].model_id.0, "demo");
            let (tx, mut rx) = mpsc::channel(3);
            let mut req = chat();
            req.images.push(crate::attachments::ImageInput {
                media_type: "image/png".into(),
                data: "YWJj".into(),
            });
            req.events = Some(tx);
            let out = f
                .provider
                .stream_reply(req, CancellationToken::new())
                .await?;
            assert_eq!(out.full_text, "Вітаю");
            if protocol == OpenAiResponses {
                assert_eq!(
                    rx.recv().await,
                    Some(crate::StreamChunk::Progress {
                        stage: crate::ReplyStage::Thinking
                    })
                );
            }
            assert!(
                matches!(rx.recv().await,Some(crate::StreamChunk::Delta{text}) if text=="Вітаю")
            );
            assert!(
                matches!(rx.recv().await,Some(crate::StreamChunk::Done{full_text}) if full_text=="Вітаю")
            );
            AppResult::Ok(())
        };
        let (a, b) = tokio::join!(mock, client);
        a?;
        b?;
    }
    Ok(())
}

#[tokio::test]
async fn unauthorized_retries_once_then_auth_error() -> TestResult {
    let f = Fixture::new(OpenAiChatCompletions).await?;
    f.login(3600).await?;
    let mock = async {
        f.receive().await?.reply("401 Unauthorized", "{}").await?;
        let refresh = f.receive().await?;
        assert!(refresh.path.starts_with("POST /token "));
        let token = Uuid::new_v4().to_string();
        refresh
            .reply(
                "200 OK",
                &json!({"access_token":token,"expires_in":3600}).to_string(),
            )
            .await?;
        let retry = f.receive().await?;
        assert!(retry.headers["authorization"] == format!("Bearer {token}"));
        retry.reply("401 Unauthorized", "{}").await?;
        TestResult::Ok(())
    };
    let (a, b) = timeout(Duration::from_secs(6), async {
        tokio::join!(
            mock,
            f.provider.stream_reply(chat(), CancellationToken::new())
        )
    })
    .await?;
    a?;
    assert!(matches!(b, Err(AppError::Auth(_))));
    Ok(())
}

#[tokio::test]
async fn cancellation_after_live_delta() -> TestResult {
    let f = Fixture::new(OpenAiResponses).await?;
    f.login(3600).await?;
    let (tx, mut rx) = mpsc::channel(2);
    let mut req = chat();
    req.events = Some(tx);
    let token = CancellationToken::new();
    let mock = async {
        let mut r = f.receive().await?;
        r.socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: response.output_text.delta\ndata: {\"delta\":\"partial\"}\n\n").await?;
        assert!(matches!(
            rx.recv().await,
            Some(crate::StreamChunk::Delta { .. })
        ));
        token.cancel();
        TestResult::Ok(())
    };
    let (a, b) = timeout(Duration::from_secs(6), async {
        tokio::join!(mock, f.provider.stream_reply(req, token.clone()))
    })
    .await?;
    a?;
    assert!(matches!(b, Err(AppError::Cancelled)));
    Ok(())
}

#[tokio::test]
async fn chatgpt_does_not_request_quota_metadata() -> TestResult {
    let f = Fixture::new(OpenAiResponses).await?;
    assert!(f.provider.usage().await?.empty());
    Ok(())
}
#[tokio::test]
async fn responses_sse_tool_call_continues_until_final_text() -> TestResult {
    struct Search;
    #[async_trait::async_trait]
    impl crate::ToolHost for Search {
        fn tools(&self) -> Vec<crate::ToolSpec> {
            vec![crate::ToolSpec {
                name: "search_docs".into(),
                description: "search".into(),
                schema: json!({"type":"object"}),
            }]
        }
        async fn call(&self, name: &str, args: Value) -> AppResult<Value> {
            assert_eq!(name, "search_docs");
            assert_eq!(args, json!({"n":1}));
            Ok(json!({"content":[{"type":"text","text":"found a reference"}]}))
        }
    }
    let f = Fixture::new(OpenAiResponses).await?;
    f.login(3600).await?;
    let mock = async {
        let start = f.receive().await?;
        let body: Value = serde_json::from_slice(&start.body)?;
        assert_eq!(body["tools"][0]["name"], "search_docs");
        let tool = json!({"type":"response.completed","response":{"output":[{"type":"function_call","call_id":"call_1","name":"search_docs","arguments":"{\"n\":1}"}]}});
        start.reply("200 OK", &format!("data: {tool}\n\n")).await?;
        let continuation = f.receive().await?;
        let body: Value = serde_json::from_slice(&continuation.body)?;
        assert!(body["input"]
            .as_array()
            .and_then(|a| a.last())
            .is_some_and(|v| v["type"] == "function_call_output"
                && v["call_id"] == "call_1"
                && v["output"]
                    .as_str()
                    .is_some_and(|t| t.contains("found a reference"))));
        continuation.reply("200 OK","data: {\"type\":\"response.output_text.delta\",\"delta\":\"complete\"}\n\ndata: {\"type\":\"response.completed\"}\n\n").await?;
        TestResult::Ok(())
    };
    let mut req = chat();
    req.tools = Some(std::sync::Arc::new(Search));
    let (a, b) = timeout(Duration::from_secs(6), async {
        tokio::join!(mock, f.provider.stream_reply(req, CancellationToken::new()))
    })
    .await?;
    a?;
    assert_eq!(b?.full_text, "complete");
    Ok(())
}
