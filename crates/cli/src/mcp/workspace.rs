//! 镜像运行的 stdio MCP server，经本机通道把工具交给源 daemon。

use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use anycon_daemon::mirror::serve::workspace::{SOCKET_ENV, TOKEN_ENV};
use anycon_protocol::{
    methods, MirrorContent, MirrorToolCallParams, MirrorToolCallResult, MirrorToolListParams, MirrorToolListResult,
};
use serde_json::{json, Value};

use super::protocol::{self, ToolHost, ToolOutput, ToolRequest};
use crate::conn::{connect_socket, Conn};
use crate::error::{CliError, Result};

struct Workspace {
    conn: Conn,
    token: String,
}

impl ToolHost for Workspace {
    fn server_name(&self) -> &'static str {
        "workspace"
    }

    fn dynamic_tools(
        self: Arc<Self>,
    ) -> Option<impl Future<Output = std::result::Result<Vec<Value>, &'static str>> + Send + 'static> {
        Some(async move {
            let result = self
                .conn
                .call_unbounded(methods::MIRROR_TOOL_LIST, MirrorToolListParams { token: self.token.clone() })
                .await
                .map_err(|_| "Workspace tool list is unavailable")?;
            let result: MirrorToolListResult =
                serde_json::from_value(result).map_err(|_| "Invalid workspace tool list")?;
            Ok(result
                .tools
                .into_iter()
                .map(|tool| {
                    json!({
                        "name": tool.name,
                        "description": tool.description,
                        "inputSchema": tool.input_schema,
                        "annotations": { "readOnlyHint": tool.read_only },
                    })
                })
                .collect())
        })
    }

    fn drain_on_eof(&self) -> bool {
        false
    }

    async fn call_request(&self, request: ToolRequest) -> Option<Value> {
        Some(self.forward(request).await.unwrap_or_else(|| ToolOutput::error("Workspace tool call failed").to_json()))
    }
}

impl Workspace {
    async fn forward(&self, request: ToolRequest) -> Option<Value> {
        let params = MirrorToolCallParams {
            token: self.token.clone(),
            id: request.id,
            tool: request.name,
            input: request.arguments,
            tool_use_id: request.meta["claudecode/toolUseId"]
                .as_str()
                .or_else(|| request.meta["callId"].as_str())
                .map(str::to_owned),
        };
        let wire = serde_json::to_value(&params).ok()?;
        let reply = self.conn.send_request(methods::MIRROR_TOOL_CALL, wire).ok()?;
        let mut withdrawal = Withdrawal { conn: &self.conn, token: &self.token, id: &params.id, pending: true };
        // 可能在 B 上等审批，跳过 Conn 的默认 30 秒请求超时。
        let result = reply.await;
        withdrawal.pending = false;
        let result: MirrorToolCallResult = serde_json::from_value(result.ok()?.ok()?).ok()?;
        Some(json!({
            "content": result.content.into_iter().map(|item| match item {
                MirrorContent::Text { text } => json!({"type":"text", "text":text}),
                MirrorContent::Image { mime, data } => json!({"type":"image", "mimeType":mime, "data":data}),
            }).collect::<Vec<_>>(),
            "isError": result.is_error,
        }))
    }
}

/// 协议层收到 cancelled 时丢弃工具 future；撤回消息排在原请求之后。
struct Withdrawal<'a> {
    conn: &'a Conn,
    token: &'a str,
    id: &'a str,
    pending: bool,
}

impl Drop for Withdrawal<'_> {
    fn drop(&mut self) {
        if self.pending {
            let _ = self.conn.send_request(methods::MIRROR_TOOL_CANCEL, json!({"token": self.token, "id": self.id}));
        }
    }
}

pub async fn run() -> Result<u8> {
    let socket = std::env::var_os(SOCKET_ENV)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| CliError::general("Workspace socket is missing"))?;
    let token = std::env::var(TOKEN_ENV).map_err(|_| CliError::general("Workspace token is missing"))?;
    let mut conn = connect_socket(&socket).await.map_err(|_| CliError::offline("Workspace daemon is unavailable"))?;
    let mut notes = conn.notifications();
    tokio::spawn(async move { while notes.recv().await.is_some() {} });
    protocol::serve(
        Arc::new(Workspace { conn, token }),
        tokio::io::BufReader::new(tokio::io::stdin()),
        tokio::io::stdout(),
    )
    .await
    .map_err(|_| CliError::general("Workspace MCP stdio failed"))?;
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn workspace_mcp_waits_beyond_the_connection_timeout_and_forwards_cancellation() {
        const WAIT: Duration = Duration::from_secs(5);
        let (tx, mut requests) = mpsc::unbounded_channel();
        let (_notifications, notes) = mpsc::unbounded_channel();
        let mut conn = Conn::from_parts(tx, notes, true, None, Default::default());
        conn.set_timeout(Duration::from_millis(1));
        let host = Arc::new(Workspace { conn, token: "test-token".into() });
        let (client, server) = tokio::io::duplex(4096);
        let (read, write) = tokio::io::split(server);
        let task = tokio::spawn(protocol::serve(host, BufReader::new(read), write));

        let (read, mut write) = tokio::io::split(client);
        let mut lines = BufReader::new(read).lines();
        let initialize = json!({
            "jsonrpc": "2.0", "id": 0, "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        });
        write.write_all(format!("{initialize}\n").as_bytes()).await.unwrap();
        let line = tokio::time::timeout(WAIT, lines.next_line()).await.unwrap().unwrap().unwrap();
        let init: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "workspace");
        assert_eq!(init["result"]["capabilities"], json!({"tools":{"listChanged":false}}));

        write.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/list\"}\n").await.unwrap();
        let list = tokio::time::timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(list.method, methods::MIRROR_TOOL_LIST);
        assert_eq!(list.params, json!({"token":"test-token"}));
        list.reply
            .send(Ok(json!({"tools":[{
                "name":"Read","description":"read remote","input_schema":{"type":"object"},"read_only":true
            }]})))
            .unwrap();
        let line = tokio::time::timeout(WAIT, lines.next_line()).await.unwrap().unwrap().unwrap();
        let result: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(
            result["result"]["tools"],
            json!([{
                "name":"Read","description":"read remote","inputSchema":{"type":"object"},"annotations":{"readOnlyHint":true}
            }])
        );

        let request = |id, meta| {
            let line = json!({
                "jsonrpc":"2.0","id":id,"method":"tools/call",
                "params":{"name":"Read","arguments":{"file_path":"remote.txt"},"_meta":meta}
            });
            format!("{line}\n")
        };
        write.write_all(request(2, json!({"claudecode/toolUseId":"tool-use"})).as_bytes()).await.unwrap();
        let call = tokio::time::timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(call.method, methods::MIRROR_TOOL_CALL);
        assert_eq!(
            call.params,
            json!({
                "token":"test-token","id":"2","tool":"Read","input":{"file_path":"remote.txt"},"tool_use_id":"tool-use"
            })
        );
        assert!(tokio::time::timeout(Duration::from_millis(30), lines.next_line()).await.is_err());
        call.reply.send(Ok(json!({"content":[{"type":"text","text":"ok"}],"is_error":false}))).unwrap();
        let line = tokio::time::timeout(WAIT, lines.next_line()).await.unwrap().unwrap().unwrap();
        let result: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(result["result"], json!({"content":[{"type":"text","text":"ok"}],"isError":false}));

        // OpenCode 1.x 在收到结果之后再撤回同一个 id，别的 agent 也可能这样做。用 ping 确认 server 已经读过通知。
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":2,\"reason\":\"AbortError\"}}\n{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"ping\"}\n")
            .await
            .unwrap();
        let line = tokio::time::timeout(WAIT, lines.next_line()).await.unwrap().unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap(), json!({"jsonrpc":"2.0","id":4,"result":{}}));
        assert!(requests.try_recv().is_err(), "a completed call must not be withdrawn");

        write.write_all(request(3, json!({"callId":"exec-tool-use"})).as_bytes()).await.unwrap();
        let waiting = tokio::time::timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(waiting.params["tool_use_id"], "exec-tool-use");
        write
            .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":3}}\n")
            .await
            .unwrap();
        let cancel = tokio::time::timeout(WAIT, requests.recv()).await.unwrap().unwrap();
        assert_eq!(cancel.method, methods::MIRROR_TOOL_CANCEL);
        assert_eq!(cancel.params, json!({"token":"test-token","id":waiting.params["id"]}));
        drop(write);
        drop(lines);
        tokio::time::timeout(WAIT, task).await.unwrap().unwrap().unwrap();
    }
}
