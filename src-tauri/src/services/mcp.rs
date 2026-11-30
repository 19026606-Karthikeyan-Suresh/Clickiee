use crate::services::{privacy, settings::Server};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
};

const LIMIT: usize = 256 * 1024;
const VERSION: &str = "2025-06-18";

#[derive(Clone, Deserialize, Serialize)]
pub struct Call {
    pub server: String,
    pub tool: String,
    pub arguments: Value,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct Plan {
    pub steps: Vec<Call>,
}

#[derive(Clone, Serialize)]
pub struct Tool {
    pub server: String,
    pub tool: String,
    description: String,
    schema: Value,
}

pub fn scrub_value(value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(privacy::scrub(&text).0),
        Value::Array(items) => Value::Array(items.into_iter().map(scrub_value).collect()),
        Value::Object(fields) => Value::Object(
            fields
                .into_iter()
                .map(|(key, value)| (privacy::scrub(&key).0, scrub_value(value)))
                .collect(),
        ),
        other => other,
    }
}

fn local_endpoint(value: &str) -> Result<Url, String> {
    let url = Url::parse(value).map_err(|_| "Enter a valid local MCP URL.")?;
    if !matches!(url.scheme(), "http" | "https")
        || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err("Use a loopback IP address for the MCP URL.".into());
    }
    Ok(url)
}

pub fn validate(server: &Server) -> Result<(), String> {
    if server.name.trim().is_empty() || privacy::scrub(&server.name).1 != 0 {
        return Err("Enter a valid name for each MCP server.".into());
    }
    if server.url.is_empty() == server.command.is_empty() {
        return Err("Set either a local HTTP URL or an executable for each MCP server.".into());
    }
    if !server.url.is_empty() {
        local_endpoint(&server.url)?;
    }
    Ok(())
}

struct Sse {
    response: Response,
    bytes: Vec<u8>,
}

impl Sse {
    async fn event(&mut self) -> Result<(String, String), String> {
        loop {
            if let Some((end, delimiter)) = self
                .bytes
                .windows(2)
                .position(|s| s == b"\n\n")
                .map(|i| (i, 2))
                .or_else(|| {
                    self.bytes
                        .windows(4)
                        .position(|s| s == b"\r\n\r\n")
                        .map(|i| (i, 4))
                })
            {
                let event: Vec<_> = self.bytes.drain(..end + delimiter).collect();
                let event = String::from_utf8(event).map_err(|_| "MCP returned invalid text.")?;
                let mut kind = "message";
                let mut data = Vec::new();
                for line in event.lines() {
                    if let Some(value) = line.strip_prefix("event:") {
                        kind = value.trim();
                    }
                    if let Some(value) = line.strip_prefix("data:") {
                        data.push(value.strip_prefix(' ').unwrap_or(value));
                    }
                }
                if !data.is_empty() {
                    return Ok((kind.to_owned(), data.join("\n")));
                }
            } else {
                let chunk = self
                    .response
                    .chunk()
                    .await
                    .map_err(|_| "MCP stream disconnected.")?
                    .ok_or("MCP stream ended before replying.")?;
                if self.bytes.len() + chunk.len() > LIMIT {
                    return Err("MCP response exceeds the size limit.".into());
                }
                self.bytes.extend_from_slice(&chunk);
            }
        }
    }

    async fn reply(&mut self, id: u64) -> Result<Value, String> {
        loop {
            let (_, data) = self.event().await?;
            if let Some(result) = decode_reply(&data, id)? {
                return Ok(result);
            }
        }
    }
}

enum Transport {
    Stdio {
        _child: Child,
        input: ChildStdin,
        output: BufReader<ChildStdout>,
    },
    Http {
        client: Client,
        url: Url,
        session: Option<String>,
        version: String,
        legacy: Option<Sse>,
    },
}

pub struct Session {
    transport: Transport,
    next: u64,
}

fn decode_reply(json: &str, id: u64) -> Result<Option<Value>, String> {
    let response: Value = serde_json::from_str(json).map_err(|_| "MCP returned invalid JSON.")?;
    if response["id"].as_u64() != Some(id) {
        return Ok(None);
    }
    if response.get("error").is_some() {
        return Err("The MCP server rejected the request.".into());
    }
    response
        .get("result")
        .cloned()
        .map(Some)
        .ok_or_else(|| "MCP returned an incomplete response.".into())
}

impl Session {
    pub async fn start(server: &Server) -> Result<Self, String> {
        validate(server)?;
        let transport = if server.url.is_empty() {
            #[cfg(windows)]
            let flags = 0x08000000;
            let mut command = Command::new(&server.command);
            command.args(&server.args).env_clear();
            for key in [
                "PATH",
                "SystemRoot",
                "WINDIR",
                "TEMP",
                "TMP",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
            ] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            let mut child = command
                .creation_flags(flags)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true)
                .spawn()
                .map_err(|_| "Could not start the configured MCP executable.")?;
            let input = child.stdin.take().ok_or("MCP stdin is unavailable.")?;
            let output = BufReader::new(child.stdout.take().ok_or("MCP stdout is unavailable.")?);
            Transport::Stdio {
                _child: child,
                input,
                output,
            }
        } else {
            let client = Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .build()
                .map_err(|_| "Could not initialize MCP HTTP.")?;
            Transport::Http {
                client,
                url: local_endpoint(&server.url)?,
                session: None,
                version: VERSION.into(),
                legacy: None,
            }
        };
        let mut session = Self { transport, next: 0 };
        let result = session
            .rpc(
                "initialize",
                json!({"protocolVersion":VERSION,"capabilities":{},
            "clientInfo":{"name":"Clickiee","version":env!("CARGO_PKG_VERSION")}}),
            )
            .await?;
        let version = result["protocolVersion"]
            .as_str()
            .ok_or("MCP did not report a protocol version.")?;
        if !matches!(
            version,
            VERSION | "2024-11-05" | "2025-03-26" | "2025-11-25"
        ) {
            return Err("This MCP protocol version is unsupported.".into());
        }
        if let Transport::Http {
            version: negotiated,
            ..
        } = &mut session.transport
        {
            *negotiated = version.into();
        }
        session
            .send(
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                None,
            )
            .await?;
        Ok(session)
    }

    async fn send(&mut self, message: Value, id: Option<u64>) -> Result<Value, String> {
        tokio::time::timeout(Duration::from_secs(25), self.exchange(&message, id))
            .await
            .map_err(|_| "The MCP server did not respond in time.".to_owned())?
    }

    async fn exchange(&mut self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        match &mut self.transport {
            Transport::Stdio { input, output, .. } => {
                let mut bytes =
                    serde_json::to_vec(message).map_err(|_| "Could not encode the MCP request.")?;
                bytes.push(b'\n');
                input
                    .write_all(&bytes)
                    .await
                    .map_err(|_| "The MCP process stopped accepting requests.")?;
                input
                    .flush()
                    .await
                    .map_err(|_| "The MCP process stopped accepting requests.")?;
                let Some(id) = id else {
                    return Ok(Value::Null);
                };
                loop {
                    let mut line = Vec::new();
                    loop {
                        let available = output
                            .fill_buf()
                            .await
                            .map_err(|_| "The MCP process stopped responding.")?;
                        if available.is_empty() {
                            return Err("The MCP process closed before replying.".into());
                        }
                        let newline = available.iter().position(|&b| b == b'\n');
                        let take = newline.map_or(available.len(), |i| i + 1);
                        if line.len() + take > LIMIT {
                            return Err("MCP response exceeds the size limit.".into());
                        }
                        line.extend_from_slice(&available[..take]);
                        output.consume(take);
                        if newline.is_some() {
                            break;
                        }
                    }
                    let line =
                        std::str::from_utf8(&line).map_err(|_| "MCP returned invalid text.")?;
                    if let Some(reply) = decode_reply(line, id)? {
                        return Ok(reply);
                    }
                }
            }
            Transport::Http {
                client,
                url,
                session,
                version,
                legacy,
            } => {
                let send = |url: Url| {
                    let mut request = client
                        .post(url)
                        .header("Accept", "application/json, text/event-stream")
                        .header("MCP-Protocol-Version", version.as_str())
                        .json(message);
                    if let Some(value) = session.as_ref() {
                        request = request.header("Mcp-Session-Id", value);
                    }
                    request.send()
                };
                let mut response = send(url.clone())
                    .await
                    .map_err(|_| "Could not reach the MCP endpoint.")?;
                if message["method"] == "initialize"
                    && matches!(response.status().as_u16(), 404 | 405)
                {
                    let response = client
                        .get(url.clone())
                        .header("Accept", "text/event-stream")
                        .send()
                        .await
                        .map_err(|_| "Could not open the legacy MCP stream.")?;
                    if !response.status().is_success() {
                        return Err("The MCP endpoint rejected the stream.".into());
                    }
                    let mut sse = Sse {
                        response,
                        bytes: Vec::new(),
                    };
                    let (kind, data) = sse.event().await?;
                    let target = url
                        .join(&data)
                        .map_err(|_| "The MCP stream advertised an invalid endpoint.")?;
                    if kind != "endpoint"
                        || target.origin() != url.origin()
                        || !target.username().is_empty()
                        || target.password().is_some()
                    {
                        return Err("The MCP stream advertised an invalid endpoint.".into());
                    }
                    let response = send(target.clone())
                        .await
                        .map_err(|_| "Could not reach the MCP message endpoint.")?;
                    if !response.status().is_success() {
                        return Err("The MCP endpoint rejected the request.".into());
                    }
                    *url = target;
                    *legacy = Some(sse);
                    return legacy.as_mut().unwrap().reply(id.unwrap()).await;
                }
                if !response.status().is_success() {
                    return Err("The MCP endpoint rejected the request.".into());
                }
                if let Some(value) = response
                    .headers()
                    .get("Mcp-Session-Id")
                    .and_then(|value| value.to_str().ok())
                {
                    *session = Some(value.to_owned());
                }
                let Some(id) = id else {
                    return Ok(Value::Null);
                };
                if let Some(stream) = legacy.as_mut() {
                    return stream.reply(id).await;
                }
                if response
                    .headers()
                    .get("Content-Type")
                    .is_some_and(|value| value.as_bytes().starts_with(b"text/event-stream"))
                {
                    return Sse {
                        response,
                        bytes: Vec::new(),
                    }
                    .reply(id)
                    .await;
                }
                let mut bytes = Vec::new();
                while let Some(chunk) = response
                    .chunk()
                    .await
                    .map_err(|_| "Could not read the MCP response.")?
                {
                    if bytes.len() + chunk.len() > LIMIT {
                        return Err("MCP response exceeds the size limit.".into());
                    }
                    bytes.extend_from_slice(&chunk);
                }
                let json = std::str::from_utf8(&bytes).map_err(|_| "MCP returned invalid text.")?;
                decode_reply(json, id)?.ok_or_else(|| "MCP returned a different request ID.".into())
            }
        }
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.next += 1;
        self.send(
            json!({"jsonrpc":"2.0","id":self.next,"method":method,"params":params}),
            Some(self.next),
        )
        .await
    }

    pub async fn list(&mut self, server: &str) -> Result<Vec<Tool>, String> {
        let mut tools = Vec::new();
        let mut cursor = None;
        for _ in 0..10 {
            let params = match cursor.take() {
                Some(cursor) => json!({"cursor":cursor}),
                None => json!({}),
            };
            let result = self.rpc("tools/list", params).await?;
            let rows = result["tools"]
                .as_array()
                .ok_or("MCP did not return a tool list.")?;
            tools.extend(rows.iter().filter_map(|row| {
                let tool = row["name"].as_str()?;
                if privacy::scrub(tool).1 != 0 {
                    return None;
                }
                Some(Tool {
                    server: server.into(),
                    tool: tool.into(),
                    description: privacy::scrub(row["description"].as_str().unwrap_or("")).0,
                    schema: scrub_value(row["inputSchema"].clone()),
                })
            }));
            cursor = result["nextCursor"].as_str().map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        Ok(tools)
    }

    pub async fn call(&mut self, step: &Call) -> Result<String, String> {
        let result = self
            .rpc(
                "tools/call",
                json!({
                    "name":step.tool, "arguments":scrub_value(step.arguments.clone())
                }),
            )
            .await?;
        if result["isError"] == true {
            return Err("The MCP tool reported an error.".into());
        }
        let parts: Vec<_> = result["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| {
                (part["type"] == "text")
                    .then(|| part["text"].as_str())
                    .flatten()
            })
            .collect();
        Ok(privacy::scrub(&parts.join("\n"))
            .0
            .chars()
            .take(6000)
            .collect())
    }

    pub async fn cancel(&mut self) {
        let message = json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{
            "requestId":self.next,"reason":"Cancelled by Clickiee user"
        }});
        let _ = tokio::time::timeout(Duration::from_secs(1), self.send(message, None)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires the disposable local HTTP fixture"]
    async fn local_mcp_demo_contract() {
        let url = std::env::var("CLICKIEE_TEST_SCHEDULEY_URL").unwrap();
        let server = Server {
            name: "Test".into(),
            command: String::new(),
            args: vec![],
            url: format!("{url}/test-mcp"),
            gui: false,
        };
        let mut session = Session::start(&server).await.unwrap();
        let tools = session.list(&server.name).await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].tool, "inspect");
        let output = session
            .call(&Call {
                server: server.name,
                tool: tools[0].tool.clone(),
                arguments: json!({"text":"TOKEN=synthetic-argument"}),
            })
            .await
            .unwrap();
        assert_eq!(output, "TOKEN=[REDACTED_SECRET]");
    }
}
