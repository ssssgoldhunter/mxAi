use crate::sse::{Event, SseDecoder};
use axum::body::{Body, Bytes};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) const AGENT_CONTENT: &str = "_mixai_claude_content";

fn text(value: &str) -> Value {
    json!({"type": "text", "text": value})
}

fn content(value: &Value) -> Result<Vec<Value>, String> {
    if let Some(value) = value.as_str() {
        return Ok(vec![text(value)]);
    }
    if value.is_null() {
        return Ok(vec![]);
    }
    value
        .as_array()
        .ok_or("消息 content 必须为字符串或内容数组")?
        .iter()
        .map(|part| match part["type"].as_str() {
            Some("text") => part["text"].as_str().map(text).ok_or("缺少文本内容".into()),
            Some("image_url") => {
                let url = part["image_url"]["url"].as_str().ok_or("缺少图片 URL")?;
                let source = if let Some((content_type, data)) = url
                    .strip_prefix("data:")
                    .and_then(|rest| rest.split_once(";base64,"))
                    .filter(|(media_type, data)| {
                        media_type.starts_with("image/") && !data.is_empty()
                    }) {
                    json!({"type":"base64", "media_type":content_type, "data":data})
                } else if url.starts_with("https://") || url.starts_with("http://") {
                    json!({"type":"url", "url":url})
                } else {
                    return Err("图片必须使用 HTTP(S) URL 或 Base64".into());
                };
                Ok(json!({"type":"image","source":source}))
            }
            _ => Err("Claude 转换仅支持文本和图片内容".into()),
        })
        .collect()
}

pub fn request(openai: &Value, model: &str, thinking: Option<bool>, agent: bool) -> Result<Value, String> {
    let messages = openai["messages"]
        .as_array()
        .ok_or("请提供 messages 数组")?;
    if openai["n"].as_u64().is_some_and(|n| n != 1) {
        return Err("Claude Messages 每次请求仅支持一个回复".into());
    }
    let mut system = Vec::new();
    let mut conversation: Vec<Value> = Vec::new();
    for message in messages {
        let mut body = content(&message["content"])?;
        let role = match message["role"].as_str() {
            Some("system" | "developer") => {
                if body.iter().any(|block| block["type"] != "text") {
                    return Err("Claude 的系统消息仅支持文本".into());
                }
                system.extend(body);
                continue;
            }
            Some("user") => "user",
            Some("assistant") => {
                if let Some(blocks) = message[AGENT_CONTENT].as_array().filter(|_| agent) {
                    body = blocks.clone();
                } else if let Some(calls) = message["tool_calls"].as_array() {
                    for call in calls {
                        let id = call["id"].as_str().ok_or("工具调用缺少 ID")?;
                        let name = call["function"]["name"]
                            .as_str()
                            .ok_or("工具调用缺少名称")?;
                        let args: Value = serde_json::from_str(
                            call["function"]["arguments"].as_str().unwrap_or("{}"),
                        )
                        .map_err(|_| "工具调用参数必须为 JSON")?;
                        body.push(json!({"type":"tool_use","id":id,"name":name,"input":args}));
                    }
                }
                "assistant"
            }
            Some("tool") => {
                let id = message["tool_call_id"]
                    .as_str()
                    .ok_or("工具结果缺少 tool_call_id")?;
                body = vec![json!({"type":"tool_result","tool_use_id":id,"content":body})];
                "user"
            }
            _ => return Err("Claude 收到不支持的消息角色".into()),
        };
        if body.is_empty() {
            continue;
        }
        if let Some(last) = conversation.last_mut().filter(|last| last["role"] == role) {
            if let Some(blocks) = last["content"].as_array_mut() {
                blocks.extend(body);
            }
        } else {
            conversation.push(json!({"role":role, "content":body}));
        }
    }
    if conversation.is_empty() {
        return Err("请至少提供一条对话消息".into());
    }
    let max = openai["max_completion_tokens"]
        .as_u64()
        .or_else(|| openai["max_tokens"].as_u64())
        .unwrap_or(4096);
    if max == 0 {
        return Err("max_tokens 必须大于 0".into());
    }
    let mut output = json!({"model":model,"messages":conversation,"max_tokens":max,"stream":openai["stream"].as_bool().unwrap_or(false)});
    if !system.is_empty() {
        output["system"] = json!(system);
    }

    if let Some(value) = openai.get("thinking").filter(|value| !value.is_null()) {
        output["thinking"] = value.clone();
    } else if let Some(on) = thinking {
        output["thinking"] = if !on {
            json!({"type":"disabled"})
        } else if ["-5", "-4-6", "-4-7", "-4-8"]
            .iter()
            .any(|version| model.contains(version))
            && !model.contains("-4-5")
        {
            json!({"type":"adaptive"})
        } else if max > 1024 {
            json!({"type":"enabled", "budget_tokens": (max / 2).clamp(1024, 8192)})
        } else {
            return Err("此 Claude 模型开启思考时，最大输出必须高于 1024".into());
        };
    }
    if output["thinking"].is_null() || output["thinking"]["type"] == "disabled" {
        for key in ["temperature", "top_p"] {
            if let Some(value) = openai.get(key).filter(|value| !value.is_null()) {
                output[key] = value.clone();
            }
        }
    }
    match &openai["stop"] {
        Value::String(stop) => output["stop_sequences"] = json!([stop]),
        Value::Array(stop) => output["stop_sequences"] = json!(stop),
        _ => {}
    }
    if let Some(tools) = openai["tools"].as_array() {
        let mut mapped = Vec::new();
        for tool in tools {
            let function = &tool["function"];
            let name = function["name"]
                .as_str()
                .ok_or("Claude 仅支持 function 工具")?;
            let mut item = json!({"name":name,"input_schema":function.get("parameters").cloned().unwrap_or(json!({"type":"object","properties":{}}))});
            if let Some(description) = function.get("description") {
                item["description"] = description.clone();
            }
            mapped.push(item);
        }
        if !mapped.is_empty() {
            output["tools"] = json!(mapped);
        }
        let choice = &openai["tool_choice"];
        match choice.as_str() {
            Some("none" | "auto") => output["tool_choice"] = json!({"type":choice}),
            Some("required") => output["tool_choice"] = json!({"type":"any"}),
            _ => {
                if let Some(name) = choice["function"]["name"].as_str() {
                    output["tool_choice"] = json!({"type":"tool","name":name});
                }
            }
        }
    }
    Ok(output)
}

fn timestamp() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn finish_reason(reason: &Value) -> Option<&'static str> {
    match reason.as_str()? {
        "max_tokens" | "model_context_window_exceeded" => Some("length"),
        "tool_use" => Some("tool_calls"),
        "refusal" => Some("content_filter"),
        _ => Some("stop"),
    }
}

fn usage(input: u64, output: u64) -> Value {
    json!({"prompt_tokens":input,"completion_tokens":output,"total_tokens":input.saturating_add(output)})
}

fn completion(upstream: &Value, model: &str) -> Result<Value, String> {
    let blocks = upstream["content"]
        .as_array()
        .ok_or("Claude 返回了无效的消息内容")?;
    let (mut content, mut reasoning) = (String::new(), String::new());
    let mut calls = Vec::new();
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => content.push_str(block["text"].as_str().unwrap_or_default()),
            Some("thinking") => reasoning.push_str(block["thinking"].as_str().unwrap_or_default()),
            Some("tool_use") => calls.push(json!({"id":block["id"],"type":"function","function":{"name":block["name"],"arguments":block["input"].to_string()}})),
            _ => {},
        }
    }
    let mut message = json!({"role":"assistant","content":content});
    if !reasoning.is_empty() {
        message["reasoning_content"] = json!(reasoning);
    }
    if !calls.is_empty() {
        message["tool_calls"] = json!(calls);
    }
    Ok(json!({
        "id": upstream["id"], "object":"chat.completion","created":timestamp(),"model":model,
        "choices":[{"index":0,"message":message,"finish_reason":finish_reason(&upstream["stop_reason"])}],
        "usage":usage(upstream["usage"]["input_tokens"].as_u64().unwrap_or(0), upstream["usage"]["output_tokens"].as_u64().unwrap_or(0))
    }))
}

struct StreamState {
    id: String,
    model: String,
    created: u64,
    tools: HashMap<u64, usize>,
    input: u64,
    output: u64,
    finished: bool,
    include_usage: bool,
    agent_blocks: Option<BTreeMap<u64, (Value, String)>>,
}

impl StreamState {
    fn chunk(&self, delta: Value, finish: Option<&str>) -> Value {
        json!({"id":self.id,"object":"chat.completion.chunk","created":self.created,"model":self.model,
            "choices":[{"index":0,"delta":delta,"finish_reason":finish}]})
    }

    fn event(&mut self, value: Value) -> Vec<Value> {
        let kind = value["type"].as_str().unwrap_or_default();
        let index = value["index"].as_u64().unwrap_or(0);
        let delta = &value["delta"];
        let block = &value["content_block"];
        // Claude requires its signed thinking blocks, in order, in the next tool round.
        if let Some(blocks) = &mut self.agent_blocks {
            match kind {
                "content_block_start" => { blocks.insert(index, (block.clone(), String::new())); }
                "content_block_delta" => if let Some((block, input)) = blocks.get_mut(&index) {
                    if delta["type"] == "input_json_delta" {
                        input.push_str(delta["partial_json"].as_str().unwrap_or_default());
                    } else {
                        let key = match delta["type"].as_str() {
                            Some("text_delta") => "text",
                            Some("thinking_delta") => "thinking",
                            Some("signature_delta") => "signature",
                            _ => "",
                        };
                        if let Some(addition) = delta.get(key).and_then(Value::as_str) {
                            let mut text = block[key].as_str().unwrap_or_default().to_owned();
                            text.push_str(addition);
                            block[key] = json!(text);
                        }
                    }
                },
                _ => {}
            }
        }
        match kind {
            "message_start" => {
                let message = &value["message"];
                self.id = message["id"].as_str().unwrap_or("chatcmpl-claude").into();
                self.input = message["usage"]["input_tokens"].as_u64().unwrap_or(0);
                self.output = message["usage"]["output_tokens"].as_u64().unwrap_or(0);
                vec![self.chunk(json!({"role":"assistant","content":""}), None)]
            }
            "content_block_start" if block["type"] == "tool_use" => {
                let tool = self.tools.len();
                self.tools.insert(index, tool);
                vec![self.chunk(json!({"tool_calls":[{"index":tool,"id":block["id"],"type":"function","function":{"name":block["name"],"arguments":""}}]}), None)]
            }
            "content_block_start" if block["type"] == "text" && block["text"].as_str().is_some_and(|text| !text.is_empty()) =>
                vec![self.chunk(json!({"content":block["text"]}), None)],
            "content_block_start" if block["type"] == "thinking" && block["thinking"].as_str().is_some_and(|text| !text.is_empty()) =>
                vec![self.chunk(json!({"reasoning_content":block["thinking"]}), None)],
            "content_block_delta" => match delta["type"].as_str() {
                Some("text_delta") => vec![self.chunk(json!({"content":delta["text"]}), None)],
                Some("thinking_delta") => vec![self.chunk(json!({"reasoning_content":delta["thinking"]}), None)],
                Some("input_json_delta") => self.tools.get(&index).map(|tool|
                    self.chunk(json!({"tool_calls":[{"index":tool,"function":{"arguments":delta["partial_json"]}}]}), None)
                ).into_iter().collect(),
                _ => vec![],
            },
            "message_delta" => {
                self.input = value["usage"]["input_tokens"].as_u64().unwrap_or(self.input);
                self.output = value["usage"]["output_tokens"].as_u64().unwrap_or(self.output);
                if !self.finished {
                    if let Some(reason) = finish_reason(&delta["stop_reason"]) {
                        self.finished = true;
                        return vec![self.chunk(json!({}), Some(reason))];
                    }
                }
                vec![]
            }
            "message_stop" => {
                let mut frames = Vec::new();
                if let Some(blocks) = self.agent_blocks.take().filter(|_| !self.tools.is_empty()) {
                    let blocks = blocks.into_values().map(|(mut block, input)| {
                        if !input.is_empty() {
                            if let Ok(value) = serde_json::from_str::<Value>(&input) {
                                block["input"] = value;
                            }
                        }
                        block
                    }).collect::<Vec<_>>();
                    frames.push(self.chunk(json!({(AGENT_CONTENT):blocks}), None));
                }
                if !self.finished { frames.push(self.chunk(json!({}), Some("stop"))); }
                if self.include_usage {
                    frames.push(json!({"id":self.id,"object":"chat.completion.chunk","created":self.created,"model":self.model,
                        "choices":[],"usage":usage(self.input,self.output)}));
                }
                frames
            }
            "error" => vec![json!({"error":value["error"]})],
            _ => vec![],
        }
    }
}

fn sse(value: Value) -> Bytes {
    Bytes::from(format!("data: {value}\n\n"))
}

pub async fn response(
    upstream: reqwest::Response,
    model: String,
    stream: bool,
    include_usage: bool,
    agent: bool,
) -> Response {
    let status = upstream.status();
    if !status.is_success() {
        let body = upstream.json::<Value>().await.ok();
        let message = body
            .as_ref()
            .and_then(|body| body["error"]["message"].as_str())
            .unwrap_or("Claude 请求失败");
        return (
            status,
            Json(json!({"error":{"message":message,"type":"upstream_error"}})),
        )
            .into_response();
    }
    if !stream {
        let result = upstream
            .json::<Value>()
            .await
            .map_err(|_| "Claude 回复不是有效 JSON".to_owned())
            .and_then(|value| completion(&value, &model));
        return match result {
            Ok(value) => Json(value).into_response(),
            Err(message) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({"error":{"message":message,"type":"upstream_error"}})),
            )
                .into_response(),
        };
    }

    let mut bytes = upstream.bytes_stream();
    let body = async_stream::stream! {
        let mut state = StreamState { id: "chatcmpl-claude".into(), model, created: timestamp(),
            tools: HashMap::new(), input: 0, output: 0, finished: false, include_usage,
            agent_blocks: agent.then(BTreeMap::new) };
        let mut decoder = SseDecoder::default();
        while let Some(chunk) = bytes.next().await {
            let result = chunk.map_err(|_| "Claude 响应流中断").and_then(|chunk| decoder.push(&chunk));
            let events = match result {
                Ok(events) => events,
                Err(message) => {
                    yield Ok::<_, std::io::Error>(sse(json!({"error":{"message":message,"type":"upstream_error"}})));
                    return;
                }
            };
            for event in events {
                let Event::Data(event) = event else { continue; };
                let stop = event["type"] == "message_stop";
                let error = event["type"] == "error";
                for frame in state.event(event) { yield Ok(sse(frame)); }
                if stop {
                    yield Ok(Bytes::from_static(b"data: [DONE]\n\n"));
                    return;
                }
                if error { return; }
            }
        }
        yield Ok(sse(json!({"error":{"message":"Claude 响应流提前关闭","type":"upstream_error"}})));
    };
    (
        [
            (header::CONTENT_TYPE, "text/event-stream"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from_stream(body),
    )
        .into_response()
}
