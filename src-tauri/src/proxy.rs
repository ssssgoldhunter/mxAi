use crate::config::{Protocol, DEFAULT_MAX_TOKENS};
use crate::gateway::{self, ChatEndpoint, Thinking};
use crate::process::{LlamaManager, RequestLease};
use crate::quota::CloudMonitor;
use crate::sse::{Event, SseDecoder};
use crate::usage_db::{UsageDb, UsageTrace};
use axum::body::{to_bytes, Body};
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tower_http::cors::CorsLayer;

pub async fn bind(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await
}

pub async fn bind_with_mode(port: u16, lan: bool) -> std::io::Result<TcpListener> {
    if lan {
        TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)).await
    } else {
        bind(port).await
    }
}

pub struct LanChange {
    pub lan: bool,
    pub result: oneshot::Sender<Result<(), String>>,
}

struct GatewayListener {
    listener: Option<TcpListener>,
    port: u16,
    lan: bool,
    changes: mpsc::Receiver<LanChange>,
}

impl axum::serve::Listener for GatewayListener {
    type Io = TcpStream;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (TcpStream, SocketAddr) {
        loop {
            if self.listener.is_none() {
                match bind_with_mode(self.port, self.lan).await {
                    Ok(listener) => self.listener = Some(listener),
                    Err(err) => {
                        eprintln!("网关监听恢复失败：{err}");
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        continue;
                    }
                }
            }
            let listener = self.listener.as_mut().expect("listener is bound");
            tokio::select! {
                biased;
                Some(change) = self.changes.recv() => {
                    if change.lan == self.lan {
                        let _ = change.result.send(Ok(()));
                        continue;
                    }
                    drop(self.listener.take());
                    match bind_with_mode(self.port, change.lan).await {
                        Ok(listener) => {
                            self.listener = Some(listener);
                            self.lan = change.lan;
                            let _ = change.result.send(Ok(()));
                        }
                        Err(err) => {
                            self.listener = bind_with_mode(self.port, self.lan).await.ok();
                            let _ = change.result.send(Err(format!("无法切换局域网监听：{err}")));
                        }
                    }
                }
                connection = axum::serve::Listener::accept(listener) => return connection,
            }
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        let ip = if self.lan {
            Ipv4Addr::UNSPECIFIED
        } else {
            Ipv4Addr::LOCALHOST
        };
        Ok(SocketAddr::from((ip, self.port)))
    }
}

#[derive(Clone)]
struct Peer(SocketAddr);

impl axum::extract::connect_info::Connected<axum::serve::IncomingStream<'_, GatewayListener>>
    for Peer
{
    fn connect_info(stream: axum::serve::IncomingStream<'_, GatewayListener>) -> Self {
        Self(*stream.remote_addr())
    }
}

pub async fn serve(
    listener: TcpListener,
    manager: LlamaManager,
    monitor: CloudMonitor,
    usage_db: Option<UsageDb>,
) -> std::io::Result<()> {
    let addr = listener.local_addr()?;
    let (control, changes) = mpsc::channel(1);
    *manager.lan_control.lock().unwrap() = Some(control);
    let listener = GatewayListener {
        listener: Some(listener),
        port: addr.port(),
        lan: addr.ip().is_unspecified(),
        changes,
    };
    let router = Router::new()
        .route("/health", get(health))
        .route("/v1/models", get(openai_models))
        .route("/v1/chat/completions", post(chat))
        .route("/admin/status", get(status))
        .route("/admin/models", get(models))
        .route("/admin/model/load", post(load_model))
        .route("/admin/model/unload", post(unload_model))
        .route("/admin/logs", get(logs))
        .layer(middleware::from_fn_with_state(
            manager.clone(),
            require_lan_access,
        ))
        .layer(Extension(usage_db))
        .layer(Extension(monitor))
        .layer(CorsLayer::permissive())
        .with_state(manager);
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<Peer>(),
    )
    .await
}

async fn require_lan_access(
    State(manager): State<LlamaManager>,
    ConnectInfo(Peer(peer)): ConnectInfo<Peer>,
    request: Request,
    next: Next,
) -> Response {
    if peer.ip().is_loopback() {
        return next.run(request).await;
    }
    let config = manager.get_config().await;
    if !config.lan_access {
        return error(StatusCode::FORBIDDEN, "局域网共享已关闭");
    }
    let admin = request.uri().path().starts_with("/admin/");
    let key = config.lan_api_key.as_deref();
    if admin && key.is_none() {
        return error(StatusCode::FORBIDDEN, "远程管理需要配置局域网密钥");
    }
    if let Some(key) = key {
        let headers = request.headers();
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .is_some_and(|(scheme, value)| scheme.eq_ignore_ascii_case("bearer") && value == key);
        let admin_token = admin
            && headers
                .get("x-admin-token")
                .is_some_and(|value| value.as_bytes() == key.as_bytes());
        if !(bearer || admin_token || request.uri().path() == "/health") {
            return error(StatusCode::UNAUTHORIZED, "局域网访问密钥缺失或无效");
        }
    }
    next.run(request).await
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn openai_models(State(manager): State<LlamaManager>) -> Json<Value> {
    let config = manager.get_config().await;
    let models =
        gateway::catalog(&manager.client, &manager.lan_probes, &config, manager.running_ports).await;
    Json(json!({ "object": "list", "data": models }))
}

async fn chat(
    State(manager): State<LlamaManager>,
    Extension(monitor): Extension<CloudMonitor>,
    Extension(usage_db): Extension<Option<UsageDb>>,
    request: Request,
) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(bytes) = to_bytes(body, 64 * 1024 * 1024).await else {
        return error(StatusCode::PAYLOAD_TOO_LARGE, "请求体过大或读取失败");
    };
    let Ok(mut payload) = serde_json::from_slice::<Value>(&bytes) else {
        return error(StatusCode::BAD_REQUEST, "请求体必须为 JSON");
    };
    drop(bytes);
    if !payload["model"].as_str().is_some_and(|name| !name.is_empty()) {
        return error(StatusCode::BAD_REQUEST, "请提供 model");
    }
    let opt_in = payload.get("tools").is_none()
        && parts.headers.get("x-mixai-agent").is_some_and(|value| value == "true");
    if opt_in {
        let local_peer = parts.extensions.get::<ConnectInfo<Peer>>().is_some_and(|info| info.0.0.ip().is_loopback());
        let trusted_origin = parts.headers.get(header::ORIGIN).is_none_or(|origin| {
            matches!(origin.to_str(), Ok("tauri://localhost" | "http://tauri.localhost" | "https://tauri.localhost" | "http://127.0.0.1:1420"))
        });
        if !local_peer || !trusted_origin {
            return error(StatusCode::FORBIDDEN, "内置 Agent 仅接受来自本机的显式调用");
        }
        let mut options = match payload.as_object_mut().and_then(|object| object.remove("mixai_agent")) {
            None => crate::agent::Options::default(),
            Some(value) => match serde_json::from_value::<crate::agent::Options>(value) {
                Ok(options) => options,
                Err(_) => return error(StatusCode::BAD_REQUEST, "mixai_agent 选项无效"),
            },
        };
        if let Some(ticket) = options.workspace_ticket.take() {
            match manager.desktop.take_ticket(&ticket) {
                Ok(workspace) => options.workspace = Some(workspace),
                Err(message) => return error(StatusCode::FORBIDDEN, &message),
            }
            options.web = false;
            options.mcp = false;
            options.skills = false;
        }
        let forward = ChatForward { manager: manager.clone(), monitor, usage_db, headers: parts.headers, agent: true,
            local_only: options.workspace.is_some(), query: parts.uri.query().map(str::to_owned) };
        return crate::agent::run(manager, payload, options, move |payload| forward_chat(forward.clone(), payload)).await;
    }
    forward_chat(ChatForward { manager, monitor, usage_db, headers: parts.headers, agent: false, local_only: false,
        query: parts.uri.query().map(str::to_owned) }, payload).await
}

#[derive(Clone)]
struct ChatForward {
    manager: LlamaManager,
    monitor: CloudMonitor,
    usage_db: Option<UsageDb>,
    headers: HeaderMap,
    agent: bool,
    local_only: bool,
    query: Option<String>,
}

async fn forward_chat(forward: ChatForward, mut payload: Value) -> Response {
    let ChatForward { manager, monitor, usage_db, mut headers, query, agent, local_only } = forward;
    let requested = payload["model"].as_str().unwrap_or_default();
    let config = manager.get_config().await;
    let route = match gateway::route_chat(
        &manager.client,
        &manager.lan_probes,
        &config,
        manager.running_ports,
        requested,
    )
    .await
    {
        Ok(route) => route,
        Err(message) => return error(StatusCode::BAD_REQUEST, &message),
    };
    if local_only && !matches!(&route.endpoint, ChatEndpoint::Local { .. }) {
        return error(StatusCode::FORBIDDEN, "本机操作只支持由 mixAi 启动的 GGUF 模型");
    }

    let requested = requested.to_owned();
    strip_hop_headers(&mut headers);
    for name in [
        header::HOST,
        header::CONTENT_LENGTH,
        header::AUTHORIZATION,
        header::COOKIE,
        header::ORIGIN,
        header::REFERER,
        header::HeaderName::from_static("x-admin-token"),
        header::HeaderName::from_static("x-api-key"),
        header::HeaderName::from_static("anthropic-version"),
        header::HeaderName::from_static("content-encoding"),
        header::HeaderName::from_static("x-mixai-agent"),
    ] {
        headers.remove(name);
    }
    headers.insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/json"),
    );
    let mut trace = usage_db
        .as_ref()
        .zip(route.usage_source)
        .map(|(db, source)| db.trace(source, route.model.clone()));
    let (mut url, key, protocol, lease) = match route.endpoint {
        ChatEndpoint::Local { path } => {
            let lease = match manager.ensure_running(Some(&path)).await {
                Ok(lease) => lease,
                Err(err) => {
                    eprintln!("JIT model startup failed: {err}");
                    if let Some(trace) = &mut trace {
                        trace.status(503);
                        trace.finish().await;
                    }
                    return error(StatusCode::SERVICE_UNAVAILABLE, &err);
                }
            };
            let url = format!("http://127.0.0.1:{}/v1/chat/completions", lease.port())
                .parse::<reqwest::Url>()
                .expect("loopback URL");
            (url, String::new(), Protocol::Openai, Some(lease))
        }
        ChatEndpoint::External { url, key, protocol } => (url, key, protocol, None),
    };
    url.set_query(query.as_deref());
    payload["model"] = json!(lease
        .as_ref()
        .map_or(route.model.as_str(), RequestLease::alias));
    if payload["max_tokens"].is_null() && payload["max_completion_tokens"].is_null() {
        let limit = if matches!(route.thinking, Thinking::Openai)
            && (route.model.starts_with("gpt-5")
                || route.model.starts_with("gpt-6")
                || route.model.starts_with('o'))
        {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        payload[limit] = json!(route.options.max_tokens.unwrap_or(DEFAULT_MAX_TOKENS));
    }
    let stream = payload["stream"].as_bool().unwrap_or(false);
    if agent || trace.is_some() {
        headers.insert(
            header::ACCEPT_ENCODING,
            header::HeaderValue::from_static("identity"),
        );
    }
    if trace.is_some() {
        if stream && payload.get("stream_options").is_none() {
            payload["stream_options"] = json!({"include_usage": true});
        }
    }
    let include_usage = payload["stream_options"]["include_usage"]
        .as_bool()
        .unwrap_or(false);
    let payload = if protocol == Protocol::Anthropic {
        match crate::anthropic::request(&payload, &route.model, route.options.enable_thinking, agent) {
            Ok(payload) => payload,
            Err(message) => return error(StatusCode::BAD_REQUEST, &message),
        }
    } else {
        if let Some(enabled) = route.options.enable_thinking {
            apply_thinking(&mut payload, route.thinking, enabled);
        }
        payload
    };
    let upstream = crate::cloud::authorize(
        manager.client.post(url).headers(headers).json(&payload),
        protocol,
        &key,
    );
    drop(payload);
    let response = if let Some(lease) = &lease {
        tokio::select! {
            biased;
            _ = lease.stopped() => {
                if let Some(trace) = &mut trace { trace.status(503); trace.finish().await; }
                return error(StatusCode::SERVICE_UNAVAILABLE, "本机模型已卸载");
            },
            response = upstream.send() => response,
        }
    } else {
        upstream.send().await
    };
    match response {
        Ok(response) => {
            if let Some(id) = &route.cloud_provider_id {
                monitor.observe_headers(id, &route.model, response.headers());
            }
            if let Some(mut trace) = trace {
                trace.status(response.status().as_u16());
                relay_metered(response, stream, lease, trace).await
            } else if protocol == Protocol::Anthropic {
                crate::anthropic::response(response, requested, stream, include_usage, agent).await
            } else {
                relay(response, lease)
            }
        }
        Err(_) => {
            if let Some(trace) = &mut trace {
                trace.status(502);
                trace.finish().await;
            }
            error(StatusCode::BAD_GATEWAY, "上游请求失败，请检查服务状态")
        }
    }
}

fn apply_thinking(payload: &mut Value, style: Thinking, enabled: bool) {
    match style {
        Thinking::Native => {
            if !payload["chat_template_kwargs"].is_object() {
                payload["chat_template_kwargs"] = json!({});
            }
            if let Some(kwargs) = payload["chat_template_kwargs"].as_object_mut() {
                if enabled {
                    kwargs.entry("enable_thinking").or_insert(json!(true));
                } else {
                    kwargs.insert("enable_thinking".into(), json!(false));
                }
            }
        }
        Thinking::Typed if payload["thinking"].is_null() => {
            payload["thinking"] = json!({"type": if enabled { "enabled" } else { "disabled" }})
        }
        Thinking::Openai | Thinking::Effort | Thinking::Ollama
            if payload["reasoning_effort"].is_null() =>
        {
            payload["reasoning_effort"] = json!(if enabled { "medium" } else { "none" })
        }
        _ => {}
    }
}

fn relay(upstream: reqwest::Response, lease: Option<RequestLease>) -> Response {
    let (status, headers) = response_parts(&upstream);
    // Hold the local model lease until the response body ends or the client disconnects.
    let stream = upstream.bytes_stream().map(move |chunk| {
        let _active_request = &lease;
        chunk
    });
    response(status, headers, Body::from_stream(stream))
}

async fn relay_metered(
    upstream: reqwest::Response,
    stream: bool,
    lease: Option<RequestLease>,
    mut trace: UsageTrace,
) -> Response {
    let (status, headers) = response_parts(&upstream);
    let is_json = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("application/json"));
    if !stream || !status.is_success() || is_json {
        return match upstream.bytes().await {
            Ok(bytes) => {
                if let Ok(data) = serde_json::from_slice::<Value>(&bytes) {
                    trace.observe(&data);
                }
                trace.finish().await;
                response(status, headers, Body::from(bytes))
            }
            Err(_) => {
                trace.failed();
                trace.finish().await;
                error(StatusCode::BAD_GATEWAY, "读取上游响应失败")
            }
        };
    }

    let mut upstream = upstream.bytes_stream();
    let body = async_stream::stream! {
        let _lease = lease;
        let mut decoder = Some(SseDecoder::default());
        while let Some(chunk) = upstream.next().await {
            match &chunk {
                Ok(bytes) => {
                    if let Some(parser) = &mut decoder {
                        match parser.push(bytes) {
                            Ok(events) => {
                                let mut done = false;
                                for event in events {
                                    match event {
                                        Event::Data(value) => trace.observe(&value),
                                        Event::Done => done = true,
                                    }
                                }
                                if done { trace.finish().await; }
                            }
                            Err(_) => decoder = None,
                        }
                    }
                }
                Err(_) => { trace.failed(); trace.finish().await; }
            }
            yield chunk;
        }
        trace.finish().await;
    };
    response(status, headers, Body::from_stream(body))
}

fn response_parts(upstream: &reqwest::Response) -> (StatusCode, HeaderMap) {
    let mut headers = upstream.headers().clone();
    strip_hop_headers(&mut headers);
    headers.remove(header::SET_COOKIE);
    (upstream.status(), headers)
}

fn response(status: StatusCode, headers: HeaderMap, body: Body) -> Response {
    let mut response = Response::new(body);
    *response.status_mut() = status;
    *response.headers_mut() = headers;
    response
}

fn strip_hop_headers(headers: &mut HeaderMap) {
    let connection = headers
        .get_all(header::CONNECTION)
        .iter()
        .cloned()
        .collect::<Vec<_>>();
    for value in connection {
        if let Ok(value) = value.to_str() {
            for name in value.split(',') {
                headers.remove(name.trim());
            }
        }
    }
    for name in [
        "connection",
        "keep-alive",
        "proxy-authenticate",
        "proxy-authorization",
        "proxy-connection",
        "te",
        "trailer",
        "transfer-encoding",
        "upgrade",
    ] {
        headers.remove(name);
    }
}

async fn status(State(manager): State<LlamaManager>) -> Response {
    admin_result(manager.status().await, StatusCode::INTERNAL_SERVER_ERROR)
}

async fn models(State(manager): State<LlamaManager>) -> Response {
    admin_result(
        manager.list_models().await,
        StatusCode::INTERNAL_SERVER_ERROR,
    )
}

#[derive(Deserialize)]
struct LoadModel {
    #[serde(alias = "relative_path", alias = "model")]
    model_rel_path: String,
}

async fn load_model(State(manager): State<LlamaManager>, Json(input): Json<LoadModel>) -> Response {
    let result = manager
        .switch_model(input.model_rel_path)
        .await
        .map(|()| json!({ "status": "running" }));
    admin_result(result, StatusCode::SERVICE_UNAVAILABLE)
}

#[derive(Deserialize)]
struct UnloadModel {
    #[serde(alias = "model_rel_path", alias = "relative_path")]
    model_id: String,
}

async fn unload_model(
    State(manager): State<LlamaManager>,
    input: Option<Json<UnloadModel>>,
) -> Response {
    let result = if let Some(Json(input)) = input {
        manager.unload(&input.model_id).await;
        Ok(())
    } else {
        manager.stop().await
    }
    .map(|()| json!({ "status": "stopped" }));
    admin_result(result, StatusCode::INTERNAL_SERVER_ERROR)
}

#[derive(Deserialize)]
struct LogQuery {
    model_id: Option<String>,
}

async fn logs(
    State(manager): State<LlamaManager>,
    axum::extract::Query(query): axum::extract::Query<LogQuery>,
) -> Json<Value> {
    Json(json!({ "lines": manager.logs(query.model_id.as_deref()).await }))
}

fn admin_result<T: serde::Serialize>(result: Result<T, String>, failure: StatusCode) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(message) => error(failure, &message),
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (
        status,
        Json(json!({ "error": { "message": message, "type": "server_error" } })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn local_thinking_can_toggle_without_overwriting_other_options() {
        let mut payload = json!({
            "reasoning_effort": "high",
            "chat_template_kwargs": {"enable_thinking": true, "other": 7}
        });
        apply_thinking(&mut payload, Thinking::Native, false);
        assert_eq!(
            payload["chat_template_kwargs"],
            json!({"enable_thinking":false,"other":7})
        );
        assert_eq!(payload["reasoning_effort"], "high");
        let mut fresh = json!({});
        apply_thinking(&mut fresh, Thinking::Native, true);
        assert_eq!(fresh["chat_template_kwargs"]["enable_thinking"], true);
    }

    #[tokio::test]
    async fn gateway_switch_changes_the_listener_and_preserves_existing_connections() {
        let listener = bind(0).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (control, changes) = mpsc::channel(1);
        let mut gateway = GatewayListener {
            listener: Some(listener),
            port,
            lan: false,
            changes,
        };
        let client = TcpStream::connect((Ipv4Addr::LOCALHOST, port))
            .await
            .unwrap();
        let (connection, _) = axum::serve::Listener::accept(&mut gateway).await;
        for enabled in [true, false] {
            let control = control.clone();
            let transition = tokio::spawn(async move {
                let (result, reply) = oneshot::channel();
                control
                    .send(LanChange {
                        lan: enabled,
                        result,
                    })
                    .await
                    .unwrap();
                reply.await.unwrap().unwrap();
                TcpStream::connect((Ipv4Addr::LOCALHOST, port))
                    .await
                    .unwrap()
            });
            let _ = tokio::time::timeout(
                Duration::from_secs(2),
                axum::serve::Listener::accept(&mut gateway),
            )
            .await
            .unwrap();
            assert_eq!(gateway.lan, enabled);
            transition.await.unwrap();
        }
        assert_eq!(connection.local_addr().unwrap().port(), port);
        assert_eq!(client.peer_addr().unwrap().port(), port);
    }

    #[tokio::test]
    async fn remote_gateway_calls_require_the_configured_key() {
        let manager = LlamaManager::new(Config {
            lan_access: true,
            lan_api_key: Some("testing-only".into()),
            ..Default::default()
        })
        .unwrap();
        let app = Router::new()
            .route("/v1/models", get(|| async { "models" }))
            .route("/admin/status", get(|| async { "status" }))
            .layer(middleware::from_fn_with_state(manager, require_lan_access))
            .layer(Extension(ConnectInfo(Peer(
                "192.0.2.10:4567".parse().unwrap(),
            ))));
        let listener = bind(0).await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        for path in ["v1/models", "admin/status"] {
            let url = format!("{origin}/{path}");
            assert_eq!(
                client.get(&url).send().await.unwrap().status(),
                StatusCode::UNAUTHORIZED
            );
            assert!(client
                .get(url)
                .bearer_auth("testing-only")
                .send()
                .await
                .unwrap()
                .status()
                .is_success());
        }
        task.abort();
    }
}
