use crate::config::{CloudProvider, Config, ModelOverride, Protocol};
use crate::{cloud, gguf, models, proxy, LlamaManager};
use axum::body::{Body, Bytes};
use axum::extract::Query;
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use std::collections::HashMap;

fn string(out: &mut Vec<u8>, string: &str) {
    out.extend_from_slice(&(string.len() as u64).to_le_bytes());
    out.extend_from_slice(string.as_bytes());
}

#[test]
fn multi_directory_shards_and_bounded_gguf_header() {
    let fixture = tempfile::tempdir().unwrap();
    let primary = fixture.path().join("primary");
    let other = fixture.path().join("secondary");
    std::fs::create_dir_all(&primary).unwrap();
    std::fs::create_dir_all(&other).unwrap();

    let mut gguf = b"GGUF".to_vec();
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&3u64.to_le_bytes());
    string(&mut gguf, "general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    string(&mut gguf, "qwen4");
    string(&mut gguf, "tokenizer.ggml.tokens");
    gguf.extend_from_slice(&9u32.to_le_bytes());
    gguf.extend_from_slice(&8u32.to_le_bytes());
    gguf.extend_from_slice(&2u64.to_le_bytes());
    string(&mut gguf, "Hello");
    string(&mut gguf, "世界");
    string(&mut gguf, "qwen4.context_length");
    gguf.extend_from_slice(&4u32.to_le_bytes());
    gguf.extend_from_slice(&65536u32.to_le_bytes());

    let first = primary.join("Model-Q5_K_XL-00001-of-00002.gguf");
    let second = primary.join("Model-Q5_K_XL-00002-of-00002.gguf");
    std::fs::write(&first, &gguf).unwrap();
    std::fs::write(&second, b"fixture-shard").unwrap();
    std::fs::hard_link(&first, other.join(first.file_name().unwrap())).unwrap();
    std::fs::hard_link(&second, other.join(second.file_name().unwrap())).unwrap();
    let bad = other.join("truncated.gguf");
    std::fs::write(&bad, b"GGUF").unwrap();
    let config = Config {
        models_dir: primary.clone(),
        model_dirs: vec![
            other.to_string_lossy().into_owned(),
            primary.to_string_lossy().into_owned(),
        ],
        ..Config::default()
    };
    let scanned = models::scan_models(&config);
    assert_eq!(scanned.len(), 2);
    let model = scanned.iter().find(|model| model.shard_count == 2).unwrap();
    assert_eq!(model.relative_path, "Model-Q5_K_XL-00001-of-00002.gguf");
    assert_eq!(
        model.size_bytes,
        (gguf.len() + b"fixture-shard".len()) as u64
    );
    let value =
        serde_json::to_value(gguf::inspect(&config, &model.relative_path).unwrap()).unwrap();
    assert_eq!(value["architecture"], "qwen4");
    assert_eq!(value["quantization"], "Q5_K_XL");
    assert_eq!(value["vocab_size"], 2);
    assert_eq!(value["context_length"], 65536);
    assert_eq!(value["shards"].as_array().unwrap().len(), 2);
    assert!(gguf::inspect(&config, bad.to_str().unwrap()).is_err());
    assert!(gguf::inspect(&config, second.to_str().unwrap()).is_err());
}

#[test]
fn gguf_kv_estimate_scales_each_cache_without_scaling_weights() {
    let fixture = tempfile::tempdir().unwrap();
    let mut gguf = b"GGUF".to_vec();
    gguf.extend_from_slice(&3u32.to_le_bytes());
    gguf.extend_from_slice(&0u64.to_le_bytes());
    gguf.extend_from_slice(&5u64.to_le_bytes());
    string(&mut gguf, "general.architecture");
    gguf.extend_from_slice(&8u32.to_le_bytes());
    string(&mut gguf, "llama");
    for (key, value) in [
        ("llama.block_count", 12u32),
        ("llama.attention.head_count_kv", 2),
        ("llama.attention.key_length", 128),
        ("llama.attention.value_length", 64),
    ] {
        string(&mut gguf, key);
        gguf.extend_from_slice(&4u32.to_le_bytes());
        gguf.extend_from_slice(&value.to_le_bytes());
    }
    let id = "cache-fixture.gguf";
    std::fs::write(fixture.path().join(id), &gguf).unwrap();
    let mut config = Config {
        models_dir: fixture.path().into(),
        model_dirs: vec![fixture.path().to_string_lossy().into_owned()],
        ..Config::default()
    };
    for (k, v, expected_per_head) in [
        ("f16", "f16", 128.0 * 2.0 + 64.0 * 2.0),
        ("q8_0", "q4_0", 128.0 * 1.06 + 64.0 * 0.56),
    ] {
        config.presets.insert(
            id.into(),
            crate::config::ModelPreset {
                context_length: Some(131072),
                cache_type_k: Some(k.into()),
                cache_type_v: Some(v.into()),
                ..Default::default()
            },
        );
        let details = gguf::inspect(&config, id).unwrap();
        let expected_kv = 131072.0 * 12.0 * 2.0 * expected_per_head / 1e9;
        assert!((details.estimated_kv_gb.unwrap() - expected_kv).abs() < 1e-9);
        assert!((details.estimated_memory_gb - expected_kv - gguf.len() as f64 / 1e9).abs() < 1e-9);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn force_bypasses_only_admission_for_the_requested_start() {
    use crate::process::StartError;
    use std::io::Write;

    let fixture = tempfile::tempdir().unwrap();
    let id = "oversized.gguf";
    let mut file = std::fs::File::create(fixture.path().join(id)).unwrap();
    file.write_all(b"GGUF").unwrap();
    file.write_all(&3u32.to_le_bytes()).unwrap();
    file.write_all(&[0; 16]).unwrap();
    // A sparse metadata fixture with a huge apparent size. The test engine
    // exits immediately and never maps or reads model weights.
    file.set_len(64 * 1024 * 1024 * 1024).unwrap();
    let manager = LlamaManager::new(Config {
        llama_binary: "/usr/bin/false".into(),
        models_dir: fixture.path().into(),
        model_dirs: vec![fixture.path().to_string_lossy().into_owned()],
        logs_dir: fixture.path().join("logs"),
        ..Config::default()
    })
    .unwrap();
    assert!(matches!(
        manager.ensure_running_with_force(Some(id), false).await,
        Err(StartError::MemoryLimit { .. })
    ));
    let error = manager
        .ensure_running_with_force(Some(id), true)
        .await
        .err()
        .unwrap();
    assert!(matches!(error, StartError::Other { .. }));
    assert!(error.to_string().contains("exit status: 1"), "{error}");
    assert!(matches!(
        manager.ensure_running_with_force(Some(id), false).await,
        Err(StartError::MemoryLimit { .. })
    ));
}

#[test]
fn omitted_settings_have_compatible_defaults() {
    let config: Config = serde_yaml::from_str("models_dir: /legacy/models\ncloud_providers:\n  - id: old\n    name: Existing\n    base_url: https://example.org/v1\nmodel_overrides:\n  cloud/old/model:\n    max_tokens: 42\n").unwrap();
    assert!(config.model_dirs.is_empty());
    assert!(config.local_services.is_empty());
    assert!(config.cloud_providers[0].protocol == Protocol::Openai);
    assert!(config.model_overrides["cloud/old/model"].enabled);
    assert!(!config.lan_access);
    let config: Config = serde_yaml::from_str(
        "idle_ttl_seconds: 0\npresets:\n  first.gguf:\n    ctx_size: 16384\n    ctk: f16\n    flash_attn: false\n"
    ).unwrap();
    let model = config.preset("first.gguf");
    assert_eq!(config.model_ttl("first.gguf"), 0);
    assert_eq!(model.context(), 16384);
    assert_eq!(model.cache_k(), "f16");
    assert!(model.enable_thinking);
    assert!(!model.mlock && !model.auto_restart);
    assert_eq!(config.preset("new.gguf").context(), 32768);
}

fn check_auth(headers: &HeaderMap) {
    assert_eq!(headers.get("x-api-key").unwrap(), "fixture-key");
    assert_eq!(headers.get("anthropic-version").unwrap(), "2023-06-01");
    assert!(headers.get("authorization").is_none());
}

async fn fixture_models(
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Json<Value> {
    check_auth(&headers);
    if query
        .get("after_id")
        .is_some_and(|cursor| cursor == "claude-sonnet-5-5")
    {
        Json(json!({"data":[{"id":"claude-opus-5-5"}],"has_more":false}))
    } else {
        Json(
            json!({"data":[{"id":"claude-sonnet-5-5"}],"last_id":"claude-sonnet-5-5","has_more":true}),
        )
    }
}

async fn fixture_messages(headers: HeaderMap, Json(body): Json<Value>) -> Response {
    check_auth(&headers);
    assert_eq!(body["model"], "claude-sonnet-5-5");
    assert_eq!(body["system"][0]["text"], "fixture system");
    assert_eq!(body["messages"].as_array().unwrap().len(), 1);
    assert_eq!(body["messages"][0]["content"][0]["text"], "fixture user");
    assert_eq!(
        body["messages"][0]["content"][1],
        json!({
            "type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AA=="}
        })
    );
    assert_eq!(body["thinking"]["type"], "adaptive");
    if body["stream"] == true {
        assert_eq!(body["max_tokens"], 77);
        let events = [
            json!({"type":"message_start","message":{"id":"msg_fixture","usage":{"input_tokens":10,"output_tokens":0,"cache_read_input_tokens":6,"cache_creation_input_tokens":4}}}),
            json!({"type":"content_block_delta","index":0,"delta":{"type":"thinking_delta","thinking":"思考"}}),
            json!({"type":"content_block_delta","index":1,"delta":{"type":"text_delta","text":"回答"}}),
            json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":3}}),
            json!({"type":"message_stop"}),
        ].into_iter().map(|event| format!("data: {event}\r\n\r\n")).collect::<String>();
        let split = events.find("思").unwrap() + 1;
        let frames = vec![
            Bytes::copy_from_slice(&events.as_bytes()[..split]),
            Bytes::copy_from_slice(&events.as_bytes()[split..]),
        ];
        return (
            [(header::CONTENT_TYPE, "text/event-stream")],
            Body::from_stream(futures_util::stream::iter(
                frames.into_iter().map(Ok::<_, std::io::Error>),
            )),
        )
            .into_response();
    }
    assert_eq!(body["max_tokens"], 123);
    Json(json!({"id":"msg_fixture","content":[{"type":"thinking","thinking":"思考"},{"type":"text","text":"回答"}],
        "stop_reason":"max_tokens","usage":{"input_tokens":10,"output_tokens":3}})).into_response()
}

#[tokio::test]
async fn claude_model_refresh_alias_overrides_and_openai_responses() {
    let listener = proxy::bind(0).await.unwrap();
    let origin = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let fixture = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/models", get(fixture_models))
                .route("/v1/messages", post(fixture_messages)),
        )
        .await
        .unwrap();
    });
    let provider = CloudProvider {
        id: "fixture".into(),
        name: "Claude".into(),
        base_url: format!("{origin}/v1"),
        api_key: "fixture-key".into(),
        protocol: Protocol::Anthropic,
        models: vec!["claude-sonnet-5-5".into(), "claude-opus-5-5".into()],
        preset_id: Some("claude".into()),
        quota_endpoint: None,
        monthly_token_limit: None,
        daily_request_limit: None,
        enabled: true,
    };
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let refreshed = cloud::refresh(&client, &provider).await;
    assert!(refreshed.error.is_none());
    assert_eq!(
        refreshed.models,
        vec!["claude-opus-5-5", "claude-sonnet-5-5"]
    );
    let mut invalid = provider.clone();
    invalid.api_key.clear();
    invalid.base_url = format!("{origin}/unavailable");
    let failed = cloud::refresh(&client, &invalid).await;
    assert!(failed.error.unwrap().contains("404"));
    assert!(!failed.recommended.is_empty());

    let mut config = Config {
        model_dirs: vec![],
        cloud_providers: vec![provider],
        ..Config::default()
    };
    config.model_overrides.insert(
        "cloud/fixture/claude-sonnet-5-5".into(),
        ModelOverride {
            alias: "short-claude".into(),
            context_length: Some(65536),
            max_tokens: Some(77),
            enable_thinking: Some(true),
            vision: true,
            ..ModelOverride::default()
        },
    );
    config.model_overrides.insert(
        "cloud/fixture/claude-opus-5-5".into(),
        ModelOverride {
            enabled: false,
            ..ModelOverride::default()
        },
    );
    let listener = proxy::bind(0).await.unwrap();
    let url = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let manager = LlamaManager::new(config).unwrap();
    let gateway = tokio::spawn(proxy::serve(
        listener,
        manager,
        crate::quota::CloudMonitor::default(),
        None,
    ));
    let models: Value = client
        .get(format!("{url}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["data"].as_array().unwrap().len(), 1);
    assert_eq!(models["data"][0]["id"], "short-claude");
    assert_eq!(models["data"][0]["context_length"], 65536);
    assert_eq!(models["data"][0]["vision"], true);
    let chat = format!("{url}/v1/chat/completions");
    let mut body = json!({"model":"short-claude","messages":[{"role":"system","content":"fixture system"},{"role":"user","content":[{"type":"text","text":"fixture user"},{"type":"image_url","image_url":{"url":"data:image/png;base64,AA=="}}]}]});
    body["max_tokens"] = json!(123);
    let completion: Value = client
        .post(&chat)
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(completion["choices"][0]["message"]["content"], "回答");
    assert_eq!(
        completion["choices"][0]["message"]["reasoning_content"],
        "思考"
    );
    assert_eq!(completion["choices"][0]["finish_reason"], "length");
    assert_eq!(completion["usage"]["total_tokens"], 13);
    body.as_object_mut().unwrap().remove("max_tokens");
    body["stream"] = json!(true);
    body["stream_options"] = json!({"include_usage":true});
    let response = client
        .post(&chat)
        .json(&body)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert_eq!(
        response.headers()[header::CONTENT_TYPE],
        "text/event-stream"
    );
    let content = response.text().await.unwrap();
    assert!(content.contains("\"reasoning_content\":\"思考\""));
    assert!(content.contains("\"content\":\"回答\""));
    assert!(content.contains("\"total_tokens\":13"));
    assert!(content.ends_with("data: [DONE]\n\n"));
    body["model"] = json!("cloud/fixture/claude-opus-5-5");
    assert_eq!(
        client
            .post(&chat)
            .json(&body)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    fixture.abort();
    gateway.abort();
}

async fn quota_fixture_balance(headers: HeaderMap) -> Json<Value> {
    assert_eq!(headers["authorization"], "Bearer fixture-key");
    Json(json!({"is_available":true,"balance_infos":[
        {"currency":"CNY","total_balance":"42.50","granted_balance":"12.50","topped_up_balance":"30.00"}
    ]}))
}

async fn quota_fixture_chat(Json(body): Json<Value>) -> Response {
    let test = body["messages"][0]["content"].as_str().unwrap_or_default();
    assert_eq!(body["model"], "fixture-model");
    let headers = [
        ("x-ratelimit-limit-requests", "60"),
        ("x-ratelimit-remaining-requests", "59"),
        ("x-ratelimit-limit-tokens", "6000"),
        ("x-ratelimit-remaining-tokens", "5900"),
        ("x-ratelimit-reset-tokens", "1m2.5s"),
    ];
    match test {
        "with usage" => {
            assert_eq!(body["stream_options"]["include_usage"], true);
            let first = Bytes::from_static(
                b"data: {\"choices\":[{\"delta\":{\"content\":\"hi\"}}]}\r\n\r\ndata: {\"usage\":",
            );
            let second = Bytes::from_static(b"{\"prompt_tokens\":27,\"completion_tokens\":13,\"total_tokens\":40}}\r\n\r\ndata: [DONE]\r\n\r\n");
            let stream = futures_util::stream::iter([Ok::<_, std::io::Error>(first), Ok(second)]);
            (
                headers,
                [(header::CONTENT_TYPE, "text/event-stream")],
                Body::from_stream(stream),
            )
                .into_response()
        }
        "without usage" => {
            assert_eq!(body["stream_options"]["include_usage"], false);
            (
                headers,
                [(header::CONTENT_TYPE, "text/event-stream")],
                "data: [DONE]\n\n",
            )
                .into_response()
        }
        "nonstream" => {
            assert!(body.get("stream_options").is_none());
            (headers, Json(json!({"choices":[],"usage":{"prompt_tokens":7,"completion_tokens":3,"total_tokens":10}}))).into_response()
        }
        _ => (
            axum::http::StatusCode::TOO_MANY_REQUESTS,
            headers,
            Json(json!({"error":{"message":"fixture limit"}})),
        )
            .into_response(),
    }
}

#[tokio::test]
async fn cloud_quota_comes_from_upstream_and_only_local_and_lan_write_usage() {
    use crate::quota::CloudMonitor;
    use crate::usage_db::UsageDb;

    let listener = proxy::bind(0).await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let origin = format!("http://127.0.0.1:{port}");
    let upstream = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/chat/completions", post(quota_fixture_chat))
                .route("/user/balance", get(quota_fixture_balance))
                .route(
                    "/denied",
                    get(|| async { axum::http::StatusCode::UNAUTHORIZED }),
                )
                .route(
                    "/relay",
                    get(|| async {
                        Json(json!({"data":{"currency":"USD","total_available":"6.25"}}))
                    }),
                ),
        )
        .await
        .unwrap();
    });
    let mut provider = CloudProvider {
        id: "quota-fixture".into(),
        name: "Quota fixture".into(),
        base_url: format!("{origin}/v1"),
        api_key: "fixture-key".into(),
        models: vec!["fixture-model".into()],
        enabled: true,
        protocol: Protocol::Openai,
        preset_id: None,
        quota_endpoint: Some(format!("{origin}/user/balance")),
        monthly_token_limit: Some(50),
        daily_request_limit: Some(2),
    };
    let storage = tempfile::tempdir().unwrap();
    let db_path = storage.path().join("usage.db");
    let db = UsageDb::open(&db_path).unwrap();
    let monitor = CloudMonitor::default();
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let refreshed =
        serde_json::to_value(monitor.refresh(&client, &[provider.clone()]).await).unwrap();
    assert_eq!(refreshed[0]["status"], "ok");
    assert_eq!(refreshed[0]["balance_display"], "¥42.50");
    assert_eq!(refreshed[0]["balance_infos"][0]["granted_balance"], "12.50");
    assert_eq!(
        refreshed[0]["balance_infos"][0]["topped_up_balance"],
        "30.00"
    );
    assert_eq!(refreshed[0]["is_available"], true);
    let mut alternate = provider.clone();
    alternate.quota_endpoint = Some(format!("{origin}/relay"));
    let relay = serde_json::to_value(monitor.refresh(&client, &[alternate.clone()]).await).unwrap();
    assert_eq!(relay[0]["balance_display"], "$6.25");
    alternate.quota_endpoint = Some(format!("{origin}/denied"));
    let denied =
        serde_json::to_value(monitor.refresh(&client, &[alternate.clone()]).await).unwrap();
    assert_eq!(denied[0]["status"], "unsupported");
    alternate.quota_endpoint = None;
    let unsupported = serde_json::to_value(monitor.refresh(&client, &[alternate]).await).unwrap();
    assert_eq!(unsupported[0]["status"], "unsupported");
    provider.quota_endpoint = Some(format!("{origin}/user/balance"));

    let config = Config {
        model_dirs: vec![],
        cloud_providers: vec![provider.clone()],
        remote_nodes: vec![crate::config::RemoteNode {
            id: "test-lan".into(),
            name: "Example LAN".into(),
            base_url: format!("{origin}/v1"),
            api_key: String::new(),
            admin_token: String::new(),
            no_auto_v1: false,
            enabled: true,
        }],
        local_services: vec![crate::config::LocalService {
            port,
            name: "Example local service".into(),
            models: vec!["fixture-model".into()],
        }],
        ..Config::default()
    };
    let gateway_listener = proxy::bind(0).await.unwrap();
    let gateway_url = format!(
        "http://127.0.0.1:{}/v1/chat/completions",
        gateway_listener.local_addr().unwrap().port()
    );
    let gateway = tokio::spawn(proxy::serve(
        gateway_listener,
        LlamaManager::new(config).unwrap(),
        monitor.clone(),
        Some(db),
    ));
    let mut request = json!({
        "model":"cloud/quota-fixture/fixture-model","messages":[{"role":"user","content":"nonstream"}]
    });
    client
        .post(&gateway_url)
        .json(&request)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let snapshot = serde_json::to_value(monitor.snapshots(&[provider])).unwrap();
    assert_eq!(snapshot[0]["rpm_remaining"], 59);
    assert_eq!(snapshot[0]["tpm_remaining"], 5900);
    assert!(snapshot[0]["tpm_reset_at"].is_string());

    request["model"] = json!("lan/test-lan/fixture-model");
    request["messages"][0]["content"] = json!("with usage");
    request["stream"] = json!(true);
    let body = client
        .post(&gateway_url)
        .json(&request)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(body.contains("[DONE]"));

    request["model"] = json!(format!("service/{port}/fixture-model"));
    request["messages"][0]["content"] = json!("nonstream");
    request["stream"] = json!(false);
    client
        .post(&gateway_url)
        .json(&request)
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    let reopened = rusqlite::Connection::open(&db_path).unwrap();
    let entries: Vec<_> = reopened.prepare("SELECT source, provider_id, prompt_tokens, completion_tokens, total_tokens FROM usage_requests ORDER BY source").unwrap()
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, i64>(2)?, row.get::<_, i64>(3)?, row.get::<_, i64>(4)?)))
        .unwrap().collect::<Result<_, _>>().unwrap();
    assert_eq!(
        entries,
        vec![
            ("lan".into(), "test-lan".into(), 27, 13, 40),
            ("local".into(), format!("service/{port}"), 7, 3, 10),
        ]
    );
    gateway.abort();
    upstream.abort();
}
