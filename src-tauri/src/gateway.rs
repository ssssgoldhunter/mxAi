use crate::cloud;
use crate::config::{
    CloudProvider, Config, LocalService, ModelOverride, Protocol, RemoteNode,
    DEFAULT_CONTEXT_LENGTH,
};
use crate::lan::{self, LanProbes, LanStatus};
use crate::models::scan_models;
use crate::process::RunningPorts;
use crate::usage_db::UsageSource;
use futures_util::future::join_all;
use reqwest::{Client, Method, Url};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const LOAD_TIMEOUT: Duration = Duration::from_secs(130);

#[derive(Serialize)]
pub struct CatalogModel {
    pub id: String,
    pub object: &'static str,
    pub created: u64,
    pub owned_by: &'static str,
    pub name: String,
    pub source_name: String,
    pub context_length: Option<u32>,
    pub vision: bool,
}

enum Target {
    Local {
        path: String,
    },
    Lan {
        url: Url,
        key: String,
    },
    External {
        base: String,
        key: String,
        protocol: Protocol,
    },
}

#[derive(Clone, Copy)]
pub enum Thinking {
    Native,
    Typed,
    Openai,
    Effort,
    Ollama,
    Unspecified,
}

struct Route {
    key: String,
    native_model: String,
    alias: String,
    source: &'static str,
    source_name: String,
    override_: ModelOverride,
    thinking: Thinking,
    target: Target,
}

pub enum ChatEndpoint {
    Local {
        path: String,
    },
    External {
        url: Url,
        key: String,
        protocol: Protocol,
    },
}

pub struct ChatRoute {
    pub endpoint: ChatEndpoint,
    pub model: String,
    pub options: ModelOverride,
    pub thinking: Thinking,
    pub cloud_provider_id: Option<String>,
    pub usage_source: Option<UsageSource>,
}

pub enum RemoteAction<'a> {
    Status,
    Models,
    Load(&'a str),
    Unload,
}

pub async fn remote_admin(
    client: &Client,
    config: &Config,
    id: &str,
    action: RemoteAction<'_>,
) -> Result<Value, String> {
    let node = config
        .remote_nodes
        .iter()
        .find(|node| node.id == id && node.enabled)
        .ok_or_else(|| "局域网节点不存在或未启用".to_owned())?;
    let (method, endpoint, timeout) = match action {
        RemoteAction::Status => (Method::GET, "admin/status", PROBE_TIMEOUT),
        RemoteAction::Models => (Method::GET, "admin/models", PROBE_TIMEOUT),
        RemoteAction::Load(_) => (Method::POST, "admin/model/load", LOAD_TIMEOUT),
        RemoteAction::Unload => (Method::POST, "admin/model/unload", Duration::from_secs(10)),
    };
    let mut request = lan::admin_request(client, node, method, endpoint, timeout)?;
    if let RemoteAction::Load(path) = action {
        request = request.json(&json!({ "model_rel_path": path }));
    }
    let response = request
        .send()
        .await
        .map_err(cloud::upstream_error)?
        .error_for_status()
        .map_err(cloud::upstream_error)?;
    if response.status() == reqwest::StatusCode::NO_CONTENT {
        return Ok(Value::Null);
    }
    response.json().await.map_err(cloud::upstream_error)
}

async fn local_routes(config: &Config) -> Vec<Route> {
    let scan_config = config.clone();
    let models = tokio::task::spawn_blocking(move || scan_models(&scan_config))
        .await
        .unwrap_or_default();
    models
        .into_iter()
        .map(|model| {
            let path = model.relative_path;
            let key = format!("local/{path}");
            let mut override_ = config
                .model_overrides
                .get(&key)
                .cloned()
                .unwrap_or_default();
            let preset = config.preset(&path);
            override_.context_length = Some(preset.context());
            override_.max_tokens = preset.max_tokens;
            override_.enable_thinking = Some(preset.enable_thinking);
            override_.vision = preset.vision;
            Route {
                key,
                source: "local",
                source_name: "本机 GGUF".into(),
                alias: model.alias.clone(),
                native_model: model.alias,
                override_,
                thinking: Thinking::Native,
                target: Target::Local { path },
            }
        })
        .collect()
}

fn external_route(
    config: &Config,
    source: &'static str,
    key: String,
    source_name: &str,
    model: String,
    target: Target,
    thinking: Thinking,
) -> Route {
    let override_ = config
        .model_overrides
        .get(&key)
        .cloned()
        .unwrap_or_default();
    Route {
        key,
        source,
        source_name: source_name.into(),
        alias: String::new(),
        native_model: model,
        override_,
        thinking,
        target,
    }
}

fn lan_route(
    config: &Config,
    node: &RemoteNode,
    base: &Url,
    model: String,
    context_length: Option<u32>,
) -> Route {
    let mut route = external_route(
        config,
        "lan",
        format!("lan/{}/{model}", node.id),
        &node.name,
        model,
        Target::Lan {
            url: lan::endpoint(base, "chat/completions"),
            key: node.api_key.trim().to_owned(),
        },
        Thinking::Unspecified,
    );
    route.override_.context_length = context_length.or(route.override_.context_length);
    route
}

fn cloud_route(config: &Config, provider: &CloudProvider, model: String) -> Route {
    let preset_id = provider.preset_id.as_deref().or_else(|| {
        cloud::PRESETS
            .iter()
            .find(|preset| preset.base_url == provider.base_url.trim_end_matches('/'))
            .map(|preset| preset.id)
    });
    let thinking = match preset_id {
        Some("glm" | "deepseek") => Thinking::Typed,
        Some("openai") => Thinking::Openai,
        Some("grok") => Thinking::Effort,
        _ => Thinking::Unspecified,
    };
    external_route(
        config,
        "cloud",
        format!("cloud/{}/{model}", provider.id),
        &provider.name,
        model,
        Target::External {
            base: provider.base_url.clone(),
            key: provider.api_key.clone(),
            protocol: provider.protocol,
        },
        thinking,
    )
}

fn service_route(config: &Config, service: &LocalService, model: String) -> Route {
    external_route(
        config,
        "local",
        format!("service/{}/{model}", service.port),
        &format!("{} · {}", service.name, service.port),
        model,
        Target::External {
            base: format!("http://127.0.0.1:{}", service.port),
            key: String::new(),
            protocol: Protocol::Openai,
        },
        if service.port == 11434 {
            Thinking::Ollama
        } else {
            Thinking::Unspecified
        },
    )
}

fn service_routes(config: &Config, ports: RunningPorts) -> impl Iterator<Item = Route> + '_ {
    config
        .local_services
        .iter()
        .filter(move |service| service.port != ports.proxy_port && service.port != ports.llama_port)
        .flat_map(|service| {
            service
                .models
                .iter()
                .map(|name| service_route(config, service, name.clone()))
        })
}

fn cloud_routes(config: &Config) -> impl Iterator<Item = Route> + '_ {
    config
        .cloud_providers
        .iter()
        .filter(|provider| provider.enabled)
        .flat_map(|provider| {
            provider
                .models
                .iter()
                .map(|name| cloud_route(config, provider, name.clone()))
        })
}

async fn lan_routes(client: &Client, probes: &LanProbes, config: &Config) -> Vec<Route> {
    join_all(
        config
            .remote_nodes
            .iter()
            .filter(|node| node.enabled)
            .map(|node| async move {
                let Ok(probe) = probes.probe(client, node, false).await else {
                    return Vec::new();
                };
                if probe.status != LanStatus::Online {
                    return Vec::new();
                }
                let Ok(base) = Url::parse(&probe.openai_base_url) else {
                    return Vec::new();
                };
                probe
                    .models
                    .into_iter()
                    .map(|model| lan_route(config, node, &base, model.id, model.context_length))
                    .collect()
            }),
    )
    .await
    .into_iter()
    .flatten()
    .collect()
}

async fn all_routes(
    client: &Client,
    probes: &LanProbes,
    config: &Config,
    ports: RunningPorts,
) -> Vec<Route> {
    let (local, lan) = tokio::join!(local_routes(config), lan_routes(client, probes, config));
    local
        .into_iter()
        .chain(lan)
        .chain(service_routes(config, ports))
        .chain(cloud_routes(config))
        .filter(|route| route.override_.enabled)
        .collect()
}

pub async fn catalog(
    client: &Client,
    probes: &LanProbes,
    config: &Config,
    ports: RunningPorts,
) -> Vec<CatalogModel> {
    let routes = all_routes(client, probes, config, ports).await;
    let mut counts = HashMap::new();
    for route in &routes {
        if let Some(alias) = route.short_alias() {
            *counts.entry(alias.to_owned()).or_insert(0) += 1;
        }
    }
    routes
        .into_iter()
        .map(|route| CatalogModel {
            id: route
                .short_alias()
                .filter(|alias| route.source != "lan" && counts[*alias] == 1)
                .unwrap_or(&route.key)
                .to_owned(),
            object: "model",
            created: 0,
            owned_by: route.source,
            name: route
                .short_alias()
                .unwrap_or(&route.native_model)
                .to_owned(),
            source_name: route.source_name,
            context_length: route
                .override_
                .context_length
                .or_else(|| (route.source == "cloud").then_some(DEFAULT_CONTEXT_LENGTH)),
            vision: route.override_.vision,
        })
        .collect()
}

impl Route {
    fn short_alias(&self) -> Option<&str> {
        if !self.override_.alias.is_empty() {
            Some(&self.override_.alias)
        } else if !self.alias.is_empty() {
            Some(&self.alias)
        } else {
            None
        }
    }

    fn chat(self) -> Result<ChatRoute, String> {
        if !self.override_.enabled {
            return Err("此模型已在网关中禁用".into());
        }
        let endpoint = match self.target {
            Target::Local { path } => ChatEndpoint::Local { path },
            Target::Lan { url, key } => ChatEndpoint::External {
                url,
                key,
                protocol: Protocol::Openai,
            },
            Target::External {
                base,
                key,
                protocol,
            } => {
                let path = if protocol == Protocol::Anthropic {
                    "messages"
                } else {
                    "chat/completions"
                };
                ChatEndpoint::External {
                    url: cloud::endpoint(&base, path)?,
                    key,
                    protocol,
                }
            }
        };
        let cloud_provider_id = if self.source == "cloud" {
            self.key
                .strip_prefix("cloud/")
                .and_then(|key| key.split_once('/'))
                .map(|(id, _)| id.to_owned())
        } else {
            None
        };
        let usage_source = match self.source {
            "lan" => self
                .key
                .strip_prefix("lan/")
                .and_then(|key| key.split_once('/'))
                .map(|(id, _)| UsageSource {
                    scope: "lan",
                    provider_id: id.to_owned(),
                }),
            "local" => {
                let provider_id = self
                    .key
                    .strip_prefix("service/")
                    .and_then(|key| key.split_once('/'))
                    .map_or_else(|| "local".into(), |(port, _)| format!("service/{port}"));
                Some(UsageSource {
                    scope: "local",
                    provider_id,
                })
            }
            _ => None,
        };
        Ok(ChatRoute {
            endpoint,
            model: self.native_model,
            options: self.override_,
            thinking: self.thinking,
            cloud_provider_id,
            usage_source,
        })
    }
}

pub async fn route_chat(
    client: &Client,
    probes: &LanProbes,
    config: &Config,
    ports: RunningPorts,
    requested: &str,
) -> Result<ChatRoute, String> {
    let unknown = || "找不到模型，请从 /v1/models 选择已启用的模型".to_owned();
    if let Some((source, id, name)) = requested
        .split_once('/')
        .and_then(|(source, rest)| rest.split_once('/').map(|(id, name)| (source, id, name)))
    {
        match source {
            "lan" => {
                let node = config
                    .remote_nodes
                    .iter()
                    .find(|node| node.enabled && node.id == id && !name.is_empty())
                    .ok_or_else(unknown)?;
                let base = probes.chat_base(client, node).await?;
                return lan_route(config, node, &base, name.into(), None).chat();
            }
            "cloud" => {
                return cloud_routes(config)
                    .find(|route| route.key == requested)
                    .ok_or_else(unknown)
                    .and_then(Route::chat)
            }
            "service" => {
                return service_routes(config, ports)
                    .find(|route| route.key == requested)
                    .ok_or_else(unknown)
                    .and_then(Route::chat)
            }
            _ => {}
        }
    }
    if requested.starts_with("local/") {
        return local_routes(config)
            .await
            .into_iter()
            .find(|route| route.key == requested)
            .ok_or_else(unknown)
            .and_then(Route::chat);
    }
    // Local aliases and configured aliases can be resolved without waiting for an offline LAN node.
    let mut configured = local_routes(config).await;
    configured.extend(service_routes(config, ports));
    configured.extend(cloud_routes(config));
    let known_alias = configured
        .iter()
        .any(|route| route.override_.enabled && route.short_alias() == Some(requested));
    let possible_lan_alias = config
        .model_overrides
        .iter()
        .any(|(key, value)| key.starts_with("lan/") && value.enabled && value.alias == requested);
    if !known_alias || possible_lan_alias {
        configured.extend(lan_routes(client, probes, config).await);
    }
    let mut short = configured
        .iter()
        .filter(|route| route.override_.enabled && route.short_alias() == Some(requested));
    if short.next().is_some() {
        if short.next().is_some() {
            return Err("模型短别名重复，请使用 /v1/models 中带来源的模型 ID".into());
        }
        return configured
            .into_iter()
            .find(|route| route.override_.enabled && route.short_alias() == Some(requested))
            .ok_or_else(unknown)
            .and_then(Route::chat);
    }
    let mut aliases = configured.into_iter().filter(|route| {
        route.override_.enabled
            && (route.short_alias() == Some(requested) || route.native_model == requested)
    });
    let route = aliases.next().ok_or_else(unknown)?;
    if aliases.next().is_some() {
        return Err("有多个同名模型，请使用 /v1/models 中带来源的模型 ID".into());
    }
    route.chat()
}
