use crate::cloud::{self, upstream_error};
use crate::config::{upstream_url, Protocol, RemoteNode};
use reqwest::{Client, Method, RequestBuilder, Url};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const SNAPSHOT_LIFETIME: Duration = Duration::from_secs(1);
const CHAT_LIFETIME: Duration = Duration::from_secs(60);
const IDLE_CACHE_LIFETIME: Duration = Duration::from_secs(300);

pub struct LanUrls {
    pub origin_url: Url,
    pub openai_base_url: Url,
    explicit_v1: bool,
}

pub fn normalize_lan_urls(raw_url: &str) -> Result<LanUrls, String> {
    let mut origin_url = upstream_url(raw_url.trim())?;
    let mut segments: Vec<_> = origin_url
        .path()
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    while let Some(segment) = segments.last() {
        if segment.eq_ignore_ascii_case("completions") {
            segments.pop();
            if segments
                .last()
                .is_some_and(|part| part.eq_ignore_ascii_case("chat"))
            {
                segments.pop();
            }
        } else if segment.eq_ignore_ascii_case("models") {
            segments.pop();
        } else {
            break;
        }
    }
    let explicit_v1 = segments
        .last()
        .is_some_and(|part| part.eq_ignore_ascii_case("v1"));
    while segments
        .last()
        .is_some_and(|part| part.eq_ignore_ascii_case("v1"))
    {
        segments.pop();
    }
    let path = format!("/{}", segments.join("/"));
    origin_url.set_path(&path);
    let openai_base_url = endpoint(&origin_url, "v1");
    Ok(LanUrls {
        origin_url,
        openai_base_url,
        explicit_v1,
    })
}

pub(crate) fn endpoint(base: &Url, path: &str) -> Url {
    let mut url = base.clone();
    url.set_path(&format!("{}/{}", base.path().trim_end_matches('/'), path));
    url
}

fn display_base(base: &Url) -> String {
    base.as_str().trim_end_matches('/').to_owned()
}

pub fn admin_request(
    client: &Client,
    node: &RemoteNode,
    method: Method,
    path: &str,
    timeout: Duration,
) -> Result<RequestBuilder, String> {
    let urls = normalize_lan_urls(&node.base_url)?;
    Ok(request(
        client,
        node,
        method,
        endpoint(&urls.origin_url, path),
        timeout,
        true,
    ))
}

fn request(
    client: &Client,
    node: &RemoteNode,
    method: Method,
    url: Url,
    timeout: Duration,
    admin: bool,
) -> RequestBuilder {
    let request = cloud::authorize(
        client.request(method, url).timeout(timeout),
        Protocol::Openai,
        node.api_key.trim(),
    );
    let token = node.admin_token.trim();
    if admin && !token.is_empty() {
        request.header("X-Admin-Token", token)
    } else {
        request
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LanKind {
    Managed,
    LlamaServer,
    Ollama,
    Openai,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LanStatus {
    Online,
    Loading,
    Offline,
}

#[derive(Clone, Serialize)]
pub struct LanModel {
    pub id: String,
    pub context_length: Option<u32>,
}

#[derive(Clone, Serialize)]
pub struct LanTask {
    pub id: Option<u64>,
    pub n_past: Option<u64>,
    pub n_predict: Option<u64>,
}

#[derive(Clone, Serialize)]
pub struct LanSlots {
    pub total_slots: usize,
    pub busy_slots: usize,
    pub slot_ctx: Option<u32>,
    pub active_tasks: Vec<LanTask>,
}

#[derive(Clone, Serialize)]
pub struct OllamaModel {
    pub id: String,
    pub size_vram: Option<u64>,
    pub context_length: Option<u32>,
}

#[derive(Clone, Serialize)]
pub struct EndpointCheck {
    pub path: String,
    pub status_code: Option<u16>,
    pub error: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct LanProbe {
    pub node_kind: LanKind,
    pub status: LanStatus,
    pub rtt_ms: Option<u64>,
    pub openai_base_url: String,
    pub models: Vec<LanModel>,
    pub slots: Option<LanSlots>,
    pub ollama_models: Vec<OllamaModel>,
    pub health: EndpointCheck,
    pub model_list: EndpointCheck,
    pub slots_check: EndpointCheck,
    pub managed_status: Option<Value>,
    pub managed_models: Vec<Value>,
}

struct Fetched {
    check: EndpointCheck,
    rtt_ms: Option<u64>,
    body: Option<Value>,
}

impl Fetched {
    fn has_status(&self, code: u16) -> bool {
        self.check.status_code == Some(code)
    }
}

async fn fetch(client: &Client, node: &RemoteNode, url: Url, admin: bool) -> Fetched {
    let mut check = EndpointCheck {
        path: url.path().to_owned(),
        status_code: None,
        error: None,
    };
    let started = Instant::now();
    let response = request(client, node, Method::GET, url, PROBE_TIMEOUT, admin)
        .send()
        .await;
    match response {
        Ok(response) => {
            let rtt_ms = Some(started.elapsed().as_millis() as u64);
            let status = response.status().as_u16();
            check.status_code = Some(status);
            let body = if status == 200 {
                match response.json().await {
                    Ok(body) => Some(body),
                    Err(error) => {
                        check.error = Some(upstream_error(error));
                        None
                    }
                }
            } else {
                check.error = match status {
                    404 | 501 => Some("此节点未提供该端点".into()),
                    _ => response.error_for_status().err().map(upstream_error),
                };
                None
            };
            Fetched {
                check,
                rtt_ms,
                body,
            }
        }
        Err(error) => {
            check.error = Some(upstream_error(error));
            Fetched {
                check,
                rtt_ms: None,
                body: None,
            }
        }
    }
}

fn model_bases(urls: &LanUrls, no_auto_v1: bool, locked: Option<&Url>) -> (Url, Option<Url>) {
    if urls.explicit_v1 {
        return (urls.openai_base_url.clone(), None);
    }
    if no_auto_v1 {
        return (urls.origin_url.clone(), None);
    }
    if locked == Some(&urls.origin_url) {
        (urls.origin_url.clone(), Some(urls.openai_base_url.clone()))
    } else {
        (urls.openai_base_url.clone(), Some(urls.origin_url.clone()))
    }
}

async fn discover_models(
    client: &Client,
    node: &RemoteNode,
    primary: &Url,
    alternate: Option<Url>,
) -> (Url, Fetched) {
    let first = fetch(client, node, endpoint(primary, "models"), false).await;
    if first.has_status(404) {
        if let Some(base) = alternate {
            let second = fetch(client, node, endpoint(&base, "models"), false).await;
            return (base, second);
        }
    }
    (primary.clone(), first)
}

fn string_field<'a>(object: &'a Value, field: &str) -> Option<&'a str> {
    object
        .get(field)?
        .as_str()
        .filter(|value| !value.trim().is_empty())
}

fn positive_ctx(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?)
        .ok()
        .filter(|&value| value > 0)
}

fn context_length(model: &Value) -> Option<u32> {
    positive_ctx(&model["context_length"]).or_else(|| positive_ctx(&model["meta"]["n_ctx_train"]))
}

fn parse_model_list(body: &Value) -> Vec<LanModel> {
    let mut models = Vec::<LanModel>::new();
    for entries in ["data", "models"] {
        let allow_new_ids = models.is_empty();
        for model in body[entries].as_array().into_iter().flatten() {
            let Some(id) = string_field(model, "id").or_else(|| string_field(model, "name")) else {
                continue;
            };
            if let Some(previous) = models.iter_mut().find(|previous| previous.id == id) {
                previous.context_length = previous.context_length.or_else(|| context_length(model));
            } else if allow_new_ids {
                models.push(LanModel {
                    id: id.to_owned(),
                    context_length: context_length(model),
                });
            }
        }
    }
    models
}

fn parse_slots(body: &Value) -> Option<LanSlots> {
    let slots = body.as_array()?;
    let active_tasks: Vec<_> = slots
        .iter()
        .filter(|slot| {
            let state = &slot["state"];
            slot["is_processing"].as_bool() == Some(true)
                || (!state.is_null()
                    && state.as_f64() != Some(0.0)
                    && state.as_bool() != Some(false)
                    && !state
                        .as_str()
                        .is_some_and(|value| value.eq_ignore_ascii_case("idle") || value == "0"))
        })
        .map(|slot| LanTask {
            id: slot["id"].as_u64(),
            n_past: slot["n_past"].as_u64(),
            n_predict: slot["n_predict"].as_u64(),
        })
        .collect();
    Some(LanSlots {
        total_slots: slots.len(),
        busy_slots: active_tasks.len(),
        slot_ctx: slots.iter().find_map(|slot| positive_ctx(&slot["n_ctx"])),
        active_tasks,
    })
}

fn parse_ollama(body: &Value) -> Option<Vec<OllamaModel>> {
    Some(
        body["models"]
            .as_array()?
            .iter()
            .filter_map(|model| {
                let id = string_field(model, "model").or_else(|| string_field(model, "name"))?;
                Some(OllamaModel {
                    id: id.to_owned(),
                    size_vram: model["size_vram"].as_u64(),
                    context_length: positive_ctx(&model["context_length"]),
                })
            })
            .collect(),
    )
}

fn managed_status(body: Value) -> Option<Value> {
    let engine_state = matches!(
        body["state"].as_str(),
        Some("running" | "starting" | "stopped")
    );
    let has_metrics = [
        "system_cpu_usage_percent",
        "cpu_usage_percent",
        "cpu_percent",
        "system_used_memory_mb",
    ]
    .iter()
    .any(|key| body.get(*key).is_some());
    let has_model = ["active_model", "active_alias", "loaded_model", "instances"]
        .iter()
        .any(|key| body.get(*key).is_some());
    (engine_state || has_metrics || has_model).then_some(body)
}

#[derive(Default)]
struct ProbeState {
    locked: Option<Url>,
    model_discovery_at: Option<Instant>,
    snapshot: Option<(Instant, LanProbe)>,
    chat: Option<ChatSuccess>,
}

struct ChatSuccess {
    model: String,
    at: Instant,
}

struct NodeState {
    last_used: Instant,
    state: Arc<Mutex<ProbeState>>,
}

#[derive(PartialEq, Eq, Hash)]
struct ProbeKey {
    id: String,
    base_url: String,
    api_key: String,
    admin_token: String,
    no_auto_v1: bool,
}

impl From<&RemoteNode> for ProbeKey {
    fn from(node: &RemoteNode) -> Self {
        Self {
            id: node.id.clone(),
            base_url: node.base_url.trim().to_owned(),
            api_key: node.api_key.trim().to_owned(),
            admin_token: node.admin_token.trim().to_owned(),
            no_auto_v1: node.no_auto_v1,
        }
    }
}

#[derive(Clone, Default)]
pub struct LanProbes(Arc<Mutex<HashMap<ProbeKey, NodeState>>>);

impl LanProbes {
    fn state(&self, node: &RemoteNode) -> Arc<Mutex<ProbeState>> {
        let mut nodes = self.0.lock().unwrap();
        let now = Instant::now();
        nodes.retain(|_, entry| now.duration_since(entry.last_used) < IDLE_CACHE_LIFETIME);
        let entry = nodes
            .entry(ProbeKey::from(node))
            .or_insert_with(|| NodeState {
                last_used: now,
                state: Arc::new(Mutex::new(ProbeState::default())),
            });
        entry.last_used = now;
        entry.state.clone()
    }

    pub fn retain_configured(&self, nodes: &[RemoteNode]) {
        let configured: std::collections::HashSet<_> = nodes.iter().map(ProbeKey::from).collect();
        self.0
            .lock()
            .unwrap()
            .retain(|key, _| configured.contains(key));
    }

    pub async fn chat_base(&self, client: &Client, node: &RemoteNode) -> Result<Url, String> {
        let urls = normalize_lan_urls(&node.base_url)?;
        let state = self.state(node);
        if let Some(locked) = &state.lock().unwrap().locked {
            return Ok(locked.clone());
        }
        let (primary, alternate) = model_bases(&urls, node.no_auto_v1, None);
        if alternate.is_none() {
            return Ok(primary);
        }
        let started = Instant::now();
        let (base, list) = discover_models(client, node, &primary, alternate).await;
        let mut state = state.lock().unwrap();
        if let Some(locked) = &state.locked {
            return Ok(locked.clone());
        }
        if list.has_status(200) {
            state.locked = Some(base.clone());
            state.model_discovery_at = Some(started);
            return Ok(base);
        }
        Ok(primary)
    }

    pub async fn record_chat_success(&self, node: &RemoteNode, base: Url, model: &str) {
        let entry = self.state(node);
        let mut state = entry.lock().unwrap();
        let now = Instant::now();
        state.locked.get_or_insert(base);
        state.chat = Some(ChatSuccess {
            model: model.into(),
            at: now,
        });
        if let Some((_, snapshot)) = &mut state.snapshot {
            snapshot.status = LanStatus::Online;
            if !snapshot
                .models
                .iter()
                .any(|candidate| candidate.id == model)
            {
                snapshot.models.push(LanModel {
                    id: model.into(),
                    context_length: None,
                });
            }
        }
    }

    pub async fn probe(
        &self,
        client: &Client,
        node: &RemoteNode,
        force: bool,
    ) -> Result<LanProbe, String> {
        let urls = normalize_lan_urls(&node.base_url)?;
        let state = self.state(node);
        let locked = {
            let state = state.lock().unwrap();
            if !force {
                if let Some((at, snapshot)) = &state.snapshot {
                    if at.elapsed() < SNAPSHOT_LIFETIME {
                        return Ok(snapshot.clone());
                    }
                }
            }
            state.locked.clone()
        };
        let started = Instant::now();
        let (primary, alternate) = model_bases(&urls, node.no_auto_v1, locked.as_ref());
        let (mut health, (discovered_base, mut model_list), mut slots_check, admin_check) = tokio::join!(
            fetch(client, node, endpoint(&urls.origin_url, "health"), false),
            discover_models(client, node, &primary, alternate),
            fetch(client, node, endpoint(&urls.origin_url, "slots"), false),
            fetch(
                client,
                node,
                endpoint(&urls.origin_url, "admin/status"),
                true
            ),
        );
        let managed_status = admin_check.body.and_then(managed_status);
        let slots = slots_check.body.as_ref().and_then(parse_slots);
        if slots_check.body.is_some() && slots.is_none() {
            slots_check.check.error = Some("上游未返回槽位数组".into());
        }
        let health_ok = health
            .body
            .as_ref()
            .and_then(|body| string_field(body, "status"))
            == Some("ok");
        if health.body.is_some() && !health_ok {
            health.check.error = Some("健康响应未报告就绪".into());
        }
        if model_list
            .body
            .as_ref()
            .is_some_and(|body| !body["data"].is_array() && !body["models"].is_array())
        {
            model_list.check.error = Some("上游未返回模型列表".into());
        }
        let slot_ctx = slots.as_ref().and_then(|slots| slots.slot_ctx);
        let mut models = model_list
            .body
            .as_ref()
            .map(parse_model_list)
            .unwrap_or_default();
        let (props, ollama_models, managed_models) = tokio::join!(
            async {
                if models.is_empty() || slot_ctx.is_none() {
                    fetch(client, node, endpoint(&urls.origin_url, "props"), false)
                        .await
                        .body
                } else {
                    None
                }
            },
            async {
                if slots.is_none() && managed_status.is_none() {
                    fetch(client, node, endpoint(&urls.origin_url, "api/ps"), false)
                        .await
                        .body
                        .as_ref()
                        .and_then(parse_ollama)
                } else {
                    None
                }
            },
            async {
                if managed_status.is_some() {
                    let response = fetch(
                        client,
                        node,
                        endpoint(&urls.origin_url, "admin/models"),
                        true,
                    )
                    .await;
                    response
                        .body
                        .and_then(|value| {
                            value
                                .as_array()
                                .or_else(|| value["data"].as_array())
                                .cloned()
                        })
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            },
        );
        let prop_id = props
            .as_ref()
            .and_then(|value| string_field(value, "model_alias"));
        let prop_ctx = props
            .as_ref()
            .and_then(|value| positive_ctx(&value["default_generation_settings"]["n_ctx"]));
        if models.is_empty() {
            if let Some(id) = prop_id {
                models.push(LanModel {
                    id: id.to_owned(),
                    context_length: prop_ctx,
                });
            } else if let Some(loaded) = &ollama_models {
                models.extend(loaded.iter().map(|model| LanModel {
                    id: model.id.clone(),
                    context_length: model.context_length,
                }));
            }
        }
        let ollama = ollama_models.is_some();
        let ollama_models = ollama_models.unwrap_or_default();
        let only_model = models.len() == 1;
        for model in &mut models {
            let props_apply = only_model || prop_id == Some(model.id.as_str());
            let ollama_ctx = ollama_models
                .iter()
                .find(|entry| entry.id == model.id)
                .and_then(|entry| entry.context_length);
            model.context_length = slot_ctx
                .or_else(|| prop_ctx.filter(|_| props_apply))
                .or(ollama_ctx)
                .or(model.context_length);
        }

        let mut state = state.lock().unwrap();
        if model_list.has_status(200) && state.model_discovery_at.is_none_or(|at| at <= started) {
            state.locked = Some(discovered_base);
            state.model_discovery_at = Some(started);
        }
        let base = state.locked.as_ref().unwrap_or(&primary);
        let recent_chat = state
            .chat
            .as_ref()
            .filter(|chat| chat.at.elapsed() < CHAT_LIFETIME);
        let status = if health_ok
            || model_list.has_status(200)
            || managed_status.is_some()
            || recent_chat.is_some()
        {
            LanStatus::Online
        } else if health.has_status(503) {
            LanStatus::Loading
        } else {
            LanStatus::Offline
        };
        if let Some(chat) = recent_chat {
            if !models.iter().any(|model| model.id == chat.model) {
                models.push(LanModel {
                    id: chat.model.clone(),
                    context_length: slot_ctx.or(prop_ctx),
                });
            }
        }
        let node_kind = if managed_status.is_some() {
            LanKind::Managed
        } else if slots.is_some() {
            LanKind::LlamaServer
        } else if ollama {
            LanKind::Ollama
        } else {
            LanKind::Openai
        };
        let rtt_ms = if health_ok || health.has_status(503) {
            health.rtt_ms
        } else {
            model_list.rtt_ms.or(health.rtt_ms)
        };
        let snapshot = LanProbe {
            node_kind,
            status,
            rtt_ms,
            openai_base_url: display_base(base),
            models,
            slots,
            ollama_models,
            health: health.check,
            model_list: model_list.check,
            slots_check: slots_check.check,
            managed_status,
            managed_models,
        };
        state.snapshot = Some((Instant::now(), snapshot.clone()));
        Ok(snapshot)
    }
}
