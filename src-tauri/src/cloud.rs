use crate::config::{upstream_url, CloudProvider, Protocol};
use reqwest::{Client, RequestBuilder, Url};
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Serialize)]
pub struct CloudPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub base_url: &'static str,
    pub protocol: Protocol,
    pub recommended_models: &'static [&'static str],
}

pub const PRESETS: [CloudPreset; 6] = [
    CloudPreset {
        id: "glm",
        name: "GLM（智谱）",
        base_url: "https://open.bigmodel.cn/api/paas/v4",
        protocol: Protocol::Openai,
        recommended_models: &["glm-5", "glm-4.7", "glm-4.7-flash"],
    },
    CloudPreset {
        id: "claude",
        name: "Claude",
        base_url: "https://api.anthropic.com/v1",
        protocol: Protocol::Anthropic,
        recommended_models: &["claude-sonnet-5-5", "claude-opus-5-5", "claude-haiku-5-5"],
    },
    CloudPreset {
        id: "openai",
        name: "OpenAI · Codex",
        base_url: "https://api.openai.com/v1",
        protocol: Protocol::Openai,
        recommended_models: &["gpt-5.4", "gpt-5-mini", "gpt-4.1-mini"],
    },
    CloudPreset {
        id: "minimax",
        name: "MiniMax",
        base_url: "https://api.minimax.chat/v1",
        protocol: Protocol::Openai,
        recommended_models: &["MiniMax-M2.7", "MiniMax-M2.7-highspeed"],
    },
    CloudPreset {
        id: "deepseek",
        name: "DeepSeek",
        base_url: "https://api.deepseek.com/v1",
        protocol: Protocol::Openai,
        recommended_models: &["deepseek-v4-flash", "deepseek-v4-pro"],
    },
    CloudPreset {
        id: "grok",
        name: "Grok（xAI）",
        base_url: "https://api.x.ai/v1",
        protocol: Protocol::Openai,
        recommended_models: &["grok-4.3", "grok-4-1-fast-reasoning"],
    },
];

pub fn endpoint(base: &str, path: &str) -> Result<Url, String> {
    let mut url = upstream_url(base)?;
    let prefix = url.path().trim_end_matches('/');
    let prefix = if prefix.is_empty() { "/v1" } else { prefix };
    url.set_path(&format!("{prefix}/{path}"));
    Ok(url)
}

pub fn authorize(builder: RequestBuilder, protocol: Protocol, key: &str) -> RequestBuilder {
    match protocol {
        Protocol::Anthropic => {
            let request = builder.header("anthropic-version", "2023-06-01");
            if key.is_empty() {
                request
            } else {
                request.header("x-api-key", key)
            }
        }
        Protocol::Openai if !key.is_empty() => builder.bearer_auth(key),
        Protocol::Openai => builder,
    }
}

#[derive(Deserialize)]
struct ModelList {
    data: Vec<UpstreamModel>,
    #[serde(default)]
    has_more: bool,
    #[serde(default)]
    last_id: Option<String>,
}

#[derive(Deserialize)]
struct UpstreamModel {
    id: String,
}

pub async fn fetch_models(
    client: &Client,
    base: &str,
    protocol: Protocol,
    key: &str,
    timeout: Duration,
) -> Result<Vec<String>, String> {
    async fn fetch(
        client: &Client,
        base: &str,
        protocol: Protocol,
        key: &str,
    ) -> Result<Vec<String>, String> {
        let url = endpoint(base, "models")?;
        let mut after = None;
        let mut models = Vec::new();
        loop {
            let mut request = client.get(url.clone());
            if let Some(cursor) = &after {
                request = request.query(&[("after_id", cursor)]);
            }
            let list: ModelList = authorize(request, protocol, key)
                .send()
                .await
                .map_err(upstream_error)?
                .error_for_status()
                .map_err(upstream_error)?
                .json()
                .await
                .map_err(upstream_error)?;
            models.extend(
                list.data
                    .into_iter()
                    .map(|entry| entry.id)
                    .filter(|id| !id.trim().is_empty()),
            );
            if protocol != Protocol::Anthropic || !list.has_more {
                break;
            }
            if list.last_id.is_none() || list.last_id == after {
                return Err("上游模型列表分页游标无效".into());
            }
            after = list.last_id;
        }
        models.sort_unstable();
        models.dedup();
        Ok(models)
    }
    tokio::time::timeout(timeout, fetch(client, base, protocol, key))
        .await
        .map_err(|_| "连接或读取上游超时".to_owned())?
}

#[derive(Serialize)]
pub struct ModelRefresh {
    pub models: Vec<String>,
    pub recommended: &'static [&'static str],
    pub error: Option<String>,
}

pub async fn refresh(client: &Client, provider: &CloudProvider) -> ModelRefresh {
    let recommended = PRESETS
        .iter()
        .find(|preset| {
            provider.preset_id.as_deref() == Some(preset.id)
                || provider.base_url.trim_end_matches('/') == preset.base_url
        })
        .map_or(&[][..], |preset| preset.recommended_models);
    match fetch_models(
        client,
        &provider.base_url,
        provider.protocol,
        &provider.api_key,
        Duration::from_secs(10),
    )
    .await
    {
        Ok(models) => ModelRefresh {
            models,
            recommended,
            error: None,
        },
        Err(error) => ModelRefresh {
            models: vec![],
            recommended,
            error: Some(error),
        },
    }
}

pub fn upstream_error(error: reqwest::Error) -> String {
    if let Some(status) = error.status() {
        let reason = match status.as_u16() {
            401 | 403 => "，请检查 API Key 和权限",
            404 | 405 => "，此 Base URL 可能不提供模型列表",
            _ => "",
        };
        format!("上游返回 HTTP {}{reason}", status.as_u16())
    } else if error.is_timeout() {
        "连接或读取上游超时".into()
    } else if error.is_decode() {
        "上游返回的 JSON 格式不兼容".into()
    } else {
        "无法连接上游，请检查地址和网络".into()
    }
}
