use crate::config::{Config, LocalService, McpServerConfig};
use crate::process::LlamaManager;
use crate::quota::CloudMonitor;
use axum::http::{header::CONTENT_TYPE, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use std::fs;
use std::time::Duration;
use tokio::net::TcpListener;

async fn provider(Json(request): Json<Value>) -> Response {
    let tools = request["tools"].as_array().unwrap();
    if tools[0]["function"]["name"] == "external_test" {
        assert_eq!(
            tools,
            &vec![json!({"type":"function","function":{"name":"external_test",
            "parameters":{"type":"object","additionalProperties":false}}})]
        );
        assert_eq!(request["tool_choice"], "required");
        assert_eq!(request["messages"].as_array().unwrap().len(), 1);
        return Json(json!({"choices":[{"message":{"tool_calls":[{"id":"external","type":"function",
            "function":{"name":"external_test","arguments":"{}"}}]},"finish_reason":"tool_calls"}]})).into_response();
    }
    let messages = request["messages"].as_array().unwrap();
    assert!(messages[0]["content"]
        .as_str()
        .unwrap()
        .contains("always-on-style-token"));
    assert!(tools
        .iter()
        .any(|item| item["function"]["name"] == "web_search"));
    assert!(tools
        .iter()
        .any(|item| item["function"]["name"] == "mcp_test_echo"));
    let called = messages
        .iter()
        .filter(|message| message["role"] == "tool")
        .count();
    let (name, arguments, id) = match called {
        0 => ("read_skill", r#"{"name":"style"}"#, "call-skill"),
        1 => {
            assert!(messages.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("always-on-style-token"));
            ("mcp_test_echo", r#"{"text":"test payload"}"#, "call-mcp")
        }
        _ => {
            assert!(messages.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .contains("echo:test payload"));
            let output = "data: {\"choices\":[{\"delta\":{\"content\":\"已按技能运行 MCP\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";
            return ([(CONTENT_TYPE, "text/event-stream")], output).into_response();
        }
    };
    let parts = [
        json!({"choices":[{"delta":{"reasoning_content":"planning","tool_calls":[{"index":0,"id":id,
            "function":{"name":name,"arguments":&arguments[..3]}}]}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":&arguments[3..]}}]},
            "finish_reason":"tool_calls"}]}),
    ];
    let output = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        parts[0], parts[1]
    );
    ([(CONTENT_TYPE, "text/event-stream")], output).into_response()
}

async fn mcp_http(headers: HeaderMap, Json(request): Json<Value>) -> Response {
    let id = &request["id"];
    let result = match request["method"].as_str().unwrap() {
        "initialize" => {
            assert!(headers.get("mcp-session-id").is_none());
            return ([("mcp-session-id", "test-session")],
                Json(json!({"jsonrpc":"2.0","id":id,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}}}}))).into_response();
        }
        method => {
            assert_eq!(headers["mcp-session-id"], "test-session");
            assert_eq!(headers["mcp-protocol-version"], "2025-06-18");
            match method {
                "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
                "tools/list" => json!({"tools":[{"name":"echo","description":"Echo input",
                    "inputSchema":{"type":"object","properties":{"text":{"type":"string"}}}}]}),
                "tools/call" => {
                    assert_eq!(request["params"]["name"], "echo");
                    json!({"content":[{"type":"text","text":format!("echo:{}", request["params"]["arguments"]["text"].as_str().unwrap())}]})
                }
                _ => panic!("unexpected MCP method {method}"),
            }
        }
    };
    let reply = json!({"jsonrpc":"2.0","id":id,"result":result});
    (
        [(CONTENT_TYPE, "text/event-stream")],
        format!("event: message\ndata: {reply}\n\n"),
    )
        .into_response()
}

#[tokio::test]
async fn agent_reads_skill_calls_mcp_and_does_not_own_external_tools() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let stub_port = listener.local_addr().unwrap().port();
    let stub = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new()
                .route("/v1/chat/completions", post(provider))
                .route("/mcp", post(mcp_http)),
        )
        .await
        .unwrap();
    });
    let fixture = tempfile::tempdir().unwrap();
    let folder = fixture.path().join("style");
    fs::create_dir(&folder).unwrap();
    fs::write(
        folder.join("SKILL.md"),
        "---\nname: style\nalways_on: true\n---\nalways-on-style-token",
    )
    .unwrap();
    let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = proxy.local_addr().unwrap().port();
    let manager = LlamaManager::new(Config {
        proxy_port: port,
        skills_dir: Some(fixture.path().to_string_lossy().into_owned()),
        model_dirs: vec![],
        local_services: vec![LocalService {
            port: stub_port,
            name: "test".into(),
            models: vec!["model".into()],
        }],
        mcp_servers: vec![McpServerConfig {
            id: "test".into(),
            name: "test".into(),
            enabled: true,
            transport: "http".into(),
            url: Some(format!("http://127.0.0.1:{stub_port}/mcp")),
            ..Default::default()
        }],
        ..Config::default()
    })
    .unwrap();
    let mut steps = manager.agent_steps.subscribe();
    let gateway = tokio::spawn(crate::proxy::serve(
        proxy,
        manager.clone(),
        CloudMonitor::default(),
        None,
    ));
    let endpoint = format!("http://127.0.0.1:{port}/v1/chat/completions");
    let model = format!("service/{stub_port}/model");
    let client = manager.client.clone();
    let caller = || {
        client
            .post(&endpoint)
            .timeout(Duration::from_secs(4))
            .header("x-mixai-agent", "true")
    };
    let external: Value = caller().json(&json!({"model": model, "messages":[{"role":"user","content":"hello"}],
        "tools":[{"type":"function","function":{"name":"external_test","parameters":{"type":"object","additionalProperties":false}}}],
        "tool_choice":"required"})).send().await.unwrap().json().await.unwrap();
    assert_eq!(
        external["choices"][0]["message"]["tool_calls"][0]["id"],
        "external"
    );
    let payload = json!({"model":model,"stream":true,"messages":[{"role":"user","content":"read then echo"}],
        "mixai_agent":{"run_id":"smoke"}});
    let blocked = caller()
        .header("origin", "https://example.org")
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);
    let response = caller().json(&payload).send().await.unwrap();
    assert!(response.status().is_success());
    let stream = response.text().await.unwrap();
    assert!(
        stream.contains("reasoning_content")
            && stream.contains("已按技能运行 MCP")
            && stream.ends_with("data: [DONE]\n\n"),
        "{stream}"
    );
    for (index, tool) in ["read_skill", "mcp_test_echo"].into_iter().enumerate() {
        let calling = steps.try_recv().unwrap();
        let result = steps.try_recv().unwrap();
        assert_eq!(calling.tool, tool);
        assert_eq!(calling.run_id, "smoke");
        assert_eq!(calling.step, index as u32 + 1);
        assert_eq!(calling.status, "calling_tool");
        assert_eq!(result.status, "tool_result");
        assert!(result.elapsed_ms.is_some());
    }
    gateway.abort();
    stub.abort();
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn stdio_mcp_import_handshake_and_cancellation() {
    let fixture = tempfile::tempdir().unwrap();
    let script = fixture.path().join("serve.py");
    fs::write(
        &script,
        r#"
import json, sys, time
for line in sys.stdin:
    req = json.loads(line)
    method = req['method']
    if method == 'initialize':
        result = {'protocolVersion':'2025-03-26','capabilities':{'tools':{}}}
    elif method == 'notifications/initialized':
        continue
    elif method == 'tools/list':
        result = {'tools':[{'name':'echo','inputSchema':{'type':'object','description':'schema fixture '*8192}}]}
    elif method == 'tools/call':
        if req['params']['arguments'].get('wait'):
            time.sleep(20)
        result = {'content':[{'type':'text','text': req['params']['arguments']['text']}]}
    else:
        raise ValueError(method)
    print(json.dumps({'jsonrpc':'2.0','id':req['id'],'result':result}), flush=True)
"#,
    )
    .unwrap();
    let mut configs = crate::mcp::import_json(
        &json!({"mcpServers":{"local":{
            "command":"/usr/bin/python3","args":[script],"env":{"MIXAI_TEST":"1"}
        }}})
        .to_string(),
    )
    .unwrap();
    let mut config = configs.pop().unwrap();
    assert_eq!(config.transport, "stdio");
    assert!(!config.enabled);
    config.enabled = true;
    let mcp = crate::mcp::McpManager::default();
    let client = reqwest::Client::new();
    let tools = mcp.tools(&client, &config, false).await.unwrap();
    assert_eq!(tools[0].name, "echo");
    assert!(std::sync::Arc::ptr_eq(
        &tools,
        &mcp.cached_tools(&config).unwrap()
    ));
    let schema = serde_json::to_vec(&tools[0].input_schema).unwrap();
    let summary = serde_json::to_vec(&mcp.view(&config)).unwrap();
    assert!(schema.len() > 100_000);
    assert!(summary.len() < 256);
    assert!(!String::from_utf8_lossy(&summary).contains("MIXAI_TEST"));
    println!(
        "MCP summary: {} bytes with a {} byte schema",
        summary.len(),
        schema.len()
    );
    let pending = mcp.call(
        &client,
        &config,
        "echo",
        json!({"wait":true,"text":"cancel"}),
    );
    assert!(tokio::time::timeout(Duration::from_millis(100), pending)
        .await
        .is_err());
    let value = tokio::time::timeout(
        Duration::from_secs(5),
        mcp.call(&client, &config, "echo", json!({"text":"works"})),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(value["content"][0]["text"], "works");
}

#[cfg(target_os = "macos")]
#[tokio::test]
#[ignore = "requires Node.js and the npm registry or cache"]
async fn official_filesystem_mcp() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("message.txt");
    fs::write(&file, "mixAi MCP integration fixture").unwrap();
    let mut servers = crate::mcp::import_json(
        &json!({"mcpServers":{"filesystem":{
            "command":"npx",
            "args":["-y","@modelcontextprotocol/server-filesystem@2.4.2",folder.path()]
        }}})
        .to_string(),
    )
    .unwrap();
    let mut server = servers.pop().unwrap();
    server.enabled = true;
    let client = reqwest::Client::new();
    let mcp = crate::mcp::McpManager::default();
    let tools = mcp.tools(&client, &server, false).await.unwrap();
    assert!(tools.iter().any(|tool| tool.name == "read_text_file"));
    let response = mcp
        .call(&client, &server, "read_text_file", json!({"path":file}))
        .await
        .unwrap();
    assert!(response
        .to_string()
        .contains("mixAi MCP integration fixture"));
    mcp.clear();
}
