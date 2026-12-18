mod agent;
mod agent_commands;
#[cfg(test)]
mod agent_tests;
mod anthropic;
mod cloud;
mod config;
mod desktop;
mod gateway;
mod gguf;
mod glm_usage;
mod lan;
mod lan_speed;
mod mcp;
mod models;
mod plugins;
mod process;
mod proxy;
mod quota;
mod services;
mod skills;
mod sse;
mod tray;
mod usage_db;

use config::{CloudProvider, Config, ModelOverride, ModelPreset, RemoteNode};
use gateway::RemoteAction;
use models::ModelInfo;
use process::{LlamaManager, RunningPorts, StartError, Status};
use quota::{CloudMonitor, ProviderQuotaSnapshot};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{Emitter, Manager, RunEvent, State, WindowEvent};

#[tauri::command]
async fn get_status(manager: State<'_, LlamaManager>) -> Result<Status, String> {
    manager.status().await
}

#[tauri::command]
async fn list_models(manager: State<'_, LlamaManager>) -> Result<Vec<ModelInfo>, String> {
    manager.list_models().await
}

#[derive(Serialize)]
struct ConfigView {
    #[serde(flatten)]
    config: Config,
    running_ports: RunningPorts,
}

#[tauri::command]
async fn get_config(manager: State<'_, LlamaManager>) -> Result<ConfigView, String> {
    Ok(ConfigView {
        config: manager.get_config().await,
        running_ports: manager.running_ports,
    })
}

#[tauri::command]
async fn save_config(manager: State<'_, LlamaManager>, config: Config) -> Result<(), String> {
    manager
        .update_config(|current| *current = config)
        .await
        .map(|_| ())
}

#[derive(Deserialize)]
struct SettingsUpdate {
    model_dirs: Option<Vec<String>>,
    model_override: Option<(String, ModelOverride)>,
    remove_local_service: Option<u16>,
    proxy_port: Option<u16>,
    llama_port: Option<u16>,
    lan_access: Option<bool>,
    lan_api_key: Option<String>,
    idle_ttl_seconds: Option<u64>,
    auto_load_on_startup: Option<bool>,
    active_model: Option<String>,
    preset: Option<(String, ModelPreset)>,
    remove_preset: Option<String>,
    local_runtime: Option<(String, LocalRuntimeUpdate)>,
    remote_nodes: Option<Vec<RemoteNode>>,
    cloud_providers: Option<Vec<CloudProvider>>,
}

#[derive(Deserialize)]
struct LocalRuntimeUpdate {
    idle_ttl_seconds: Option<u64>,
    enable_thinking: Option<bool>,
}

#[tauri::command]
async fn update_settings(
    manager: State<'_, LlamaManager>,
    update: SettingsUpdate,
) -> Result<ConfigView, String> {
    let config = manager
        .update_config(move |config| {
            if let Some(dirs) = update.model_dirs {
                config.model_dirs = dirs;
            }
            if let Some((key, item)) = update.model_override {
                config.model_overrides.insert(key, item);
            }
            if let Some(port) = update.remove_local_service {
                config.local_services.retain(|service| service.port != port);
            }
            if let Some(port) = update.proxy_port {
                config.proxy_port = port;
            }
            if let Some(port) = update.llama_port {
                config.llama_port = port;
            }
            if let Some(lan) = update.lan_access {
                config.lan_access = lan;
            }
            if let Some(key) = update.lan_api_key {
                config.lan_api_key = (!key.is_empty()).then_some(key);
            }
            if let Some(ttl) = update.idle_ttl_seconds {
                config.idle_ttl_seconds = ttl;
            }
            if let Some(autoload) = update.auto_load_on_startup {
                config.auto_load_on_startup = autoload;
            }
            if let Some(model) = update.active_model {
                config.active_model = model;
            }
            if let Some((path, mut preset)) = update.preset {
                if let Some(current) = config.presets.get(&path) {
                    preset.enable_thinking = current.enable_thinking;
                    preset.idle_ttl_seconds = current.idle_ttl_seconds;
                }
                config.presets.insert(path, preset);
            }
            if let Some(path) = update.remove_preset {
                config.presets.remove(&path);
                config.model_overrides.remove(&format!("local/{path}"));
            }
            if let Some((path, patch)) = update.local_runtime {
                let preset = config.presets.entry(path).or_default();
                if let Some(ttl) = patch.idle_ttl_seconds {
                    preset.idle_ttl_seconds = Some(ttl);
                }
                if let Some(thinking) = patch.enable_thinking {
                    preset.enable_thinking = thinking;
                }
            }
            if let Some(nodes) = update.remote_nodes {
                config.remote_nodes = nodes;
            }
            if let Some(providers) = update.cloud_providers {
                config.cloud_providers = providers;
            }
        })
        .await?;
    Ok(ConfigView {
        config,
        running_ports: manager.running_ports,
    })
}

#[tauri::command]
async fn preview_model_command(
    manager: State<'_, LlamaManager>,
    model_rel_path: String,
    preset: ModelPreset,
) -> Result<String, String> {
    let config = manager.get_config().await;
    let port = manager.model_port(&model_rel_path).await;
    tokio::task::spawn_blocking(move || config.preview_command(&model_rel_path, preset, port))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn load_model(
    manager: State<'_, LlamaManager>,
    model_rel_path: String,
) -> Result<(), String> {
    manager.switch_model(model_rel_path).await
}

#[tauri::command]
async fn reveal_model(file_path: String) -> Result<(), String> {
    let path = std::path::Path::new(&file_path);
    if !path.parent().is_some_and(|dir| dir.is_dir()) {
        return Err(format!("无法定位模型所在目录：{file_path}"));
    }
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("/usr/bin/open")
            .arg("-R")
            .arg(&file_path)
            .status();
        #[cfg(not(target_os = "macos"))]
        let status = {
            let dir = std::path::Path::new(&file_path)
                .parent()
                .map(|parent| parent.to_path_buf())
                .unwrap_or_else(|| std::path::PathBuf::from("/"));
            std::process::Command::new("xdg-open")
                .arg(dir)
                .status()
        };
        status
            .map_err(|err| err.to_string())
            .and_then(|status| {
                if status.success() {
                    Ok(())
                } else {
                    Err("无法打开模型所在目录".into())
                }
            })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn unload_model(manager: State<'_, LlamaManager>) -> Result<(), String> {
    manager.stop().await
}

/// 用系统默认浏览器打开外部链接。仅允许 http/https，禁止其他 scheme。
#[tauri::command]
async fn open_external_url(url: String) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url.trim()).map_err(|_| "链接格式无效".to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err("只允许打开 HTTP/HTTPS 链接".into());
    }
    let safe = parsed.to_string();
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "windows")]
        let status = std::process::Command::new("cmd")
            .args(["/C", "start", ""])
            .arg(&safe)
            .status();
        #[cfg(target_os = "macos")]
        let status = std::process::Command::new("/usr/bin/open").arg(&safe).status();
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        let status = std::process::Command::new("xdg-open").arg(&safe).status();
        status
            .map_err(|err| err.to_string())
            .and_then(|status| if status.success() { Ok(()) } else { Err("无法打开外部链接".into()) })
    })
    .await
    .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn start_local_model(
    manager: State<'_, LlamaManager>,
    model_id: String,
    force: Option<bool>,
) -> Result<(), StartError> {
    manager
        .ensure_running_with_force(Some(&model_id), force.unwrap_or(false))
        .await
        .map(drop)
}

#[tauri::command]
async fn unload_local_model(
    manager: State<'_, LlamaManager>,
    model_id: String,
) -> Result<(), String> {
    manager.unload(&model_id).await;
    Ok(())
}

#[tauri::command]
async fn reload_local_model(
    manager: State<'_, LlamaManager>,
    model_id: String,
) -> Result<(), StartError> {
    manager.reload(&model_id).await
}

#[tauri::command]
async fn unload_all_local_models(manager: State<'_, LlamaManager>) -> Result<(), String> {
    manager.unload_all().await;
    Ok(())
}

#[tauri::command]
async fn get_logs(
    manager: State<'_, LlamaManager>,
    model_id: Option<String>,
) -> Result<Vec<String>, String> {
    Ok(manager.logs(model_id.as_deref()).await)
}

#[tauri::command]
async fn clear_logs(manager: State<'_, LlamaManager>) -> Result<(), String> {
    manager.clear_logs().await;
    Ok(())
}

#[tauri::command]
async fn get_remote_status(manager: State<'_, LlamaManager>, id: String) -> Result<Value, String> {
    gateway::remote_admin(
        &manager.client,
        &manager.get_config().await,
        &id,
        RemoteAction::Status,
    )
    .await
}

#[tauri::command]
async fn get_lan_probe(
    manager: State<'_, LlamaManager>,
    id: String,
    force: bool,
) -> Result<lan::LanProbe, String> {
    let config = manager.get_config().await;
    let node = config
        .remote_nodes
        .iter()
        .find(|node| node.id == id && node.enabled)
        .ok_or("局域网节点不存在或未启用")?;
    manager.lan_probes.probe(&manager.client, node, force).await
}

#[tauri::command]
async fn test_lan_node(
    manager: State<'_, LlamaManager>,
    node: RemoteNode,
) -> Result<lan::LanProbe, String> {
    manager.lan_probes.probe(&manager.client, &node, true).await
}

#[tauri::command]
async fn measure_lan_chat(
    manager: State<'_, LlamaManager>,
    node: RemoteNode,
    model: String,
) -> Result<lan_speed::ChatSpeed, String> {
    lan_speed::measure(&manager.client, &manager.lan_probes, &node, model.trim()).await
}

#[tauri::command]
async fn get_remote_models(manager: State<'_, LlamaManager>, id: String) -> Result<Value, String> {
    gateway::remote_admin(
        &manager.client,
        &manager.get_config().await,
        &id,
        RemoteAction::Models,
    )
    .await
}

#[tauri::command]
async fn remote_load_model(
    manager: State<'_, LlamaManager>,
    id: String,
    model_rel_path: String,
) -> Result<Value, String> {
    gateway::remote_admin(
        &manager.client,
        &manager.get_config().await,
        &id,
        RemoteAction::Load(&model_rel_path),
    )
    .await
}

#[tauri::command]
async fn remote_unload_model(
    manager: State<'_, LlamaManager>,
    id: String,
) -> Result<Value, String> {
    gateway::remote_admin(
        &manager.client,
        &manager.get_config().await,
        &id,
        RemoteAction::Unload,
    )
    .await
}

#[tauri::command]
fn detect_common_model_dirs() -> Vec<String> {
    models::common_dirs()
}

#[tauri::command]
async fn inspect_gguf_model(
    manager: State<'_, LlamaManager>,
    path: String,
) -> Result<gguf::ModelDetails, String> {
    let config = manager.get_config().await;
    tokio::task::spawn_blocking(move || gguf::inspect(&config, &path))
        .await
        .map_err(|err| err.to_string())?
}

#[tauri::command]
async fn discover_local_services(
    manager: State<'_, LlamaManager>,
) -> Result<Vec<services::DetectedService>, String> {
    Ok(services::discover(&manager.client, manager.running_ports).await)
}

#[tauri::command]
async fn register_local_service(
    manager: State<'_, LlamaManager>,
    port: u16,
) -> Result<ConfigView, String> {
    let service = services::register(&manager.client, manager.running_ports, port).await?;
    let config = manager
        .update_config(move |config| {
            config.local_services.retain(|item| item.port != port);
            config.local_services.push(service);
        })
        .await?;
    Ok(ConfigView {
        config,
        running_ports: manager.running_ports,
    })
}

#[tauri::command]
fn get_cloud_presets() -> &'static [cloud::CloudPreset] {
    &cloud::PRESETS
}

#[tauri::command]
async fn fetch_provider_models(
    manager: State<'_, LlamaManager>,
    provider_id: String,
) -> Result<cloud::ModelRefresh, String> {
    let config = manager.get_config().await;
    let provider = config
        .cloud_providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .ok_or("找不到此服务商")?;
    Ok(cloud::refresh(&manager.client, provider).await)
}

#[tauri::command]
async fn test_cloud_provider(
    manager: State<'_, LlamaManager>,
    provider: CloudProvider,
) -> Result<Vec<String>, String> {
    cloud::fetch_models(
        &manager.client,
        &provider.base_url,
        provider.protocol,
        &provider.api_key,
        std::time::Duration::from_secs(10),
    )
    .await
}

#[tauri::command]
async fn query_provider_quota(
    manager: State<'_, LlamaManager>,
    monitor: State<'_, CloudMonitor>,
    provider_id: String,
) -> Result<ProviderQuotaSnapshot, String> {
    let config = manager.get_config().await;
    let provider = config
        .cloud_providers
        .iter()
        .find(|provider| provider.id == provider_id)
        .ok_or("找不到此服务商")?;
    monitor
        .refresh(&manager.client, std::slice::from_ref(provider))
        .await
        .pop()
        .ok_or("无法读取额度".into())
}

#[tauri::command]
async fn query_all_provider_quotas(
    manager: State<'_, LlamaManager>,
    monitor: State<'_, CloudMonitor>,
) -> Result<Vec<ProviderQuotaSnapshot>, String> {
    let mut config = manager.get_config().await;
    config.cloud_providers.retain(|provider| provider.enabled);
    Ok(monitor
        .refresh(&manager.client, &config.cloud_providers)
        .await)
}

#[tauri::command]
async fn get_provider_quota_snapshots(
    manager: State<'_, LlamaManager>,
    monitor: State<'_, CloudMonitor>,
) -> Result<Vec<ProviderQuotaSnapshot>, String> {
    Ok(monitor.snapshots(&manager.get_config().await.cloud_providers))
}

#[tauri::command]
async fn get_usage_summary(
    manager: State<'_, LlamaManager>,
    range: glm_usage::UsageRange,
) -> Result<glm_usage::ProviderUsageSummary, String> {
    let config = manager.get_config().await;
    Ok(glm_usage::usage_summary(&manager.client, &config.cloud_providers, range).await)
}

struct StartupError(Option<String>);

#[tauri::command]
fn get_startup_error(error: State<'_, StartupError>) -> Option<String> {
    error.0.clone()
}

fn start_backend(app: &tauri::App) -> Result<(), String> {
    let config = Config::load_or_create().map_err(|err| format!("无法读取配置：{err}"))?;
    let auto_load = config.auto_load_on_startup;
    let lan = config.lan_access;
    let skill_config = config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = skills::directory(&skill_config) {
            eprintln!("Could not initialize Skills directory: {error}");
        }
    });
    let manager = LlamaManager::new(config).map_err(|err| err.to_string())?;
    let port = manager.running_ports.proxy_port;
    let listener = tauri::async_runtime::block_on(proxy::bind_with_mode(port, lan)).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AddrInUse {
            format!("本地端口 {port} 已被占用。请退出正在运行的旧版 mixAi 或其它占用该端口的应用，然后重新打开 mixAi。")
        } else {
            format!("无法监听 127.0.0.1:{port}：{err}")
        }
    })?;
    let monitor = CloudMonitor::default();
    let usage_db = match usage_db::UsageDb::open(&config::usage_db_path()) {
        Ok(db) => Some(db),
        Err(err) => {
            eprintln!("Cannot open local usage database: {err}");
            None
        }
    };
    app.manage(manager.clone());
    app.manage(monitor.clone());
    let mut steps = manager.agent_steps.subscribe();
    let agent_handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match steps.recv().await {
                Ok(step) => { let _ = agent_handle.emit("agent://step", step); }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    let mut alerts = manager.subscribe_alerts();
    let handle = app.handle().clone();
    tauri::async_runtime::spawn(async move {
        loop {
            match alerts.recv().await {
                Ok(alert) => {
                    let _ = handle.emit("local-model-alert", alert);
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    tray::setup(app.handle(), manager.clone()).map_err(|err| format!("无法创建菜单栏：{err}"))?;
    {
        let manager = manager.clone();
        let monitor = monitor.clone();
        tauri::async_runtime::spawn(async move {
            let mut config = manager.get_config().await;
            config.cloud_providers.retain(|provider| provider.enabled);
            monitor
                .refresh(&manager.client, &config.cloud_providers)
                .await;
        });
    }
    tauri::async_runtime::spawn(manager.clone().idle_watchdog());
    if auto_load {
        let manager = manager.clone();
        tauri::async_runtime::spawn(async move {
            if let Err(err) = manager.ensure_running(None).await {
                eprintln!("Startup model could not be loaded: {err}");
            }
        });
    }
    tauri::async_runtime::spawn(async move {
        if let Err(err) = proxy::serve(listener, manager, monitor, usage_db).await {
            eprintln!("Local proxy failed: {err}");
        }
    });
    Ok(())
}

pub fn run() {
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            tray::show_main(app)
        }))
        .setup(|app| {
            let startup_error = start_backend(app).err();
            if let Some(err) = &startup_error {
                eprintln!("mixAi startup: {err}");
            }
            app.manage(StartupError(startup_error));
            let handle = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                if exit_signal().await.is_ok() {
                    if let Some(manager) = handle.try_state::<LlamaManager>() {
                        if let Err(err) = manager.shutdown().await {
                            eprintln!("Model cleanup failed: {err}");
                        }
                    }
                    handle.exit(0);
                }
            });
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    if window
                        .try_state::<StartupError>()
                        .is_some_and(|state| state.0.is_none())
                    {
                        api.prevent_close();
                        let _ = window.hide();
                    }
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            desktop::choose_workspace,
            desktop::authorize_workspace_run,
            desktop::revoke_workspace,
            desktop::resolve_workspace_confirmation,
            agent_commands::save_web_search,
            agent_commands::test_web_search,
            agent_commands::builtin_search_engines,
            open_external_url,
            agent_commands::list_skills,
            agent_commands::get_skill_source,
            agent_commands::save_skill,
            agent_commands::toggle_skill,
            agent_commands::open_skills_dir,
            agent_commands::list_mcp_servers,
            agent_commands::get_mcp_server_config,
            agent_commands::list_mcp_tool_names,
            agent_commands::get_mcp_tool_schema,
            agent_commands::upsert_mcp_server,
            agent_commands::delete_mcp_server,
            agent_commands::import_mcp_json,
            agent_commands::toggle_mcp_server,
            agent_commands::refresh_mcp_tools,
            get_startup_error,
            get_status,
            list_models,
            get_config,
            save_config,
            update_settings,
            preview_model_command,
            load_model,
            unload_model,
            reveal_model,
            start_local_model,
            unload_local_model,
            reload_local_model,
            unload_all_local_models,
            get_logs,
            clear_logs,
            get_remote_status,
            get_remote_models,
            get_lan_probe,
            test_lan_node,
            measure_lan_chat,
            remote_load_model,
            remote_unload_model,
            detect_common_model_dirs,
            inspect_gguf_model,
            discover_local_services,
            register_local_service,
            get_cloud_presets,
            fetch_provider_models,
            test_cloud_provider,
            query_provider_quota,
            query_all_provider_quotas,
            get_provider_quota_snapshots,
            get_usage_summary
        ])
        .build(tauri::generate_context!());
    let app = match app {
        Ok(app) => app,
        Err(err) => {
            eprintln!("Could not initialize mixAi: {err}");
            return;
        }
    };
    app.run(|app, event| match event {
        RunEvent::Exit => {
            if let Some(manager) = app.try_state::<LlamaManager>() {
                if let Err(err) = tauri::async_runtime::block_on(manager.shutdown()) {
                    eprintln!("Model cleanup failed: {err}");
                }
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => tray::show_main(app),
        _ => {}
    });
}

async fn exit_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let mut terminate =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
        tokio::select! {
            result = tokio::signal::ctrl_c() => result,
            _ = terminate.recv() => Ok(()),
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await
}

#[cfg(test)]
mod tests;
