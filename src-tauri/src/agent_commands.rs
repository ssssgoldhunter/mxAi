use crate::config::{McpServerConfig, SearchEngineEntry, WebSearchConfig};
use crate::mcp::{self, ServerView, ToolSummary};
use crate::plugins::web_search::{self, EngineTestReport};
use crate::process::LlamaManager;
use crate::skills::{self, Skill};
use serde_json::Value;
use tauri::State;

#[tauri::command]
pub async fn save_web_search(
    manager: State<'_, LlamaManager>,
    config: WebSearchConfig,
) -> Result<WebSearchConfig, String> {
    web_search::checked_config(&config)?;
    Ok(manager
        .update_config(move |current| current.web_search = config)
        .await?
        .web_search)
}

/// 内置搜索引擎预设模板（供前端「恢复内置预设 / 克隆新引擎」使用）。
#[tauri::command]
pub async fn builtin_search_engines() -> Result<Vec<SearchEngineEntry>, String> {
    Ok(crate::config::builtin_engines())
}

/// 测试搜索：`engine` 为空时试跑整条降级链，否则试跑传入的未保存引擎草稿。
/// 均跳过缓存；单引擎测试附带 ≤4KB 脱敏原始 JSON 片段。
#[tauri::command]
pub async fn test_web_search(
    manager: State<'_, LlamaManager>,
    config: WebSearchConfig,
    query: String,
    engine: Option<SearchEngineEntry>,
) -> Result<EngineTestReport, String> {
    match engine {
        Some(engine) => {
            web_search::test_engine(&manager.external_client, &manager.client, &config, &engine, &query, 5).await
        }
        None => web_search::test_chain(&manager.external_client, &manager.client, &config, &query, 5).await,
    }
}

#[tauri::command]
pub async fn list_skills(manager: State<'_, LlamaManager>) -> Result<Vec<Skill>, String> {
    let config = manager.get_config().await;
    tokio::task::spawn_blocking(move || skills::scan(&config).map(|catalog| catalog.skills))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn get_skill_source(
    manager: State<'_, LlamaManager>,
    id: String,
) -> Result<String, String> {
    let config = manager.get_config().await;
    tokio::task::spawn_blocking(move || skills::source(&skills::directory(&config)?, &id))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn save_skill(
    manager: State<'_, LlamaManager>,
    id: String,
    source: String,
) -> Result<Skill, String> {
    let config = manager.get_config().await;
    tokio::task::spawn_blocking(move || skills::save(&config, id, source))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
pub async fn toggle_skill(
    manager: State<'_, LlamaManager>,
    id: String,
    active: bool,
) -> Result<(), String> {
    let config = manager.get_config().await;
    let skill_id = id.clone();
    let exists = tokio::task::spawn_blocking(move || {
        skills::scan(&config).map(|catalog| {
            catalog
                .skills
                .iter()
                .any(|skill| skill.id == skill_id && skill.valid)
        })
    })
    .await
    .map_err(|err| err.to_string())??;
    if !exists {
        return Err("Skill 不存在".into());
    }
    manager
        .update_config(move |config| {
            config.active_skills.retain(|skill_id| skill_id != &id);
            if active {
                config.active_skills.push(id);
            }
        })
        .await
        .map(drop)
}

#[tauri::command]
pub async fn open_skills_dir(manager: State<'_, LlamaManager>) -> Result<(), String> {
    let config = manager.get_config().await;
    let dir = tokio::task::spawn_blocking(move || skills::directory(&config))
        .await
        .map_err(|err| err.to_string())??;
    #[cfg(target_os = "macos")]
    let executable = "/usr/bin/open";
    #[cfg(not(target_os = "macos"))]
    let executable = "xdg-open";
    let status = tokio::process::Command::new(executable)
        .arg(dir)
        .status()
        .await
        .map_err(|err| err.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("无法打开 Skills 文件夹".into())
    }
}

#[tauri::command]
pub async fn list_mcp_servers(manager: State<'_, LlamaManager>) -> Result<Vec<ServerView>, String> {
    let config = manager.get_config().await;
    Ok(config
        .mcp_servers
        .iter()
        .map(|server| manager.mcp.view(server))
        .collect())
}

#[tauri::command]
pub async fn get_mcp_server_config(
    manager: State<'_, LlamaManager>,
    id: String,
) -> Result<McpServerConfig, String> {
    manager
        .mcp_server(&id)
        .await
        .ok_or_else(|| "MCP Server 不存在".into())
}

#[tauri::command]
pub async fn list_mcp_tool_names(
    manager: State<'_, LlamaManager>,
    id: String,
) -> Result<Vec<ToolSummary>, String> {
    let config = manager.mcp_server(&id).await.ok_or("MCP Server 不存在")?;
    Ok(manager
        .mcp
        .cached_tools(&config)?
        .iter()
        .map(|tool| ToolSummary {
            name: tool.name.clone(),
            description: tool.description.clone(),
        })
        .collect())
}

#[tauri::command]
pub async fn get_mcp_tool_schema(
    manager: State<'_, LlamaManager>,
    id: String,
    name: String,
) -> Result<Value, String> {
    let config = manager.mcp_server(&id).await.ok_or("MCP Server 不存在")?;
    manager
        .mcp
        .cached_tools(&config)?
        .iter()
        .find(|tool| tool.name == name)
        .map(|tool| tool.input_schema.clone())
        .ok_or_else(|| "MCP 工具未挂载".into())
}

#[tauri::command]
pub async fn upsert_mcp_server(
    manager: State<'_, LlamaManager>,
    config: McpServerConfig,
) -> Result<ServerView, String> {
    mcp::validate(&config)?;
    let insert = config.clone();
    manager
        .update_config(move |current| {
            if let Some(old) = current
                .mcp_servers
                .iter_mut()
                .find(|server| server.id == insert.id)
            {
                *old = insert;
            } else {
                current.mcp_servers.push(insert);
            }
        })
        .await?;
    manager.mcp.invalidate(&config.id);
    if config.enabled {
        let _ = manager.mcp.tools(&manager.client, &config, false).await;
    }
    Ok(manager.mcp.view(&config))
}

#[tauri::command]
pub async fn delete_mcp_server(manager: State<'_, LlamaManager>, id: String) -> Result<(), String> {
    let remove = id.clone();
    manager
        .update_config(move |current| current.mcp_servers.retain(|server| server.id != remove))
        .await?;
    manager.mcp.invalidate(&id);
    Ok(())
}

#[tauri::command]
pub async fn import_mcp_json(
    manager: State<'_, LlamaManager>,
    contents: String,
) -> Result<usize, String> {
    if contents.len() > 256 * 1024 {
        return Err("MCP 导入 JSON 超过 256 KiB".into());
    }
    let servers = mcp::import_json(&contents)?;
    let count = servers.len();
    let ids: Vec<_> = servers.iter().map(|server| server.id.clone()).collect();
    let replaced = ids.clone();
    manager
        .update_config(move |current| {
            current
                .mcp_servers
                .retain(|server| !replaced.contains(&server.id));
            current.mcp_servers.extend(servers);
        })
        .await?;
    for id in ids {
        manager.mcp.invalidate(&id);
    }
    Ok(count)
}

#[tauri::command]
pub async fn toggle_mcp_server(
    manager: State<'_, LlamaManager>,
    id: String,
    enabled: bool,
) -> Result<ServerView, String> {
    let target = id.clone();
    let config = manager
        .update_config(move |current| {
            if let Some(server) = current
                .mcp_servers
                .iter_mut()
                .find(|server| server.id == target)
            {
                server.enabled = enabled;
            }
        })
        .await?;
    let server = config
        .mcp_servers
        .into_iter()
        .find(|server| server.id == id)
        .ok_or("MCP Server 不存在")?;
    if enabled {
        let _ = manager.mcp.tools(&manager.client, &server, false).await;
    } else {
        manager.mcp.invalidate(&id);
    }
    Ok(manager.mcp.view(&server))
}

#[tauri::command]
pub async fn refresh_mcp_tools(
    manager: State<'_, LlamaManager>,
    id: String,
) -> Result<ServerView, String> {
    let server = manager
        .get_config()
        .await
        .mcp_servers
        .into_iter()
        .find(|server| server.id == id)
        .ok_or("MCP Server 不存在")?;
    if !server.enabled {
        return Err("请先启用 MCP Server".into());
    }
    let _ = manager.mcp.tools(&manager.client, &server, true).await;
    Ok(manager.mcp.view(&server))
}
