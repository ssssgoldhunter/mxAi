use crate::process::LlamaManager;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn setup(app: &AppHandle, manager: LlamaManager) -> tauri::Result<()> {
    let status = MenuItem::with_id(app, "status", "本机: 休眠 (0 GB)", false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", "打开 mixAi", true, None::<&str>)?;
    let load = MenuItem::with_id(app, "load", "加载当前模型", true, None::<&str>)?;
    let unload = MenuItem::with_id(app, "unload", "卸载全部本机模型", false, None::<&str>)?;
    let divider = PredefinedMenuItem::separator(app)?;
    let quit = MenuItem::with_id(app, "quit", "退出 mixAi", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&status, &open, &load, &unload, &divider, &quit])?;
    let mut builder = TrayIconBuilder::with_id("mixai")
        .title("mixAi")
        .tooltip("mixAi")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "load" | "unload" => {
                let manager = app.state::<LlamaManager>().inner().clone();
                let load = event.id().as_ref() == "load";
                tauri::async_runtime::spawn(async move {
                    let result = if load {
                        manager.ensure_running(None).await.map(drop)
                    } else {
                        manager.unload_all().await;
                        Ok(())
                    };
                    if let Err(err) = result {
                        eprintln!("Menu bar model action failed: {err}");
                    }
                });
            }
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    tauri::async_runtime::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut previous_title = String::new();
        let mut previously_stopped = true;
        loop {
            interval.tick().await;
            if let Ok(snapshot) = manager.status().await {
                let title = match snapshot.state {
                    "running" if snapshot.instances.len() > 1 => format!(
                        "本机: {} 个实例运行 ({:.1} GB)",
                        snapshot.instances.len(),
                        snapshot
                            .instances
                            .iter()
                            .map(|item| item.rss_mb)
                            .sum::<f64>()
                            / 1024.0,
                    ),
                    "running" => {
                        let mode = if snapshot.idle_ttl_seconds == 0 {
                            "常驻"
                        } else {
                            "JIT"
                        };
                        format!(
                            "本机: {} ({:.1} GB · {mode})",
                            snapshot.active_alias,
                            snapshot.rss_mb / 1024.0
                        )
                    }
                    "starting" => format!("本机: 正在加载 {}", snapshot.active_alias),
                    _ => "本机: 休眠 (0 GB)".into(),
                };
                if title != previous_title {
                    let _ = status.set_text(&title);
                    previous_title = title;
                }
                let stopped = snapshot.state == "stopped";
                if stopped != previously_stopped {
                    let _ = load.set_enabled(stopped);
                    let _ = unload.set_enabled(!stopped);
                    previously_stopped = stopped;
                }
            }
        }
    });
    Ok(())
}
