//! Accumulate tool deltas privately. Only a complete tool request may run.
use super::{failure, AppResult, ChatRequest, WireProtocol};
use crate::{ToolHost, MAX_TOOL_ROUNDS};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use WireProtocol::*;
pub(super) fn declare(p: WireProtocol, req: &ChatRequest, body: &mut Value) {
    let Some(host) = &req.tools else { return };
    let mut specs = host.tools();
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    let mut tools=specs.into_iter().map(|t|{
 let f=json!({"name":t.name,"description":t.description,"parameters":t.schema});
 match p{
 OpenAiResponses=>json!({"type":"function","name":t.name,"description":t.description,"parameters":t.schema}),
 OpenAiChatCompletions=>json!({"type":"function","function":f}),
 AnthropicMessages=>json!({"name":t.name,"description":t.description,"input_schema":t.schema}),
 GeminiGenerateContent=>f,
 }
 }).collect::<Vec<_>>();
    let Some(last) = tools.last_mut() else { return };
    if p == AnthropicMessages {
        last["cache_control"] = json!({"type":"ephemeral"});
    }
    body["tools"] = if p == GeminiGenerateContent {
        json!([{"functionDeclarations":tools}])
    } else {
        json!(tools)
    };
    if p == OpenAiResponses {
        body["include"] = json!(["reasoning.encrypted_content"])
    }
}
#[derive(Default)]
pub(super) struct Calls {
    items: BTreeMap<u64, Value>,
    fragments: BTreeMap<u64, String>,
}
fn bad() -> core_domain::AppError {
    failure("Invalid provider tool request")
}
impl Calls {
    pub fn observe(&mut self, p: WireProtocol, kind: &str, v: &Value) -> AppResult<()> {
        let idx = v["index"].as_u64().unwrap_or_default();
        match p {
            OpenAiResponses => {
                if kind == "response.output_item.done" {
                    self.items.insert(
                        v["output_index"]
                            .as_u64()
                            .unwrap_or(self.items.len() as u64),
                        v["item"].clone(),
                    );
                }
                if kind == "response.completed" {
                    if let Some(items) =
                        v["response"]["output"].as_array().filter(|a| !a.is_empty())
                    {
                        self.items = items
                            .iter()
                            .cloned()
                            .enumerate()
                            .map(|(i, item)| (i as u64, item))
                            .collect();
                    }
                }
            }
            OpenAiChatCompletions => {
                for tc in v["choices"][0]["delta"]["tool_calls"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    let i = tc["index"].as_u64().unwrap_or_default();
                    let item = self
                        .items
                        .entry(i)
                        .or_insert_with(|| json!({"type":"function","function":{}}));
                    if let Some(id) = tc.get("id") {
                        item["id"] = id.clone()
                    }
                    if let Some(name) = tc["function"].get("name") {
                        item["function"]["name"] = name.clone()
                    }
                    if let Some(a) = tc["function"]["arguments"].as_str() {
                        self.fragments.entry(i).or_default().push_str(a)
                    }
                }
            }
            AnthropicMessages => {
                if kind == "content_block_start" && v["content_block"]["type"] == "tool_use" {
                    self.items.insert(idx, v["content_block"].clone());
                }
                if let Some(delta) = v["delta"]["partial_json"].as_str() {
                    self.fragments.entry(idx).or_default().push_str(delta)
                }
            }
            GeminiGenerateContent => {
                for part in v["candidates"][0]["content"]["parts"]
                    .as_array()
                    .into_iter()
                    .flatten()
                {
                    if part.get("functionCall").is_some() {
                        self.items.insert(self.items.len() as u64, part.clone());
                    }
                }
            }
        }
        if self.items.len() > 128
            || self.fragments.len() > 128
            || self.fragments.values().any(|s| s.len() > 1024 * 1024)
        {
            return Err(bad());
        }
        Ok(())
    }
    pub fn pending(&self, p: WireProtocol) -> bool {
        self.items
            .values()
            .any(|i| p != OpenAiResponses || i["type"] == "function_call")
    }
    pub async fn append(
        mut self,
        p: WireProtocol,
        host: &dyn ToolHost,
        body: &mut Value,
        round: usize,
    ) -> AppResult<()> {
        if round >= MAX_TOOL_ROUNDS {
            return Err(failure("MCP tool round limit reached"));
        }
        let mut results = Vec::new();
        for (i, item) in &mut self.items {
            let (id, f, args) = match p {
                OpenAiResponses if item["type"] == "function_call" => (
                    &item["call_id"],
                    &*item,
                    serde_json::from_str(item["arguments"].as_str().ok_or_else(bad)?)
                        .map_err(|_| bad())?,
                ),
                OpenAiResponses => continue,
                OpenAiChatCompletions => {
                    let raw = self.fragments.remove(i).unwrap_or_else(|| "{}".into());
                    let args = serde_json::from_str(&raw).map_err(|_| bad())?;
                    item["function"]["arguments"] = json!(raw);
                    (&item["id"], &item["function"], args)
                }
                AnthropicMessages => {
                    if let Some(raw) = self.fragments.remove(i).filter(|s| !s.is_empty()) {
                        item["input"] = serde_json::from_str(&raw).map_err(|_| bad())?
                    }
                    (&item["id"], &*item, item["input"].clone())
                }
                GeminiGenerateContent => {
                    let call = &item["functionCall"];
                    (
                        &call["id"],
                        call,
                        call.get("args").cloned().unwrap_or(json!({})),
                    )
                }
            };
            let name = f["name"].as_str().ok_or_else(bad)?;
            if (p != GeminiGenerateContent && !id.is_string()) || !args.is_object() {
                return Err(bad());
            }
            let value = host.call(name, args).await?;
            let content = value.to_string();
            results.push(match p{
 OpenAiResponses=>json!({"type":"function_call_output","call_id":id,"output":content}),
 OpenAiChatCompletions=>json!({"role":"tool","tool_call_id":id,"content":content}),
 AnthropicMessages=>json!({"type":"tool_result","tool_use_id":id,"content":content,"is_error":value["isError"]==true}),
 GeminiGenerateContent=>{
 let mut result=json!({"functionResponse":{"name":name,"response":{"result":value}}});
 if id.is_string(){result["functionResponse"]["id"]=id.clone()}result
 }
 });
        }
        let calls = self.items.into_values().collect::<Vec<_>>();
        let field = match p {
            OpenAiResponses => "input",
            GeminiGenerateContent => "contents",
            _ => "messages",
        };
        let turns = body[field].as_array_mut().ok_or_else(bad)?;
        match p {
            OpenAiResponses => {
                turns.extend(calls);
                turns.extend(results)
            }
            OpenAiChatCompletions => {
                turns.push(json!({"role":"assistant","tool_calls":calls}));
                turns.extend(results)
            }
            AnthropicMessages => {
                turns.push(json!({"role":"assistant","content":calls}));
                turns.push(json!({"role":"user","content":results}))
            }
            GeminiGenerateContent => {
                turns.push(json!({"role":"model","parts":calls}));
                turns.push(json!({"role":"user","parts":results}))
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    };
    struct Pair;
    #[async_trait::async_trait]
    impl ToolHost for Pair {
        fn tools(&self) -> Vec<crate::ToolSpec> {
            ["zulu", "alpha"]
                .into_iter()
                .map(|name| crate::ToolSpec {
                    name: name.into(),
                    description: String::new(),
                    schema: json!({"type":"object"}),
                })
                .collect()
        }
        async fn call(&self, _: &str, _: Value) -> AppResult<Value> {
            Err(bad())
        }
    }
    #[test]
    fn stable_tools_and_ephemeral_breakpoints_end_before_live_input() -> AppResult<()> {
        let mut req = ChatRequest::new("current");
        req.model = Some(core_domain::ModelId("model".into()));
        let api = |_: &str| url::Url::parse("about:blank").map_err(|_| bad());
        let (_, empty) = crate::oauth::wire::payload(AnthropicMessages, &req, api)?;
        assert!(!empty.to_string().contains("cache_control"));
        req.system_prompt = Some("rules".into());
        req.tools = Some(Arc::new(Pair));
        req.history = vec![
            ("summary".into(), String::new()),
            ("question".into(), "answer".into()),
        ];
        for p in [
            OpenAiResponses,
            OpenAiChatCompletions,
            AnthropicMessages,
            GeminiGenerateContent,
        ] {
            let (_, mut body) = crate::oauth::wire::payload(p, &req, api)?;
            declare(p, &req, &mut body);
            let tools = body["tools"].to_string();
            assert!(tools.find("alpha").ok_or_else(bad)? < tools.find("zulu").ok_or_else(bad)?);
            if p == AnthropicMessages {
                assert_eq!(body["system"][0]["text"], "rules");
                assert_eq!(body["messages"][0]["content"], "summary");
                assert_eq!(body["messages"][2]["content"][0]["text"], "answer");
                assert_eq!(body["messages"][3]["content"], "current");
                for v in [
                    &body["system"][0],
                    &body["tools"][1],
                    &body["messages"][2]["content"][0],
                ] {
                    assert_eq!(v["cache_control"], json!({"type":"ephemeral"}));
                }
                assert_eq!(body.to_string().matches("cache_control").count(), 3);
            } else {
                assert!(!body.to_string().contains("cache_control"));
            }
        }
        Ok(())
    }
    struct Mock(AtomicUsize);
    #[async_trait::async_trait]
    impl ToolHost for Mock {
        fn tools(&self) -> Vec<crate::ToolSpec> {
            vec![crate::ToolSpec {
                name: "lookup".into(),
                description: "find".into(),
                schema: json!({"type":"object"}),
            }]
        }
        async fn call(&self, name: &str, args: Value) -> AppResult<Value> {
            assert_eq!(name, "lookup");
            assert_eq!(args, json!({"q":1}));
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(json!({"answer":"result from MCP"}))
        }
    }
    #[tokio::test]
    async fn tool_calls_return_to_each_wire_and_stop_before_round_nine() -> AppResult<()> {
        let host = Arc::new(Mock(AtomicUsize::new(0)));
        let mut req = ChatRequest::new("test");
        req.tools = Some(host.clone());
        for p in [
            OpenAiResponses,
            OpenAiChatCompletions,
            AnthropicMessages,
            GeminiGenerateContent,
        ] {
            let mut body = json!({"input":[],"contents":[],"messages":[]});
            declare(p, &req, &mut body);
            assert!(body["tools"].to_string().contains("lookup"));
            for round in 0..=MAX_TOOL_ROUNDS {
                let mut calls = Calls::default();
                match p{
 OpenAiResponses=>calls.observe(p,"response.completed",&json!({"response":{"output":[{"type":"function_call","name":"lookup","call_id":"a","arguments":"{\"q\":1}"}]}}))?,
 OpenAiChatCompletions=>{
 calls.observe(p,"",&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"a","function":{"name":"lookup","arguments":"{\"q\":"}}]}}]}))?;
 calls.observe(p,"",&json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"1}"}}]}}]}))?;
 }
 AnthropicMessages=>{
 calls.observe(p,"content_block_start",&json!({"content_block":{"type":"tool_use","id":"a","name":"lookup"}}))?;
 calls.observe(p,"content_block_delta",&json!({"delta":{"partial_json":"{\"q\":1}"}}))?;
 }
 GeminiGenerateContent=>calls.observe(p,"",&json!({"candidates":[{"content":{"parts":[{"functionCall":{"name":"lookup","args":{"q":1}},"thoughtSignature":"opaque"}]}}]}))?
 }
                assert!(calls.pending(p));
                let res = calls.append(p, host.as_ref(), &mut body, round).await;
                if round == 8 {
                    assert!(res.is_err())
                } else {
                    res?
                }
            }
            assert_eq!(host.0.swap(0, Ordering::SeqCst), 8);
            assert!(body.to_string().contains("result from MCP"));
        }
        Ok(())
    }
    #[tokio::test]
    async fn cli_bridge_requires_authorization_and_shares_tool_host() -> AppResult<()> {
        let mut req = ChatRequest::new("test");
        req.tools = Some(Arc::new(Mock(AtomicUsize::new(0))));
        let bridge = crate::tools::Bridge::open(&req).await?.ok_or_else(bad)?;
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|_| bad())?;
        let send = || {
            client.post(&bridge.url).json(&json!({"jsonrpc":"2.0","method":"tools/call","id":1,"params":{"name":"lookup","arguments":{"q":1}}}))
        };
        assert_eq!(send().send().await.map_err(|_| bad())?.status(), 401);
        let res = send()
            .header("authorization", &bridge.auth)
            .send()
            .await
            .map_err(|_| bad())?;
        assert!(res
            .text()
            .await
            .map_err(|_| bad())?
            .contains("result from MCP"));
        Ok(())
    }
}
