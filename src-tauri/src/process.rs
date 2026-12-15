use crate::config::Config;
use crate::models::{scan_models, ModelInfo};
use serde::Serialize;
use std::collections::{HashMap, VecDeque};
use std::io;
use std::net::Ipv4Addr;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};
#[cfg(not(target_os = "macos"))]
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate};
use sysinfo::{MemoryRefreshKind, System};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStderr, ChildStdout, Command};
use tokio::sync::{broadcast, mpsc, watch, Mutex};
use tokio::time::{self, timeout};

const LOG_CAPACITY: usize = 300;
const MAX_LOG_LINE_BYTES: usize = 8 * 1024;
const ENGINE_PORT_COUNT: u16 = 19;
const START_TIMEOUT: Duration = Duration::from_secs(120);
const HEALTH_INTERVAL: Duration = Duration::from_secs(5);
const HEALTH_TIMEOUT: Duration = Duration::from_millis(1500);
const RESTART_DELAY: Duration = Duration::from_secs(3);
const RESTART_LIMIT: u8 = 2;
const STOP_TIMEOUT: Duration = Duration::from_secs(3);
const STATUS_SAMPLE_INTERVAL: Duration = Duration::from_secs(1);
const BYTES_PER_MB: f64 = 1_048_576.0;
const MEMORY_LIMIT_MB: f64 = 57_344.0;

type LogBuffer = Arc<StdMutex<VecDeque<String>>>;

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartError {
    MemoryLimit { message: String },
    Other { message: String },
}

impl From<String> for StartError {
    fn from(message: String) -> Self {
        Self::Other { message }
    }
}

impl std::fmt::Display for StartError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MemoryLimit { message } | Self::Other { message } => formatter.write_str(message),
        }
    }
}

#[derive(Clone, Copy, Serialize)]
pub struct RunningPorts {
    pub proxy_port: u16,
    pub llama_port: u16,
}

#[derive(Clone)]
pub struct LlamaManager {
    pub running_ports: RunningPorts,
    runtime: Arc<Mutex<Runtime>>,
    logs: LogBuffer,
    metrics: Arc<StdMutex<Metrics>>,
    pub(crate) client: reqwest::Client,
    /// 外网请求客户端：不调用 `.no_proxy()`，遵循系统/环境变量代理，专用于公网搜索源与网页抓取。
    pub(crate) external_client: reqwest::Client,
    pub(crate) lan_probes: crate::lan::LanProbes,
    pub(crate) mcp: crate::mcp::McpManager,
    pub(crate) desktop: crate::desktop::Desktop,
    pub(crate) agent_steps: broadcast::Sender<crate::agent::Step>,
    alerts: broadcast::Sender<InstanceAlert>,
    pub(crate) lan_control: Arc<StdMutex<Option<mpsc::Sender<crate::proxy::LanChange>>>>,
}

struct Metrics {
    system: System,
    sample: Option<(Instant, MachineSample)>,
}

#[derive(Clone, Copy)]
struct MachineSample {
    cpu_percent: f32,
    total_bytes: u64,
    used_bytes: u64,
    active_bytes: u64,
}

impl Metrics {
    fn machine_sample(&mut self) -> Result<MachineSample, String> {
        if let Some((updated, sample)) = self.sample {
            if updated.elapsed() < STATUS_SAMPLE_INTERVAL {
                return Ok(sample);
            }
        }
        self.system.refresh_cpu_usage();
        self.system
            .refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
        let sample = MachineSample {
            cpu_percent: self.system.global_cpu_usage(),
            total_bytes: self.system.total_memory(),
            used_bytes: self.system.used_memory(),
            #[cfg(target_os = "macos")]
            active_bytes: active_memory_bytes()?,
            #[cfg(not(target_os = "macos"))]
            active_bytes: self.system.used_memory(),
        };
        self.sample = Some((Instant::now(), sample));
        Ok(sample)
    }

    #[cfg(not(target_os = "macos"))]
    fn fill_rss(&mut self, instances: &mut [InstanceStatus]) {
        if instances.is_empty() {
            return;
        }
        let pids = instances
            .iter()
            .map(|instance| Pid::from_u32(instance.pid))
            .collect::<Vec<_>>();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            ProcessRefreshKind::nothing().with_memory(),
        );
        for (instance, pid) in instances.iter_mut().zip(pids) {
            instance.rss_mb = self.system
                .process(pid)
                .map_or(0.0, |process| process.memory() as f64 / BYTES_PER_MB);
        }
    }
}

struct Runtime {
    config: Config,
    instances: HashMap<String, Arc<ModelInstance>>,
    pending_restarts: HashMap<String, Arc<ModelInstance>>,
    shutting_down: bool,
}

struct ModelInstance {
    model_id: String,
    alias: String,
    port: u16,
    pid: u32,
    context_length: AtomicU32,
    mlock: bool,
    restart_attempt: u8,
    reserved_bytes: f64,
    phase: watch::Sender<Phase>,
    stop: watch::Sender<Option<String>>,
    activity: StdMutex<Activity>,
    logs: LogBuffer,
}

struct Activity {
    last_active_at: Instant,
    requests: usize,
}

#[derive(Clone)]
enum Phase {
    Starting,
    Running,
    Stopping,
    Stopped(String),
}

pub struct RequestLease {
    instance: Arc<ModelInstance>,
}

#[derive(Clone, Serialize)]
pub struct InstanceAlert {
    model_id: String,
    alias: String,
    reason: String,
}

#[derive(Serialize)]
pub struct InstanceStatus {
    pub model_id: String,
    pub alias: String,
    pub port: u16,
    pub pid: u32,
    pub state: &'static str,
    pub rss_mb: f64,
    pub idle_ttl_seconds: u64,
    pub idle_remaining_seconds: Option<u64>,
    pub enable_thinking: bool,
    pub context_length: u32,
    pub active_requests: usize,
}

#[derive(Serialize)]
pub struct Status {
    pub state: &'static str,
    pub active_model: String,
    pub active_alias: String,
    pub idle_ttl_seconds: u64,
    pub system_cpu_usage_percent: f32,
    pub pid: Option<u32>,
    pub rss_mb: f64,
    pub system_total_memory_mb: f64,
    pub system_used_memory_mb: f64,
    pub system_active_memory_mb: f64,
    pub memory_limit_mb: f64,
    pub idle_remaining_seconds: Option<u64>,
    pub active_requests: usize,
    pub instances: Vec<InstanceStatus>,
}

impl RequestLease {
    fn new(instance: Arc<ModelInstance>) -> Self {
        {
            let mut activity = instance.activity.lock().unwrap();
            activity.requests += 1;
            activity.last_active_at = Instant::now();
        }
        Self { instance }
    }

    pub fn port(&self) -> u16 {
        self.instance.port
    }

    pub fn alias(&self) -> &str {
        &self.instance.alias
    }

    pub async fn stopped(&self) {
        let mut phase = self.instance.phase.subscribe();
        let _ = phase
            .wait_for(|phase| matches!(phase, Phase::Stopping | Phase::Stopped(_)))
            .await;
    }
}

impl Drop for RequestLease {
    fn drop(&mut self) {
        let mut activity = self.instance.activity.lock().unwrap();
        activity.requests -= 1;
        activity.last_active_at = Instant::now();
    }
}

impl ModelInstance {
    async fn ready(&self) -> Result<(), String> {
        let mut phase = self.phase.subscribe();
        loop {
            match phase.borrow_and_update().clone() {
                Phase::Starting | Phase::Stopping => {}
                Phase::Running => return Ok(()),
                Phase::Stopped(reason) => return Err(reason),
            }
            phase.changed().await.map_err(|err| err.to_string())?;
        }
    }

    fn request_stop(&self, reason: &str) {
        if self.phase.send_if_modified(|phase| {
            if matches!(phase, Phase::Starting | Phase::Running) {
                *phase = Phase::Stopping;
                true
            } else {
                false
            }
        }) {
            self.stop.send_replace(Some(reason.to_owned()));
        }
    }

    async fn wait_stopped(&self) {
        let mut phase = self.phase.subscribe();
        let _ = phase
            .wait_for(|phase| matches!(phase, Phase::Stopped(_)))
            .await;
    }

    fn status(&self, config: &Config) -> Option<InstanceStatus> {
        let state = match &*self.phase.borrow() {
            Phase::Starting => "starting",
            Phase::Running => "running",
            Phase::Stopping => "stopping",
            Phase::Stopped(_) => return None,
        };
        let ttl = config.model_ttl(&self.model_id);
        let activity = self.activity.lock().unwrap();
        let remaining = Duration::from_secs(ttl).saturating_sub(if activity.requests == 0 {
            activity.last_active_at.elapsed()
        } else {
            Duration::ZERO
        });
        Some(InstanceStatus {
            model_id: self.model_id.clone(),
            alias: self.alias.clone(),
            port: self.port,
            pid: self.pid,
            state,
            rss_mb: 0.0,
            idle_ttl_seconds: ttl,
            idle_remaining_seconds: (ttl > 0 && state == "running")
                .then_some(remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0)),
            enable_thinking: config.preset(&self.model_id).enable_thinking,
            context_length: self.context_length.load(Ordering::Relaxed),
            active_requests: activity.requests,
        })
    }
}

impl LlamaManager {
    pub fn new(config: Config) -> Result<Self, reqwest::Error> {
        Ok(Self {
            running_ports: RunningPorts {
                proxy_port: config.proxy_port,
                llama_port: config.llama_port,
            },
            runtime: Arc::new(Mutex::new(Runtime {
                config,
                instances: HashMap::new(),
                pending_restarts: HashMap::new(),
                shutting_down: false,
            })),
            logs: new_log(),
            metrics: Arc::new(StdMutex::new(Metrics {
                system: System::new(),
                sample: None,
            })),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(3))
                .build()?,
            external_client: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::limited(3))
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(10))
                .build()?,
            lan_probes: crate::lan::LanProbes::default(),
            lan_control: Arc::new(StdMutex::new(None)),
            alerts: broadcast::channel(32).0,
            mcp: crate::mcp::McpManager::default(),
            desktop: crate::desktop::Desktop::default(),
            agent_steps: broadcast::channel(64).0,
        })
    }

    pub fn subscribe_alerts(&self) -> broadcast::Receiver<InstanceAlert> {
        self.alerts.subscribe()
    }

    pub async fn get_config(&self) -> Config {
        self.runtime.lock().await.config.clone()
    }

    pub async fn mcp_server(&self, id: &str) -> Option<crate::config::McpServerConfig> {
        self.runtime.lock().await.config.mcp_servers.iter().find(|server| server.id == id).cloned()
    }

    pub async fn update_config<F>(&self, update: F) -> Result<Config, String>
    where
        F: FnOnce(&mut Config) + Send + 'static,
    {
        let manager = self.clone();
        tokio::spawn(async move {
            let mut runtime = manager.runtime.lock().await;
            runtime.check_open()?;
            let previous_lan = runtime.config.lan_access;
            let mut config = runtime.config.clone();
            update(&mut config);
            config.validate()?;
            let lan_changed = config.lan_access != previous_lan;
            if lan_changed {
                manager.rebind_gateway(config.lan_access).await?;
            }
            if let Err(err) = config.save() {
                if lan_changed {
                    manager.rebind_gateway(previous_lan).await?;
                }
                return Err(err);
            }
            manager.lan_probes.retain_configured(&config.remote_nodes);
            runtime.config = config.clone();
            Ok(config)
        })
        .await
        .map_err(|err| err.to_string())?
    }

    async fn rebind_gateway(&self, lan: bool) -> Result<(), String> {
        let control = self
            .lan_control
            .lock()
            .unwrap()
            .clone()
            .ok_or("网关正在初始化，请稍后重试")?;
        let (result, reply) = tokio::sync::oneshot::channel();
        control
            .send(crate::proxy::LanChange { lan, result })
            .await
            .map_err(|_| "本地网关未运行".to_owned())?;
        reply.await.map_err(|_| "本地网关已停止".to_owned())?
    }

    pub async fn list_models(&self) -> Result<Vec<ModelInfo>, String> {
        let config = self.get_config().await;
        tokio::task::spawn_blocking(move || scan_models(&config))
            .await
            .map_err(|err| err.to_string())
    }

    pub async fn model_port(&self, model_id: &str) -> u16 {
        self.runtime
            .lock()
            .await
            .instances
            .get(model_id)
            .filter(|model| !matches!(&*model.phase.borrow(), Phase::Stopped(_)))
            .map_or(self.running_ports.llama_port, |model| model.port)
    }

    pub async fn logs(&self, model_id: Option<&str>) -> Vec<String> {
        let log = if let Some(id) = model_id {
            self.runtime
                .lock()
                .await
                .instances
                .get(id)
                .map(|model| model.logs.clone())
        } else {
            Some(self.logs.clone())
        };
        log.map(|lines| lines.lock().unwrap().iter().cloned().collect())
            .unwrap_or_default()
    }

    pub async fn clear_logs(&self) {
        self.logs.lock().unwrap().clear();
        for instance in self.runtime.lock().await.instances.values() {
            instance.logs.lock().unwrap().clear();
        }
    }

    pub async fn ensure_running(
        &self,
        requested_model: Option<&str>,
    ) -> Result<RequestLease, String> {
        self.ensure_running_with_force(requested_model, false)
            .await
            .map_err(|err| err.to_string())
    }

    pub async fn ensure_running_with_force(
        &self,
        requested_model: Option<&str>,
        force: bool,
    ) -> Result<RequestLease, StartError> {
        loop {
            let mut runtime = self.runtime.lock().await;
            runtime.check_open()?;
            runtime.reap();
            let model_id = requested_model
                .unwrap_or(&runtime.config.active_model)
                .to_owned();
            let instance = match runtime.instances.get(&model_id) {
                Some(instance) => instance.clone(),
                None => {
                    runtime.pending_restarts.remove(&model_id);
                    self.start(&mut runtime, &model_id, 0, force).await?
                }
            };
            if matches!(&*instance.phase.borrow(), Phase::Stopping) {
                drop(runtime);
                instance.wait_stopped().await;
                continue;
            }
            let lease = RequestLease::new(instance);
            drop(runtime);
            lease.instance.ready().await?;
            return Ok(lease);
        }
    }

    async fn start(
        &self,
        runtime: &mut Runtime,
        model_id: &str,
        restart_attempt: u8,
        force: bool,
    ) -> Result<Arc<ModelInstance>, StartError> {
        let config = &runtime.config;
        let model = config.resolve_model(model_id)?;
        let preset = config.preset(model_id);
        if let Some(projector) = preset.projector() {
            if !projector.is_absolute() || !projector.is_file() {
                return Err("mmproj 必须指向现有的 GGUF 投影文件（绝对路径）"
                    .to_owned()
                    .into());
            }
        }
        let details = {
            let config = config.clone();
            let path = model_id.to_owned();
            tokio::task::spawn_blocking(move || crate::gguf::inspect(&config, &path))
                .await
                .map_err(|err| err.to_string())??
        };
        let estimate = details.estimated_memory_gb * 1e9;
        if !force {
            self.check_memory(runtime, &details).await?;
        }
        let port = self.available_port(runtime)?;
        fs::create_dir_all(&config.logs_dir)
            .await
            .map_err(|err| err.to_string())?;
        let logfile = OpenOptions::new()
            .create(true)
            .append(true)
            .open(config.logs_dir.join("llama-server.log"))
            .await
            .map_err(|err| format!("无法打开 llama-server.log：{err}"))?;

        let mlock = preset.mlock && config.model_ttl(model_id) == 0;
        let args = if mlock {
            let config = config.clone();
            let model_id = model_id.to_owned();
            tokio::task::spawn_blocking(move || config.llama_args(&model_id, &model, port))
                .await
                .map_err(|err| err.to_string())?
        } else {
            config.llama_args(model_id, &model, port)
        };
        let mut child = Command::new(&config.llama_binary)
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .map_err(|err| format!("无法启动 llama-server：{err}"))?;
        let instance = Arc::new(ModelInstance {
            model_id: model_id.to_owned(),
            alias: preset.alias.clone(),
            port,
            pid: child.id().expect("child is running"),
            context_length: AtomicU32::new(preset.context()),
            mlock,
            restart_attempt,
            reserved_bytes: estimate,
            phase: watch::Sender::new(Phase::Starting),
            stop: watch::Sender::new(None),
            activity: StdMutex::new(Activity {
                last_active_at: Instant::now(),
                requests: 0,
            }),
            logs: new_log(),
        });
        let logs = tokio::spawn(capture_logs(
            child.stdout.take().expect("stdout is piped"),
            child.stderr.take().expect("stderr is piped"),
            logfile,
            instance.logs.clone(),
            self.logs.clone(),
            format!("[{} :{}] ", instance.alias, port),
        ));
        runtime
            .instances
            .insert(model_id.to_owned(), instance.clone());
        tokio::spawn(self.clone().monitor(instance.clone(), child, logs));
        Ok(instance)
    }

    fn available_port(&self, runtime: &Runtime) -> Result<u16, String> {
        let start = self.running_ports.llama_port;
        (start..=start.saturating_add(ENGINE_PORT_COUNT - 1))
            .filter(|port| *port != self.running_ports.proxy_port)
            .filter(|port| {
                !runtime
                    .instances
                    .values()
                    .any(|instance| instance.port == *port)
            })
            .find(|port| std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, *port)).is_ok())
            .ok_or_else(|| "推理引擎端口已用完，请先卸载一个实例或释放端口".into())
    }

    async fn check_memory(
        &self,
        runtime: &Runtime,
        details: &crate::gguf::ModelDetails,
    ) -> Result<(), StartError> {
        let pending: f64 = runtime
            .instances
            .values()
            .filter(|model| matches!(&*model.phase.borrow(), Phase::Starting))
            .map(|model| model.reserved_bytes)
            .sum();
        let used = tokio::task::spawn_blocking(active_memory_bytes)
            .await
            .map_err(|err| err.to_string())??;
        let estimated_mib = details.estimated_memory_gb * 1e9 / BYTES_PER_MB;
        let kv_mib = details.estimated_kv_gb.unwrap_or(0.0) * 1e9 / BYTES_PER_MB;
        let planned_mib = (used as f64 + pending) / BYTES_PER_MB + estimated_mib;
        if planned_mib > MEMORY_LIMIT_MB {
            let kv = if details.estimated_kv_gb.is_some() {
                format!("KV 缓存 {:.2} GB", kv_mib / 1024.0)
            } else {
                "KV 缓存未知".to_owned()
            };
            return Err(StartError::MemoryLimit {
                message: format!(
                    "统一内存安全阀拦截。当前活跃 {:.1} GB，新模型预估 {:.1} GB（权重及投影 {:.1} GB，{kv}）。计入正在启动的实例后共 {:.1} GB，超过 56 GB。",
                    used as f64 / BYTES_PER_MB / 1024.0,
                    estimated_mib / 1024.0,
                    (estimated_mib - kv_mib) / 1024.0,
                    planned_mib / 1024.0,
                ),
            });
        }
        Ok(())
    }

    pub async fn switch_model(&self, model_id: String) -> Result<(), String> {
        // Keep the legacy selection used by the menu bar and startup, independently of loaded instances.
        if self.get_config().await.active_model != model_id {
            let selected = model_id.clone();
            self.get_config().await.resolve_model(&selected)?;
            self.update_config(move |config| config.active_model = selected)
                .await?;
        }
        self.ensure_running(Some(&model_id)).await.map(drop)
    }

    pub async fn unload(&self, model_id: &str) {
        let instance = {
            let mut runtime = self.runtime.lock().await;
            runtime.pending_restarts.remove(model_id);
            let instance = runtime.instances.get(model_id).cloned();
            if let Some(model) = &instance {
                model.request_stop("模型已卸载");
            }
            instance
        };
        if let Some(model) = instance {
            model.wait_stopped().await;
        }
    }

    pub async fn reload(&self, model_id: &str) -> Result<(), StartError> {
        self.unload(model_id).await;
        self.ensure_running_with_force(Some(model_id), false)
            .await
            .map(drop)
    }

    pub async fn stop(&self) -> Result<(), String> {
        let id = {
            let mut runtime = self.runtime.lock().await;
            runtime.reap();
            runtime.selected().map(|model| model.model_id.clone())
        };
        if let Some(id) = id {
            self.unload(&id).await;
        }
        Ok(())
    }

    pub async fn unload_all(&self) {
        self.stop_pool(false).await;
    }

    pub async fn shutdown(&self) -> Result<(), String> {
        self.mcp.clear();
        self.stop_pool(true).await;
        Ok(())
    }

    async fn stop_pool(&self, shutdown: bool) {
        let instances = {
            let mut runtime = self.runtime.lock().await;
            runtime.shutting_down |= shutdown;
            runtime.pending_restarts.clear();
            let instances = runtime.instances.values().cloned().collect::<Vec<_>>();
            for model in &instances {
                model.request_stop(if shutdown {
                    "mixAi 正在退出"
                } else {
                    "所有模型已卸载"
                });
            }
            instances
        };
        futures_util::future::join_all(instances.iter().map(|model| model.wait_stopped())).await;
    }

    pub async fn idle_watchdog(self) {
        let mut interval = time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            let mut runtime = self.runtime.lock().await;
            if runtime.shutting_down {
                return;
            }
            runtime.reap();
            for model in runtime.instances.values() {
                let ttl = runtime.config.model_ttl(&model.model_id);
                if ttl == 0 || !matches!(&*model.phase.borrow(), Phase::Running) {
                    continue;
                }
                let expired = {
                    let activity = model.activity.lock().unwrap();
                    activity.requests == 0
                        && activity.last_active_at.elapsed() >= Duration::from_secs(ttl)
                };
                if expired {
                    model.request_stop("实例已达到空闲卸载时间");
                }
            }
        }
    }

    fn monitor(
        self,
        model: Arc<ModelInstance>,
        mut child: Child,
        mut logs: tokio::task::JoinHandle<()>,
    ) -> futures_util::future::BoxFuture<'static, ()> {
        Box::pin(async move {
            let mut stop = model.stop.subscribe();
            let stop_requested = async {
                stop.wait_for(Option::is_some)
                    .await
                    .ok()
                    .and_then(|reason| reason.clone())
                    .unwrap_or_else(|| "模型已卸载".into())
            };
            tokio::pin!(stop_requested);
            let mut healthy_since = None;
            let reason = tokio::select! {
                biased;
                reason = &mut stop_requested => reason,
                status = child.wait() => exit_reason(status),
                result = self.await_ready(&model) => match result {
                    Ok(()) => {
                        model.activity.lock().unwrap().last_active_at = Instant::now();
                        model.phase.send_if_modified(|phase| {
                            if matches!(phase, Phase::Starting) {
                                *phase = Phase::Running;
                                true
                            } else {
                                false
                            }
                        });
                        healthy_since = Some(Instant::now());
                        tokio::select! {
                            biased;
                            reason = &mut stop_requested => reason,
                            status = child.wait() => exit_reason(status),
                            reason = self.watch_health(model.port) => reason,
                        }
                    }
                    Err(reason) => reason,
                }
            };
            let requested = model.stop.borrow().is_some();
            if !requested {
                model.phase.send_replace(Phase::Stopping);
            }
            if let Err(err) = terminate(&mut child).await {
                self.record_event(&model, &format!("清理进程失败：{err}"))
                    .await;
            }
            if timeout(Duration::from_secs(1), &mut logs).await.is_err() {
                logs.abort();
            }
            let reason = if !requested && healthy_since.is_none() {
                if model.mlock {
                    format!("{reason}。已启用内存锁定，请尝试关闭 mlock 后再启动。")
                } else if model
                    .logs
                    .lock()
                    .unwrap()
                    .iter()
                    .any(|line| line.contains("cache type") && line.contains("does not divide"))
                {
                    format!("{reason}。当前模型的注意力维度不支持所选 KV Cache 量化，请改用 f16。")
                } else {
                    reason
                }
            } else {
                reason
            };
            let alert = InstanceAlert {
                model_id: model.model_id.clone(),
                alias: model.alias.clone(),
                reason: reason.clone(),
            };
            let failed = !requested && model.stop.borrow().is_none();
            let attempts =
                if healthy_since.is_some_and(|since| since.elapsed() >= Duration::from_secs(60)) {
                    0
                } else {
                    model.restart_attempt
                };
            let schedule = {
                let mut runtime = self.runtime.lock().await;
                model.phase.send_replace(Phase::Stopped(reason.clone()));
                let current = runtime
                    .instances
                    .get(&model.model_id)
                    .is_some_and(|item| Arc::ptr_eq(item, &model));
                if current {
                    runtime.instances.remove(&model.model_id);
                }
                let schedule = current
                    && failed
                    && !runtime.shutting_down
                    && attempts < RESTART_LIMIT
                    && runtime.config.model_ttl(&model.model_id) == 0
                    && runtime.config.preset(&model.model_id).auto_restart;
                if schedule {
                    runtime
                        .pending_restarts
                        .insert(model.model_id.clone(), model.clone());
                }
                schedule
            };
            if failed {
                let _ = self.alerts.send(alert);
                self.record_event(&model, &reason).await;
            }
            if schedule {
                self.record_event(
                    &model,
                    &format!("将在 3 秒后尝试自动恢复 ({}/{RESTART_LIMIT})", attempts + 1),
                )
                .await;
                self.restart_after_delay(&model, attempts + 1).await;
            }
        })
    }

    async fn watch_health(&self, port: u16) -> String {
        let url = format!("http://127.0.0.1:{port}/health");
        let mut interval =
            time::interval_at(time::Instant::now() + HEALTH_INTERVAL, HEALTH_INTERVAL);
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut failures = 0;
        loop {
            interval.tick().await;
            if self
                .client
                .get(&url)
                .timeout(HEALTH_TIMEOUT)
                .send()
                .await
                .is_ok_and(|response| response.status().is_success())
            {
                failures = 0;
            } else {
                failures += 1;
                if failures == 2 {
                    return "连续 2 次健康检查失败，已清理无响应进程".into();
                }
            }
        }
    }

    async fn restart_after_delay(&self, previous: &Arc<ModelInstance>, attempt: u8) {
        time::sleep(RESTART_DELAY).await;
        let id = &previous.model_id;
        let mut runtime = self.runtime.lock().await;
        if !runtime
            .pending_restarts
            .get(id)
            .is_some_and(|item| Arc::ptr_eq(previous, item))
        {
            return;
        }
        runtime.pending_restarts.remove(id);
        if runtime.shutting_down
            || runtime.instances.contains_key(id)
            || runtime.config.model_ttl(id) != 0
            || !runtime.config.preset(id).auto_restart
        {
            return;
        }
        if let Err(err) = self.start(&mut runtime, id, attempt, false).await {
            drop(runtime);
            self.record_event(previous, &format!("自动恢复取消：{err}"))
                .await;
        }
    }

    async fn record_event(&self, model: &ModelInstance, message: &str) {
        let entry = format!("[{} :{}] {message}", model.alias, model.port);
        push_log(&model.logs, message);
        push_log(&self.logs, &entry);
        let path = self.get_config().await.logs_dir.join("llama-server.log");
        if let Ok(mut log) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .await
        {
            let _ = log.write_all(format!("{entry}\n").as_bytes()).await;
        }
    }

    async fn await_ready(&self, model: &ModelInstance) -> Result<(), String> {
        let url = format!("http://127.0.0.1:{}/health", model.port);
        timeout(START_TIMEOUT, async {
            loop {
                if self
                    .client
                    .get(&url)
                    .timeout(Duration::from_secs(1))
                    .send()
                    .await
                    .is_ok_and(|response| response.status().is_success())
                {
                    let props = format!("http://127.0.0.1:{}/props", model.port);
                    if let Ok(response) = self
                        .client
                        .get(props)
                        .timeout(Duration::from_millis(600))
                        .send()
                        .await
                    {
                        if let Ok(props) = response.json::<serde_json::Value>().await {
                            if let Some(context) = props["default_generation_settings"]["n_ctx"]
                                .as_u64()
                                .and_then(|context| u32::try_from(context).ok())
                                .filter(|context| *context > 0)
                            {
                                model.context_length.store(context, Ordering::Relaxed);
                            }
                        }
                    }
                    return;
                }
                time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .map_err(|_| "llama-server 在 120 秒内未就绪，请查看运行日志".into())
    }

    pub async fn status(&self) -> Result<Status, String> {
        let (active_model, active_alias, preferred_ttl, mut instances) = {
            let mut runtime = self.runtime.lock().await;
            runtime.reap();
            let config = &runtime.config;
            let active_model = runtime.selected().map_or_else(
                || config.active_model.clone(),
                |model| model.model_id.clone(),
            );
            let alias = config.preset(&active_model).alias;
            let ttl = config.model_ttl(&active_model);
            let instances = runtime
                .instances
                .values()
                .filter_map(|model| model.status(config))
                .collect::<Vec<_>>();
            (active_model, alias, ttl, instances)
        };
        let metrics = self.metrics.clone();
        tokio::task::spawn_blocking(move || {
            let machine = {
                let mut metrics = metrics.lock().unwrap();
                #[cfg(not(target_os = "macos"))]
                metrics.fill_rss(&mut instances);
                metrics.machine_sample()?
            };
            #[cfg(target_os = "macos")]
            for instance in &mut instances {
                instance.rss_mb = resident_memory_bytes(instance.pid) as f64 / BYTES_PER_MB;
            }
            instances.sort_by_key(|model| model.port);
            let selected = instances.iter().find(|item| item.model_id == active_model);
            // The legacy state enum remains stopped/starting/running for existing LAN clients.
            Ok(Status {
                state: selected.map_or("stopped", |item| {
                    if item.state == "stopping" {
                        "stopped"
                    } else {
                        item.state
                    }
                }),
                active_alias: selected.map_or(active_alias, |item| item.alias.clone()),
                active_model,
                idle_ttl_seconds: preferred_ttl,
                system_cpu_usage_percent: machine.cpu_percent,
                pid: selected.map(|item| item.pid),
                rss_mb: selected.map_or(0.0, |item| item.rss_mb * BYTES_PER_MB / 1e6),
                system_total_memory_mb: machine.total_bytes as f64 / 1e6,
                system_used_memory_mb: machine.used_bytes as f64 / 1e6,
                system_active_memory_mb: machine.active_bytes as f64 / BYTES_PER_MB,
                memory_limit_mb: MEMORY_LIMIT_MB,
                idle_remaining_seconds: selected.and_then(|item| item.idle_remaining_seconds),
                active_requests: instances.iter().map(|item| item.active_requests).sum(),
                instances,
            })
        })
        .await
        .map_err(|err| err.to_string())?
    }
}

impl Runtime {
    fn check_open(&self) -> Result<(), String> {
        if self.shutting_down {
            Err("mixAi 正在退出".into())
        } else {
            Ok(())
        }
    }

    fn reap(&mut self) {
        self.instances
            .retain(|_, model| !matches!(&*model.phase.borrow(), Phase::Stopped(_)));
    }

    fn selected(&self) -> Option<&ModelInstance> {
        self.instances
            .get(&self.config.active_model)
            .or_else(|| self.instances.values().min_by_key(|model| model.port))
            .map(Arc::as_ref)
    }
}

fn exit_reason(status: io::Result<std::process::ExitStatus>) -> String {
    #[cfg(unix)]
    if let Ok(status) = status {
        use std::os::unix::process::ExitStatusExt;
        if status.signal() == Some(libc::SIGKILL) {
            return "进程被 SIGKILL 强制终止，可能触发系统内存上限".into();
        }
    }
    format!(
        "llama-server 意外退出（{}）",
        status.map_or_else(|err| err.to_string(), |status| status.to_string())
    )
}

fn push_log(log: &LogBuffer, entry: &str) {
    let entry = if entry.len() > MAX_LOG_LINE_BYTES {
        let end = entry.floor_char_boundary(MAX_LOG_LINE_BYTES);
        format!("{}…", &entry[..end])
    } else {
        entry.to_owned()
    };
    let mut buffer = log.lock().unwrap();
    if buffer.len() == LOG_CAPACITY {
        buffer.pop_front();
    }
    buffer.push_back(entry);
}

fn new_log() -> LogBuffer {
    Arc::new(StdMutex::new(VecDeque::with_capacity(LOG_CAPACITY)))
}

#[cfg(target_os = "macos")]
fn resident_memory_bytes(pid: u32) -> u64 {
    let mut info: libc::proc_taskinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of_val(&info) as libc::c_int;
    // Query the known child PID directly. sysinfo's process refresh enumerates all PIDs.
    let bytes = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            (&raw mut info).cast(),
            size,
        )
    };
    if bytes == size { info.pti_resident_size } else { 0 }
}

#[cfg(target_os = "macos")]
#[allow(deprecated)]
fn active_memory_bytes() -> Result<u64, String> {
    // Use Mach's active queue rather than all resident anonymous pages. Inactive
    // pages are outside this queue. Deduct purgeable pages from the active share.
    unsafe {
        let mut vm: libc::vm_statistics64 = std::mem::zeroed();
        let mut count =
            (std::mem::size_of_val(&vm) / std::mem::size_of::<libc::integer_t>()) as u32;
        static HOST: std::sync::OnceLock<libc::mach_port_t> = std::sync::OnceLock::new();
        let host = *HOST.get_or_init(|| libc::mach_host_self());
        let result =
            libc::host_statistics64(host, libc::HOST_VM_INFO64, (&raw mut vm).cast(), &mut count);
        if result != libc::KERN_SUCCESS {
            return Err(format!("无法读取 macOS 活跃内存（Mach 错误 {result}）"));
        }
        let pages = u64::from(vm.active_count.saturating_sub(vm.purgeable_count))
            + u64::from(vm.wire_count)
            + u64::from(vm.compressor_page_count);
        let page_size = libc::sysconf(libc::_SC_PAGESIZE);
        if page_size <= 0 {
            return Err("无法读取 macOS 内存页大小".into());
        }
        Ok(pages * page_size as u64)
    }
}

#[cfg(not(target_os = "macos"))]
fn active_memory_bytes() -> Result<u64, String> {
    let mut system = System::new();
    system.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
    Ok(system.used_memory())
}

async fn terminate(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        let pid = child.id().expect("child is still running") as libc::pid_t;
        // A child PID remains reserved until the child is reaped.
        if unsafe { libc::kill(pid, libc::SIGTERM) } == 0
            && timeout(STOP_TIMEOUT, child.wait())
                .await
                .is_ok_and(|result| result.is_ok())
        {
            return Ok(());
        }
    }
    child.kill().await
}

async fn capture_logs(
    stdout: ChildStdout,
    stderr: ChildStderr,
    mut file: File,
    instance: LogBuffer,
    combined: LogBuffer,
    prefix: String,
) {
    let mut stdout = BufReader::new(stdout);
    let mut stderr = BufReader::new(stderr);
    let (mut out_open, mut err_open) = (true, true);
    let (mut out_line, mut err_line) = (Vec::new(), Vec::new());
    let mut disk_available = true;
    while out_open || err_open {
        let (result, line, open) = tokio::select! {
            result = stdout.read_until(b'\n', &mut out_line), if out_open => (result, &mut out_line, &mut out_open),
            result = stderr.read_until(b'\n', &mut err_line), if err_open => (result, &mut err_line, &mut err_open),
        };
        match result {
            Ok(0) => *open = false,
            Err(err) => {
                eprintln!("Cannot read llama-server logs: {err}");
                *open = false;
            }
            Ok(_) => {
                if !line.ends_with(b"\n") {
                    line.push(b'\n');
                }
                let text = String::from_utf8_lossy(line);
                let text = text.trim_end_matches(['\r', '\n']);
                let tagged = format!("{prefix}{text}");
                push_log(&instance, &text);
                push_log(&combined, &tagged);
                if disk_available {
                    let append = async {
                        let disk_line = format!("{tagged}\n");
                        file.write_all(disk_line.as_bytes()).await?;
                        file.flush().await
                    };
                    if let Err(err) = append.await {
                        eprintln!("Cannot append to llama-server.log: {err}");
                        disk_available = false;
                    }
                }
                line.clear();
                if line.capacity() > MAX_LOG_LINE_BYTES * 2 {
                    line.shrink_to(MAX_LOG_LINE_BYTES);
                }
            }
        }
    }
}
