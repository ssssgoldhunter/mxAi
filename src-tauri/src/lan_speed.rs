use crate::cloud::{authorize, upstream_error};
use crate::config::{Protocol, RemoteNode};
use crate::lan::{self, LanKind, LanProbes};
use crate::sse::{Event, SseDecoder};
use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde::Serialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Serialize)]
pub struct ChatSpeed {
    ttft_ms: Option<u64>,
    tokens_per_second: Option<f64>,
    chunks_per_second: Option<f64>,
}

#[derive(Default)]
struct Generation {
    first_text: Option<Instant>,
    first_chunk: Option<Instant>,
    last_chunk: Option<Instant>,
    chunks: u64,
    tokens: Option<u64>,
    server_rate: Option<f64>,
}

impl Generation {
    fn observe(&mut self, packet: &Value) -> Result<(), String> {
        if !packet["error"].is_null() {
            return Err("上游模型返回推理错误".into());
        }
        self.tokens = packet["usage"]["completion_tokens"]
            .as_u64()
            .or(self.tokens);
        self.server_rate = packet["timings"]["predicted_per_second"]
            .as_f64()
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .or(self.server_rate);
        let delta = &packet["choices"][0]["delta"];
        let text = delta["content"]
            .as_str()
            .is_some_and(|text| !text.is_empty());
        let reasoning = ["reasoning_content", "reasoning", "thinking"]
            .iter()
            .any(|field| delta[*field].as_str().is_some_and(|text| !text.is_empty()));
        if text || reasoning {
            let now = Instant::now();
            self.first_chunk.get_or_insert(now);
            self.last_chunk = Some(now);
            self.chunks += 1;
            if text {
                self.first_text.get_or_insert(now);
            }
        }
        Ok(())
    }

    fn speed(self, started: Instant) -> ChatSpeed {
        let seconds = self
            .first_chunk
            .zip(self.last_chunk)
            .map(|(first, last)| last.duration_since(first).as_secs_f64())
            .filter(|seconds| *seconds > 0.0 && self.chunks > 1);
        let tokens_per_second = self.server_rate.or_else(|| {
            seconds
                .zip(self.tokens.filter(|tokens| *tokens > 1))
                .map(|(seconds, tokens)| (tokens - 1) as f64 / seconds)
        });
        ChatSpeed {
            ttft_ms: self
                .first_text
                .map(|first| first.duration_since(started).as_millis() as u64),
            tokens_per_second,
            chunks_per_second: if tokens_per_second.is_none() {
                seconds.map(|seconds| (self.chunks - 1) as f64 / seconds)
            } else {
                None
            },
        }
    }
}

pub async fn measure(
    client: &Client,
    probes: &LanProbes,
    node: &RemoteNode,
    model: &str,
) -> Result<ChatSpeed, String> {
    if model.is_empty() {
        return Err("请输入测试模型 ID".into());
    }
    let probe = probes.probe(client, node, false).await?;
    let base = probes.chat_base(client, node).await?;
    let url = lan::endpoint(&base, "chat/completions");
    let mut payload = json!({
        "model": model,
        "messages": [{"role": "user", "content": "你好"}],
        "stream": true,
        "stream_options": {"include_usage": true},
        "max_tokens": 48,
        "temperature": 0
    });
    if probe.node_kind == LanKind::LlamaServer {
        payload["chat_template_kwargs"] = json!({"enable_thinking": false});
    }
    let send = |payload: &Value| {
        authorize(
            client.post(url.clone()),
            Protocol::Openai,
            node.api_key.trim(),
        )
        .timeout(Duration::from_secs(120))
        .json(payload)
        .send()
    };
    let mut started = Instant::now();
    let mut response = send(&payload).await.map_err(upstream_error)?;
    if matches!(
        response.status(),
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
    ) {
        payload
            .as_object_mut()
            .expect("测速请求是 JSON 对象")
            .remove("stream_options");
        started = Instant::now();
        response = send(&payload).await.map_err(upstream_error)?;
    }
    let response = response.error_for_status().map_err(upstream_error)?;
    let mut generation = Generation::default();
    let json_response = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|header| header.to_str().ok())
        .is_some_and(|header| header.starts_with("application/json"));
    if json_response {
        let packet: Value = response.json().await.map_err(upstream_error)?;
        generation.observe(&packet)?;
        if !packet["choices"][0]["message"]["content"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
        {
            return Err("上游没有返回测试对话内容".into());
        }
    } else {
        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::default();
        'response: while let Some(chunk) = stream.next().await {
            for event in decoder.push(&chunk.map_err(upstream_error)?)? {
                match event {
                    Event::Data(packet) => generation.observe(&packet)?,
                    Event::Done => break 'response,
                }
            }
        }
        if generation.chunks == 0 {
            return Err("上游没有返回测试对话内容".into());
        }
    }
    probes.record_chat_success(node, base, model).await;
    Ok(generation.speed(started))
}
