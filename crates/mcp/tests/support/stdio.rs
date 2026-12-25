//! Minimal independent line-oriented MCP peer for the process transport test.
#![forbid(unsafe_code)]
use std::io::{self,BufRead};
fn main()->io::Result<()>{
 let mut id=0;
 let mut ready=false;
 for input in io::stdin().lock().lines(){
 let line=input?;
 if line.contains("notifications/initialized"){ready=true;continue}
 id+=1;
 let result=if line.contains("initialize"){
 r#"{"protocolVersion":"2025-06-18"}"#
 }else if ready&&line.contains("tools/list"){
 r#"{"tools":[{"name":"lookup","inputSchema":{"type":"object"}}]}"#
 }else if ready&&line.contains("tools/call")&&std::env::var_os("TEST_FIELD").is_some(){
 if line.contains("delay"){std::thread::sleep(std::time::Duration::from_secs(10))}
 r#"{"content":[{"type":"text","text":"found"}]}"#
 }else{"{}"};
 println!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#);
 }
 Ok(())
}
