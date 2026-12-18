use crate::config::McpServerConfig;
use crate::plugins::web_search::bounded_body;
use crate::sse::{Event, SseDecoder};
use futures_util::StreamExt;
use reqwest::{header, Client, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::Mutex;

const VERSION: &str = "2025-11-25";
const RPC_TIMEOUT: Duration = Duration::from_secs(25);
const MAX_FRAME: usize = 1024 * 1024;

#[derive(Clone, Deserialize, Serialize)]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

#[derive(Serialize)]
pub struct ServerView {
    pub id: String,
    pub name: String,
    pub transport: String,
    pub enabled: bool,
    pub status: &'static str,
    pub tool_count: usize,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct ToolSummary {
    pub name: String,
    pub description: Option<String>,
}

type Slot = Arc<Mutex<ConnectionSlot>>;

#[derive(Clone, Default)]
pub struct McpManager(Arc<StdMutex<HashMap<String, Slot>>>);

#[derive(Default)]
struct ConnectionSlot {
    session: Option<Session>,
    error: Option<String>,
}

struct Session {
    config: McpServerConfig,
    transport: Transport,
    tools: Arc<[Tool]>,
    sequence: u64,
}

enum Transport {
    Stdio(StdioConnection),
    Http(HttpConnection),
}

struct StdioConnection {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Drop for StdioConnection {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            // A dedicated process group also terminates runners such as npx and their child.
            unsafe {
                libc::kill(-(pid as libc::pid_t), libc::SIGKILL);
            }
        }
        let _ = self.child.start_kill();
    }
}

#[derive(Clone)]
struct HttpConnection {
    client: Client,
    url: reqwest::Url,
    headers: header::HeaderMap,
    session: Option<header::HeaderValue>,
    version: Option<String>,
}

struct CancelHttpCall {
    connection: HttpConnection,
    id: u64,
    pending: bool,
}

impl Drop for CancelHttpCall {
    fn drop(&mut self) {
        if self.pending {
            let connection = self.connection.clone();
            let id = self.id;
            if let Ok(runtime) = tokio::runtime::Handle::try_current() {
                runtime.spawn(async move {
                    let message = json!({"jsonrpc":"2.0","method":"notifications/cancelled",
                        "params":{"requestId":id,"reason":"mixAi cancelled the call"}});
                    let _ = connection
                        .post(&message)
                        .timeout(Duration::from_secs(3))
                        .send()
                        .await;
                });
            }
        }
    }
}

impl HttpConnection {
    fn post(&self, message: &Value) -> reqwest::RequestBuilder {
        let mut request = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(header::ACCEPT, "application/json, text/event-stream")
            .json(message);
        if let Some(session) = &self.session {
            request = request.header("MCP-Session-Id", session.clone());
        }
        if let Some(version) = &self.version {
            request = request.header("MCP-Protocol-Version", version.as_str());
        }
        request
    }

    async fn send(&mut self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        let mut cancellation =
            id.filter(|_| message["method"] == "tools/call")
                .map(|id| CancelHttpCall {
                    connection: self.clone(),
                    id,
                    pending: true,
                });
        let result = self.exchange(message, id).await;
        if let Some(cancellation) = &mut cancellation {
            cancellation.pending = false;
        }
        result
    }

    async fn exchange(&mut self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        let response = self
            .post(message)
            .send()
            .await
            .map_err(|err| err.without_url().to_string())?;
        if !response.status().is_success() {
            return Err(format!("MCP 返回 HTTP {}", response.status().as_u16()));
        }
        if message["method"] == "initialize" {
            self.session = response.headers().get("mcp-session-id").cloned();
        }
        let Some(id) = id else {
            return Ok(Value::Null);
        };
        let event_stream = response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|kind| kind.starts_with("text/event-stream"));
        if event_stream {
            read_http_events(response, id).await
        } else {
            let (body, clipped) = bounded_body(response, MAX_FRAME).await?;
            if clipped {
                return Err("MCP 响应超过 1 MiB".into());
            }
            let response = serde_json::from_slice::<Value>(&body).map_err(|err| err.to_string())?;
            if response["id"].as_u64() != Some(id) {
                return Err("MCP 响应 ID 不匹配".into());
            }
            rpc_result(response)
        }
    }
}

async fn read_http_events(response: Response, id: u64) -> Result<Value, String> {
    let mut body = response.bytes_stream();
    let mut decoder = SseDecoder::default();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|err| err.without_url().to_string())?;
        for event in decoder.push(&chunk)? {
            if let Event::Data(value) = event {
                if value["id"].as_u64() == Some(id) && value.get("method").is_none() {
                    return rpc_result(value);
                }
            }
        }
    }
    Err("MCP 事件流未返回对应的响应".into())
}

impl StdioConnection {
    async fn write(&mut self, message: &Value) -> Result<(), String> {
        let mut frame = serde_json::to_vec(message).map_err(|err| err.to_string())?;
        frame.push(b'\n');
        self.input
            .write_all(&frame)
            .await
            .map_err(|err| err.to_string())?;
        self.input.flush().await.map_err(|err| err.to_string())
    }

    async fn send(&mut self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        self.write(message).await?;
        let Some(id) = id else {
            return Ok(Value::Null);
        };
        loop {
            let mut line = Vec::new();
            (&mut self.output)
                .take((MAX_FRAME + 1) as u64)
                .read_until(b'\n', &mut line)
                .await
                .map_err(|err| err.to_string())?;
            if line.is_empty() {
                return Err("MCP stdio 进程已退出".into());
            }
            if line.len() > MAX_FRAME {
                return Err("MCP stdio 响应超过 1 MiB".into());
            }
            let response: Value = serde_json::from_slice(&line)
                .map_err(|err| format!("MCP stdio 输出无效：{err}"))?;
            if let Some(method) = response["method"].as_str() {
                if let Some(id) = response.get("id") {
                    let reply = if method == "ping" {
                        json!({"jsonrpc":"2.0","id":id,"result":{}})
                    } else {
                        json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":"Method not found"}})
                    };
                    self.write(&reply).await?;
                }
            } else if response["id"].as_u64() == Some(id) {
                return rpc_result(response);
            }
        }
    }
}

fn rpc_result(mut response: Value) -> Result<Value, String> {
    if let Some(result) = response.get_mut("result") {
        return Ok(result.take());
    }
    let error = response["error"]["message"]
        .as_str()
        .unwrap_or("MCP 返回无效的 JSON-RPC 响应");
    Err(error.chars().take(500).collect())
}

pub fn validate(config: &McpServerConfig) -> Result<(), String> {
    if config.id.is_empty()
        || config.id.len() > 64
        || config
            .id
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\'))
        || config.name.trim().is_empty()
    {
        return Err("MCP Server ID 或名称无效".into());
    }
    match config.transport.as_str() {
        "stdio"
            if config
                .command
                .as_deref()
                .is_some_and(|command| !command.trim().is_empty()) =>
        {
            Ok(())
        }
        "http" => {
            crate::config::upstream_url(config.url.as_deref().ok_or("请填写 MCP URL")?)?;
            http_headers(config).map(drop)
        }
        _ => Err("请选择 stdio 并填写命令，或选择 HTTP 并填写 URL".into()),
    }
}

fn http_headers(config: &McpServerConfig) -> Result<header::HeaderMap, String> {
    let mut headers = header::HeaderMap::new();
    for (name, value) in &config.headers {
        let name =
            header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| "MCP 请求头名称无效")?;
        if matches!(
            name.as_str(),
            "mcp-session-id" | "mcp-protocol-version" | "host" | "content-length"
        ) {
            return Err(format!("请求头 {name} 由 MCP 客户端管理"));
        }
        let value = header::HeaderValue::from_str(value).map_err(|_| "MCP 请求头值无效")?;
        headers.insert(name, value);
    }
    Ok(headers)
}

impl Session {
    async fn connect(client: &Client, config: &McpServerConfig) -> Result<Self, String> {
        validate(config)?;
        let transport = if config.transport == "stdio" {
            let mut command = Command::new(config.command.as_deref().unwrap());
            let path = std::env::var("PATH").unwrap_or_default();
            #[cfg(unix)]
            let path_env = format!("/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:{path}");
            #[cfg(windows)]
            let path_env = path;
            #[cfg(unix)]
            let stdio_env: &[&str] = &["HOME", "USER", "LOGNAME", "LANG", "TMPDIR", "SHELL"];
            #[cfg(windows)]
            let stdio_env: &[&str] = &[
                "USERNAME",
                "USERPROFILE",
                "LANG",
                "TEMP",
                "TMP",
                "SystemRoot",
                "COMSPEC",
            ];
            command
                .args(&config.args)
                .env_clear()
                .env("PATH", path_env)
                .envs(
                    stdio_env
                        .iter()
                        .filter_map(|key| std::env::var_os(key).map(|value| (*key, value))),
                )
                .envs(&config.env)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            #[cfg(unix)]
            command.process_group(0);
            let mut child = command
                .spawn()
                .map_err(|err| format!("MCP 进程启动失败：{err}"))?;
            let input = child.stdin.take().ok_or("MCP stdin 不可用")?;
            let output = BufReader::new(child.stdout.take().ok_or("MCP stdout 不可用")?);
            Transport::Stdio(StdioConnection {
                child,
                input,
                output,
            })
        } else {
            Transport::Http(HttpConnection {
                client: client.clone(),
                url: crate::config::upstream_url(config.url.as_deref().unwrap())?,
                headers: http_headers(config)?,
                session: None,
                version: None,
            })
        };
        let mut session = Self {
            config: config.clone(),
            transport,
            tools: Arc::from([]),
            sequence: 0,
        };
        let ready = session
            .rpc(
                "initialize",
                json!({
                    "protocolVersion": VERSION, "capabilities": {},
                    "clientInfo": {"name":"mixAi","version":env!("CARGO_PKG_VERSION")}
                }),
            )
            .await?;
        let version = ready["protocolVersion"]
            .as_str()
            .ok_or("MCP 初始化未返回协议版本")?;
        if !matches!(
            version,
            VERSION | "2025-06-18" | "2025-03-26" | "2024-11-05"
        ) {
            return Err(format!("不支持的 MCP 协议版本 {version}"));
        }
        if let Transport::Http(http) = &mut session.transport {
            http.version = Some(version.into());
        }
        session
            .send(
                &json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                None,
            )
            .await?;
        session.refresh().await?;
        Ok(session)
    }

    async fn refresh(&mut self) -> Result<(), String> {
        let mut tools = BTreeMap::new();
        let mut params = json!({});
        for _ in 0..16 {
            let mut response = self.rpc("tools/list", params).await?;
            let page: Vec<Tool> = serde_json::from_value(response["tools"].take())
                .map_err(|err| format!("MCP 工具列表无效：{err}"))?;
            for tool in page {
                tools.insert(tool.name.clone(), tool);
            }
            if tools.len() > 256 {
                return Err("MCP Server 工具数超过 256".into());
            }
            match response["nextCursor"]
                .as_str()
                .filter(|cursor| !cursor.is_empty())
            {
                Some(cursor) => params = json!({"cursor":cursor}),
                None => {
                    self.tools = tools.into_values().collect::<Vec<_>>().into();
                    return Ok(());
                }
            }
        }
        Err("MCP 工具列表分页过多".into())
    }

    async fn rpc(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.sequence += 1;
        let id = self.sequence;
        self.send(
            &json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}),
            Some(id),
        )
        .await
    }

    async fn send(&mut self, message: &Value, id: Option<u64>) -> Result<Value, String> {
        let response = async {
            match &mut self.transport {
                Transport::Stdio(connection) => connection.send(message, id).await,
                Transport::Http(connection) => connection.send(message, id).await,
            }
        };
        tokio::time::timeout(RPC_TIMEOUT, response)
            .await
            .map_err(|_| "MCP 请求超时".to_owned())?
    }
}

impl McpManager {
    fn slot(&self, id: &str) -> Slot {
        self.0
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .clone()
    }

    pub fn invalidate(&self, id: &str) {
        self.0.lock().unwrap().remove(id);
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub async fn tools(
        &self,
        client: &Client,
        config: &McpServerConfig,
        force: bool,
    ) -> Result<Arc<[Tool]>, String> {
        let slot = self.slot(&config.id);
        let mut slot = slot.lock().await;
        let result = async {
            let session = match slot.session.take() {
                Some(mut session) if session.config == *config => {
                    if force {
                        match session.refresh().await {
                            Err(error) if error == "MCP 返回 HTTP 404" => {
                                session = Session::connect(client, config).await?;
                            }
                            result => result?,
                        }
                    }
                    session
                }
                _ => Session::connect(client, config).await?,
            };
            let tools = session.tools.clone();
            slot.session = Some(session);
            Ok(tools)
        }
        .await;
        slot.error = result.as_ref().err().cloned();
        result
    }

    pub async fn call(
        &self,
        client: &Client,
        config: &McpServerConfig,
        name: &str,
        arguments: Value,
    ) -> Result<Value, String> {
        let slot = self.slot(&config.id);
        let mut slot = slot.lock().await;
        let mut session = match slot.session.take() {
            Some(session) if session.config == *config => session,
            _ => Session::connect(client, config).await?,
        };
        if !session.tools.iter().any(|tool| tool.name == name) {
            slot.session = Some(session);
            return Err(format!("MCP 工具 {name} 未挂载"));
        }
        let response = session
            .rpc("tools/call", json!({"name":name,"arguments":arguments}))
            .await;
        if response.is_ok() {
            slot.session = Some(session);
            slot.error = None;
        } else {
            slot.error = response.as_ref().err().cloned();
        }
        response
    }

    pub fn view(&self, config: &McpServerConfig) -> ServerView {
        let (status, tool_count, error) = self.catalog_status(config);
        ServerView {
            id: config.id.clone(),
            name: config.name.clone(),
            transport: config.transport.clone(),
            enabled: config.enabled,
            status,
            tool_count,
            error,
        }
    }

    fn catalog_status(&self, config: &McpServerConfig) -> (&'static str, usize, Option<String>) {
        if !config.enabled {
            return ("disabled", 0, None);
        }
        let Some(slot) = self.0.lock().unwrap().get(&config.id).cloned() else {
            return ("idle", 0, None);
        };
        let Ok(slot) = slot.try_lock() else {
            return ("connecting", 0, None);
        };
        if let Some(session) = slot
            .session
            .as_ref()
            .filter(|session| session.config == *config)
        {
            return ("connected", session.tools.len(), None);
        }
        if let Some(error) = &slot.error {
            return ("error", 0, Some(error.clone()));
        }
        ("idle", 0, None)
    }

    pub fn cached_tools(&self, config: &McpServerConfig) -> Result<Arc<[Tool]>, String> {
        if !config.enabled {
            return Err("MCP Server 已停用".into());
        }
        let slot = self
            .0
            .lock()
            .unwrap()
            .get(&config.id)
            .cloned()
            .ok_or("MCP Server 尚未连接")?;
        let slot = slot
            .try_lock()
            .map_err(|_| "MCP Server 正在处理请求，请稍后重试")?;
        let session = slot
            .session
            .as_ref()
            .filter(|session| session.config == *config)
            .ok_or("MCP Server 尚未连接")?;
        Ok(session.tools.clone())
    }
}

#[derive(Deserialize)]
struct Imported {
    #[serde(rename = "mcpServers")]
    servers: BTreeMap<String, McpServerConfig>,
}

pub fn import_json(contents: &str) -> Result<Vec<McpServerConfig>, String> {
    let imported: Imported =
        serde_json::from_str(contents).map_err(|err| format!("MCP 导入 JSON 无效：{err}"))?;
    imported
        .servers
        .into_iter()
        .map(|(id, mut config)| {
            config.id = id;
            if config.name.trim().is_empty() {
                config.name = config.id.clone();
            }
            if config.transport.is_empty() {
                config.transport = if config.url.is_some() {
                    "http"
                } else {
                    "stdio"
                }
                .into();
            }
            validate(&config)?;
            Ok(config)
        })
        .collect()
}
