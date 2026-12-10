use crate::cloud;
use crate::config::{LocalService, Protocol};
use crate::process::RunningPorts;
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use std::time::Duration;

const PORTS: [(u16, &str); 5] = [
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (8000, "OpenAI 兼容服务"),
    (8080, "OpenAI 兼容服务"),
    (11435, "OpenAI 兼容服务"),
];
const TIMEOUT: Duration = Duration::from_millis(800);

#[derive(Serialize)]
pub struct DetectedService {
    #[serde(flatten)]
    pub service: LocalService,
    pub online: bool,
}

#[derive(Deserialize)]
struct OllamaTags {
    models: Vec<OllamaTag>,
}

#[derive(Deserialize)]
struct OllamaTag {
    name: String,
}

pub async fn discover(client: &reqwest::Client, ports: RunningPorts) -> Vec<DetectedService> {
    join_all(
        PORTS
            .into_iter()
            .filter(|(port, _)| *port != ports.proxy_port && *port != ports.llama_port)
            .map(|(port, name)| probe(client, port, name)),
    )
    .await
}

pub async fn register(
    client: &reqwest::Client,
    ports: RunningPorts,
    port: u16,
) -> Result<LocalService, String> {
    let (_, name) = PORTS
        .into_iter()
        .find(|(known, _)| *known == port && port != ports.proxy_port && port != ports.llama_port)
        .ok_or("该端口不在支持的本机服务探测列表中")?;
    let result = probe(client, port, name).await;
    if result.online {
        Ok(result.service)
    } else {
        Err("本机服务暂时不可用，请启动服务后重试".into())
    }
}

async fn probe(client: &reqwest::Client, port: u16, name: &str) -> DetectedService {
    let base = format!("http://127.0.0.1:{port}");
    let models = if port == 11434 {
        async {
            let tags: OllamaTags = client
                .get(format!("{base}/api/tags"))
                .timeout(TIMEOUT)
                .send()
                .await?
                .error_for_status()?
                .json()
                .await?;
            Ok::<_, reqwest::Error>(
                tags.models
                    .into_iter()
                    .map(|tag| tag.name)
                    .collect::<Vec<_>>(),
            )
        }
        .await
        .map_err(cloud::upstream_error)
    } else {
        cloud::fetch_models(client, &base, Protocol::Openai, "", TIMEOUT).await
    };
    let online = models.is_ok();
    let mut models = models.unwrap_or_default();
    models.retain(|model| !model.trim().is_empty());
    models.sort_unstable();
    models.dedup();
    DetectedService {
        service: LocalService {
            port,
            name: name.into(),
            models,
        },
        online,
    }
}
