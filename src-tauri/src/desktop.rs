use crate::process::LlamaManager;
use serde::Deserialize;
use serde_json::{json, Value};
use std::fs::{self, Metadata};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State, WebviewWindow};
use tauri_plugin_dialog::DialogExt;
use uuid::Uuid;

const TEXT_LIMIT: usize = 64 * 1024;
const SEARCH_LIMIT: usize = 4000;
const RESULT_LIMIT: usize = 50;

#[derive(Clone, Default)]
pub struct Desktop(Arc<Mutex<Grant>>);

#[derive(Default)]
struct Grant {
    folder: Option<Workspace>,
    ticket: Option<(Uuid, Instant)>,
    confirmation: Option<(Uuid, tokio::sync::oneshot::Sender<bool>)>,
}

#[derive(Clone)]
pub struct Workspace {
    id: Uuid,
    root: PathBuf,
    root_metadata: Metadata,
    app: AppHandle,
    grants: Weak<Mutex<Grant>>,
}

#[tauri::command]
pub async fn choose_workspace(
    window: WebviewWindow,
    manager: State<'_, LlamaManager>,
) -> Result<Option<String>, String> {
    let (send, receive) = tokio::sync::oneshot::channel();
    window
        .dialog()
        .file()
        .set_parent(&window)
        .set_title("选择允许 mixAi 操作的目录")
        .pick_folder(move |selection| {
            let _ = send.send(selection);
        });
    let Some(selection) = receive.await.map_err(|err| err.to_string())? else {
        return Ok(None);
    };
    let root = selection
        .into_path()
        .map_err(|err| err.to_string())?
        .canonicalize()
        .map_err(io_error)?;
    let root_metadata = fs::symlink_metadata(&root).map_err(io_error)?;
    if !root_metadata.is_dir() || root.parent().is_none() {
        return Err("请选择一个具体的工作目录".into());
    }
    let path = root.to_str().ok_or("目录路径无法用 UTF-8 表示")?.to_owned();
    let workspace = Workspace {
        id: Uuid::new_v4(),
        root,
        root_metadata,
        app: window.app_handle().clone(),
        grants: Arc::downgrade(&manager.desktop.0),
    };
    *manager.desktop.0.lock().map_err(|_| "工作目录不可用")? = Grant {
        folder: Some(workspace),
        ..Grant::default()
    };
    Ok(Some(path))
}

#[tauri::command]
pub fn authorize_workspace_run(manager: State<'_, LlamaManager>) -> Result<String, String> {
    let mut grant = manager.desktop.0.lock().map_err(|_| "工作目录不可用")?;
    if grant.folder.is_none() {
        return Err("请先选择工作目录".into());
    }
    let token = Uuid::new_v4();
    grant.ticket = Some((token, Instant::now()));
    Ok(token.to_string())
}

#[tauri::command]
pub fn revoke_workspace(manager: State<'_, LlamaManager>) -> Result<(), String> {
    *manager.desktop.0.lock().map_err(|_| "工作目录不可用")? = Grant::default();
    Ok(())
}

#[tauri::command]
pub fn resolve_workspace_confirmation(
    manager: State<'_, LlamaManager>,
    id: String,
    allow: bool,
) -> Result<(), String> {
    let id = Uuid::parse_str(&id).map_err(|_| "确认请求无效")?;
    let mut grant = manager.desktop.0.lock().map_err(|_| "工作目录不可用")?;
    if grant.confirmation.as_ref().map(|(pending, _)| *pending) != Some(id) {
        return Err("本机操作确认已失效".into());
    }
    let (_, decision) = grant.confirmation.take().ok_or("本机操作确认已失效")?;
    decision.send(allow).map_err(|_| "本机操作已停止".into())
}

struct PendingConfirmation {
    id: Uuid,
    grants: Arc<Mutex<Grant>>,
}

impl Drop for PendingConfirmation {
    fn drop(&mut self) {
        if let Ok(mut grant) = self.grants.lock() {
            if grant
                .confirmation
                .as_ref()
                .is_some_and(|(id, _)| *id == self.id)
            {
                grant.confirmation = None;
            }
        }
    }
}

impl Desktop {
    pub fn take_ticket(&self, token: &str) -> Result<Workspace, String> {
        let mut state = self.0.lock().map_err(|_| "工作目录不可用")?;
        let parsed = Uuid::parse_str(token).map_err(|_| "本机操作授权无效")?;
        if !state
            .ticket
            .is_some_and(|(ticket, at)| ticket == parsed && at.elapsed() < Duration::from_secs(30))
        {
            return Err("本机操作授权无效或已过期".into());
        }
        state.ticket = None;
        state.folder.clone().ok_or_else(|| "工作目录已撤销".into())
    }
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
enum Operation {
    List { path: String },
    Search { path: String, query: String },
    Read { path: String },
    CreateFolder { path: String },
    Write { path: String, content: String },
    Move { path: String, destination: String },
    Trash { path: String },
    Reveal { path: String },
    OpenApp { app: String },
}

pub fn tool_schema() -> Value {
    json!({"type":"object","properties":{
        "operation":{"type":"string","enum":["list","search","read","create_folder","write","move","trash","reveal","open_app"]},
        "path":{"type":"string","description":"Path relative to the user-selected folder. Use . for the folder itself."},
        "query":{"type":"string","description":"Filename substring for search."},
        "content":{"type":"string","description":"UTF-8 text to write."},
        "destination":{"type":"string","description":"Relative destination for move. It must not exist."},
        "app":{"type":"string","description":"Installed application name, such as Calendar."}
    },"required":["operation"]})
}

fn relative(path: &str) -> Result<&Path, String> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
    {
        return Err("请使用授权目录内的相对路径，不能包含 ..".into());
    }
    Ok(path)
}

fn io_error(error: io::Error) -> String {
    error.to_string()
}

fn same_entry(a: &Metadata, b: &Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        a.dev() == b.dev() && a.ino() == b.ino() && a.file_type() == b.file_type()
    }
    #[cfg(not(unix))]
    {
        a.creation_time().ok() == b.creation_time().ok() && a.file_type() == b.file_type()
    }
}

impl Workspace {
    fn check_grant(&self) -> Result<(), String> {
        let grants = self.grants.upgrade().ok_or("工作目录不可用")?;
        if grants
            .lock()
            .map_err(|_| "工作目录不可用")?
            .folder
            .as_ref()
            .map(|folder| folder.id)
            != Some(self.id)
        {
            return Err("工作目录已更改或撤销".into());
        }
        let current = fs::symlink_metadata(&self.root).map_err(io_error)?;
        if !same_entry(&self.root_metadata, &current)
            || self.root.canonicalize().map_err(io_error)? != self.root
        {
            return Err("工作目录已被移动或替换，请重新选择".into());
        }
        Ok(())
    }

    fn resolve(
        &self,
        path: &str,
        allow_missing: bool,
    ) -> Result<(PathBuf, Option<Metadata>), String> {
        let mut absolute = self.root.clone();
        let mut metadata = Some(self.root_metadata.clone());
        let mut components = relative(path)?.components().peekable();
        while let Some(component) = components.next() {
            let Component::Normal(name) = component else {
                continue;
            };
            absolute.push(name);
            metadata = match fs::symlink_metadata(&absolute) {
                Ok(meta) if meta.file_type().is_symlink() => {
                    return Err("本机操作不跟随符号链接".into())
                }
                Ok(meta) => Some(meta),
                Err(error)
                    if allow_missing
                        && components.peek().is_none()
                        && error.kind() == io::ErrorKind::NotFound =>
                {
                    None
                }
                Err(error) => return Err(io_error(error)),
            };
        }
        if metadata.is_some() && absolute.canonicalize().map_err(io_error)? != absolute {
            return Err("路径已经变化，请重新检查".into());
        }
        Ok((absolute, metadata))
    }

    fn display(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .to_string_lossy()
            .into_owned()
    }

    fn scan(&self, path: &str, query: Option<&str>) -> Result<Value, String> {
        let (start, _) = self.resolve(path, false)?;
        let query = query.map(str::to_lowercase);
        let mut dirs = vec![start];
        let mut entries = Vec::new();
        let mut seen = 0;
        let mut truncated = false;
        'scan: while let Some(dir) = dirs.pop() {
            let dir = dir.canonicalize().map_err(io_error)?;
            if !dir.starts_with(&self.root) {
                return Err("目录已经变化".into());
            }
            for entry in fs::read_dir(dir).map_err(io_error)? {
                let entry = entry.map_err(io_error)?;
                let kind = entry.file_type().map_err(io_error)?;
                seen += 1;
                if seen > SEARCH_LIMIT || entries.len() >= RESULT_LIMIT {
                    truncated = true;
                    break 'scan;
                }
                if !kind.is_dir() && !kind.is_file() {
                    continue;
                }
                if query.as_ref().is_none_or(|query| {
                    entry
                        .file_name()
                        .to_string_lossy()
                        .to_lowercase()
                        .contains(query)
                }) {
                    entries.push(json!({"path":self.display(&entry.path()),"type":if kind.is_dir() {"directory"} else {"file"}}));
                }
                if query.is_some() && kind.is_dir() {
                    dirs.push(entry.path());
                }
            }
        }
        Ok(json!({"entries":entries,"truncated":truncated}))
    }

    async fn confirm(&self, detail: String) -> Result<(), String> {
        let grants = self.grants.upgrade().ok_or("工作目录不可用")?;
        let id = Uuid::new_v4();
        let (send, receive) = tokio::sync::oneshot::channel();
        {
            let mut grant = grants.lock().map_err(|_| "工作目录不可用")?;
            if grant.folder.as_ref().map(|folder| folder.id) != Some(self.id) {
                return Err("工作目录已更改或撤销".into());
            }
            if grant.confirmation.is_some() {
                return Err("已有本机操作等待确认".into());
            }
            grant.confirmation = Some((id, send));
        }
        let _pending = PendingConfirmation { id, grants };
        self.app
            .emit_to(
                "main",
                "desktop://confirm",
                json!({"id":id.to_string(),"detail":detail}),
            )
            .map_err(|err| err.to_string())?;
        if tokio::time::timeout(Duration::from_secs(120), receive)
            .await
            .map_err(|_| "本机操作确认已超时")?
            .unwrap_or(false)
        {
            Ok(())
        } else {
            Err("用户取消了本机操作".into())
        }
    }

    pub async fn execute(&self, arguments: Value) -> Result<Value, String> {
        let operation: Operation =
            serde_json::from_value(arguments).map_err(|err| format!("本机工具参数无效：{err}"))?;
        // Inspect before displaying the prompt, and compare again before changing any existing file.
        let workspace = self.clone();
        let (operation, before, prompt) =
            tokio::task::spawn_blocking(move || workspace.prepare(operation))
                .await
                .map_err(|err| err.to_string())??;
        if let Some(prompt) = prompt {
            self.confirm(prompt).await?;
        }
        let workspace = self.clone();
        tokio::task::spawn_blocking(move || workspace.apply(operation, before))
            .await
            .map_err(|err| err.to_string())?
    }

    fn prepare(
        &self,
        operation: Operation,
    ) -> Result<(Operation, Option<Metadata>, Option<String>), String> {
        self.check_grant()?;
        let mut before = None;
        let prompt = match &operation {
            Operation::Write { path, content } => {
                if content.len() > TEXT_LIMIT {
                    return Err("单次写入最多 64 KB".into());
                }
                let (absolute, metadata) = self.resolve(path, true)?;
                if let Some(meta) = metadata {
                    if !meta.is_file() {
                        return Err("只能写入普通文件".into());
                    }
                    before = Some(meta);
                    Some(format!(
                        "覆盖文件？\n{absolute:?}\n写入 {} 字节",
                        content.len()
                    ))
                } else {
                    Some(format!(
                        "创建文件？\n{absolute:?}\n写入 {} 字节",
                        content.len()
                    ))
                }
            }
            Operation::Move { path, destination } => {
                let (source, metadata) = self.resolve(path, false)?;
                if !metadata.as_ref().is_some_and(Metadata::is_file) {
                    return Err("只能移动普通文件".into());
                }
                let (target, existing) = self.resolve(destination, true)?;
                if existing.is_some() {
                    return Err("目标已存在，请给出未使用的文件名".into());
                }
                before = metadata;
                Some(format!("移动文件？\n{source:?}\n→ {target:?}"))
            }
            Operation::Trash { path } => {
                let (source, metadata) = self.resolve(path, false)?;
                if !metadata.as_ref().is_some_and(Metadata::is_file) {
                    return Err("只能将普通文件移到废纸篓".into());
                }
                before = metadata;
                Some(format!("将文件移到废纸篓？\n{source:?}"))
            }
            Operation::OpenApp { app } => {
                if app.trim().is_empty()
                    || app.len() > 128
                    || app.starts_with('-')
                    || app.contains('/')
                    || app.chars().any(char::is_control)
                {
                    return Err("请提供已安装应用的名称".into());
                }
                Some(format!("打开 Mac 应用？\n{app}"))
            }
            _ => None,
        };
        Ok((operation, before, prompt))
    }

    fn apply(&self, operation: Operation, before: Option<Metadata>) -> Result<Value, String> {
        self.check_grant()?;
        let verify = |current: Option<Metadata>| match (before.as_ref(), current.as_ref()) {
            (None, None) => Ok(()),
            (Some(old), Some(new))
                if same_entry(old, new)
                    && old.len() == new.len()
                    && old.modified().ok() == new.modified().ok() =>
            {
                Ok(())
            }
            _ => Err("文件在确认期间已改变，操作已取消".to_owned()),
        };
        match operation {
            Operation::List { path } => return self.scan(&path, None),
            Operation::Search { path, query } => return self.scan(&path, Some(&query)),
            Operation::Read { path } => {
                let (path, meta) = self.resolve(&path, false)?;
                if !meta.as_ref().is_some_and(Metadata::is_file) {
                    return Err("只能读取普通文本文件".into());
                }
                let mut options = fs::OpenOptions::new();
                options.read(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
                }
                let file = options.open(path).map_err(io_error)?;
                if !same_entry(&meta.unwrap(), &file.metadata().map_err(io_error)?) {
                    return Err("文件已经变化".into());
                }
                let mut bytes = Vec::new();
                file.take(7201).read_to_end(&mut bytes).map_err(io_error)?;
                let truncated = bytes.len() > 7200;
                if truncated {
                    bytes.truncate(7200);
                }
                let content = match std::str::from_utf8(&bytes) {
                    Ok(text) => text,
                    Err(error) if truncated && error.error_len().is_none() => {
                        std::str::from_utf8(&bytes[..error.valid_up_to()])
                            .map_err(|err| err.to_string())?
                    }
                    Err(_) => return Err("文件不是 UTF-8 文本".into()),
                };
                if content.contains('\0') {
                    return Err("文件不是普通文本".into());
                }
                return Ok(json!({"content":content,"truncated":truncated}));
            }
            Operation::CreateFolder { path } => {
                let (path, _) = self.resolve(&path, true)?;
                fs::create_dir(path).map_err(io_error)?;
            }
            Operation::Write { path, content } => {
                let (target, current) = self.resolve(&path, true)?;
                verify(current)?;
                let mut temp =
                    tempfile::NamedTempFile::new_in(target.parent().ok_or("缺少目标目录")?)
                        .map_err(io_error)?;
                temp.as_file_mut()
                    .write_all(content.as_bytes())
                    .map_err(io_error)?;
                verify(self.resolve(&path, true)?.1)?;
                if before.is_some() {
                    temp.persist(target)
                } else {
                    temp.persist_noclobber(target)
                }
                .map_err(|err| io_error(err.error))?;
            }
            Operation::Move { path, destination } => {
                let (source, current) = self.resolve(&path, false)?;
                verify(current)?;
                let (target, existing) = self.resolve(&destination, true)?;
                if existing.is_some() {
                    return Err("目标已存在".into());
                }
                move_exclusive(&source, &target)?;
            }
            Operation::Trash { path } => {
                let (source, current) = self.resolve(&path, false)?;
                verify(current)?;
                trash(&source)?;
            }
            Operation::Reveal { path } => {
                let (path, _) = self.resolve(&path, false)?;
                open_mac(&["-R".as_ref(), path.as_os_str()])?;
            }
            Operation::OpenApp { app } => open_mac(&["-a".as_ref(), app.as_ref()])?,
        }
        Ok(json!({"ok":true}))
    }
}

#[cfg(target_os = "macos")]
fn move_exclusive(source: &Path, target: &Path) -> Result<(), String> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE).map_err(|err| err.to_string())
}

#[cfg(not(target_os = "macos"))]
fn move_exclusive(_source: &Path, _target: &Path) -> Result<(), String> {
    Err("移动目前仅支持 macOS".into())
}

#[cfg(target_os = "macos")]
fn trash(path: &Path) -> Result<(), String> {
    use objc2::rc::autoreleasepool;
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let path = path.to_str().ok_or("文件路径无法用 UTF-8 表示")?;
    autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(path));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|err| err.to_string())
    })
}

#[cfg(not(target_os = "macos"))]
fn trash(_path: &Path) -> Result<(), String> {
    Err("废纸篓目前仅支持 macOS".into())
}

fn open_mac(args: &[&std::ffi::OsStr]) -> Result<(), String> {
    if !cfg!(target_os = "macos") {
        return Err("此操作仅支持 macOS".into());
    }
    let output = std::process::Command::new("/usr/bin/open")
        .args(args)
        .output()
        .map_err(io_error)?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}
