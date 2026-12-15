use crate::models::model_entry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

pub const DEFAULT_CONTEXT_LENGTH: u32 = 32768;
pub const DEFAULT_MAX_TOKENS: u32 = 4096;

const DEFAULT_MODEL: &str = "UD-Q5_K_XL/Qwen4-35B-A3B-UD-Q5_K_XL-00001-of-00002.gguf";

/// 计算设置文件的绝对路径。
/// - macOS：沿用历史约定 `~/workspaces/LocalAI/config/settings.yaml`
/// - Windows：`%LOCALAPPDATA%\mixAi\settings.yaml`
/// - 其他平台：`~/.config/mixAi/settings.yaml`
fn settings_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Users/limeng/workspaces/LocalAI/config/settings.yaml")
    }
    #[cfg(target_os = "windows")]
    {
        settings_dir().join("config").join("settings.yaml")
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        home_dir().join(".config").join("mixAi").join("settings.yaml")
    }
}

/// mixAi 数据根目录（Windows/Linux 用于放配置、日志、技能等）。
/// - macOS：沿用历史约定 `~/workspaces/LocalAI`
/// - Windows：`%LOCALAPPDATA%\mixAi`
/// - 其他平台：`~/.config/mixAi`
fn mixai_root() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/Users/limeng/workspaces/LocalAI")
    }
    #[cfg(target_os = "windows")]
    {
        settings_dir()
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        home_dir().join(".config").join("mixAi")
    }
}

#[cfg(any(target_os = "windows", not(target_os = "macos")))]
fn settings_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                let user = std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("C:\\Users\\Public"));
                user.join("AppData").join("Local")
            })
            .join("mixAi")
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        home_dir().join(".config").join("mixAi")
    }
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// llama-server 可执行文件路径。
/// - macOS：`/opt/homebrew/bin/llama-server`
/// - Windows：设置目录下 `bin\llama-server.exe`
/// - 其他平台：`/usr/local/bin/llama-server`
fn llama_binary_path() -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        PathBuf::from("/opt/homebrew/bin/llama-server")
    }
    #[cfg(target_os = "windows")]
    {
        mixai_root().join("bin").join("llama-server.exe")
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        PathBuf::from("/usr/local/bin/llama-server")
    }
}

fn default_skills_dir() -> Option<String> {
    Some(mixai_root().join("skills").to_string_lossy().into_owned())
}

/// 用量数据库文件路径，见 [`mixai_root`] 的平台约定。
pub fn usage_db_path() -> PathBuf {
    mixai_root().join("data").join("usage.db")
}

pub const SEARCH_SCHEMA_VERSION: u32 = 1;
pub const DEFAULT_JINA_PREFIX: &str = "https://r.jina.ai/";
pub const ENGINE_TYPES: &[&str] = &["http_json", "builtin_bing_cn", "builtin_ddg"];
pub const PROXY_MODES: &[&str] = &["system", "direct"];

/// 声明式 HTTP JSON 搜索请求模板：`GET` 使用 `query_params`，`POST` 使用 `body`；
/// 字符串值中的 `{{query}}` / `{{limit}}` / `{{api_key}}` 会在执行时替换。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct HttpRequestTemplate {
    pub method: String,
    pub url: String,
    pub query_params: BTreeMap<String, serde_json::Value>,
    pub headers: BTreeMap<String, String>,
    pub body: serde_json::Value,
}

/// 响应字段点路径映射（与 EVA-Pet 互通）：`items` 为结果数组路径，其余为单条结果内部路径。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ResponseMap {
    pub items: String,
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub fallback_snippet: String,
    pub published_at: String,
}

/// 统一搜索引擎注册表条目。`type` 取值：`http_json`（通用声明式）/ `builtin_bing_cn` / `builtin_ddg`。
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct SearchEngineEntry {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub engine_type: String,
    pub builtin: bool,
    pub enabled: bool,
    pub priority: u32,
    pub proxy_mode: String,
    pub timeout_ms: u64,
    pub api_key: String,
    pub requires_key: bool,
    pub request: HttpRequestTemplate,
    pub response_map: ResponseMap,
}

impl Default for SearchEngineEntry {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            engine_type: "http_json".into(),
            builtin: false,
            enabled: true,
            priority: 10,
            proxy_mode: "system".into(),
            timeout_ms: 0,
            api_key: String::new(),
            requires_key: false,
            request: HttpRequestTemplate::default(),
            response_map: ResponseMap::default(),
        }
    }
}

impl SearchEngineEntry {
    fn http_json(id: &str, name: &str, priority: u32, proxy_mode: &str, requires_key: bool, enabled: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            engine_type: "http_json".into(),
            builtin: true,
            enabled,
            priority,
            proxy_mode: proxy_mode.into(),
            timeout_ms: 0,
            api_key: String::new(),
            requires_key,
            request: HttpRequestTemplate {
                method: "POST".into(),
                url: String::new(),
                ..Default::default()
            },
            response_map: ResponseMap::default(),
        }
    }

    fn builtin_type(id: &str, name: &str, engine_type: &str, priority: u32, proxy_mode: &str, enabled: bool) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            engine_type: engine_type.into(),
            builtin: true,
            enabled,
            priority,
            proxy_mode: proxy_mode.into(),
            ..Default::default()
        }
    }

    pub fn ready(&self) -> bool {
        self.enabled
            && (!self.requires_key || !self.api_key.trim().is_empty())
            && (self.engine_type != "http_json" || !self.request.url.trim().is_empty())
    }
}

/// 内置默认预设：换机/新装开箱自带，支持编辑、克隆、启停与调序。
/// 免 Key 的 bing_cn 默认启用兜底，需要 Key 的 http_json 引擎配置 Key 后自动进入降级链。
pub fn builtin_engines() -> Vec<SearchEngineEntry> {
    let mut langsearch = SearchEngineEntry::http_json("langsearch", "LangSearch（每日免费）", 1, "system", true, true);
    langsearch.request.url = "https://api.langsearch.com/v1/web-search".into();
    langsearch.request.headers = BTreeMap::from([
        ("Authorization".into(), "Bearer {{api_key}}".into()),
        ("Content-Type".into(), "application/json".into()),
    ]);
    langsearch.request.body = serde_json::json!({
        "query": "{{query}}", "count": "{{limit}}", "summary": true, "freshness": "noLimit"
    });
    langsearch.response_map = ResponseMap {
        items: "data.webPages.value".into(),
        title: "name".into(),
        url: "url".into(),
        snippet: "summary".into(),
        fallback_snippet: "snippet".into(),
        published_at: "datePublished".into(),
    };

    let mut exa = SearchEngineEntry::http_json("exa", "Exa（每月免费额度）", 2, "system", true, true);
    exa.request.url = "https://api.exa.ai/search".into();
    exa.request.headers = BTreeMap::from([
        ("x-api-key".into(), "{{api_key}}".into()),
        ("Content-Type".into(), "application/json".into()),
    ]);
    exa.request.body = serde_json::json!({
        "query": "{{query}}", "numResults": "{{limit}}",
        "contents": {"text": true, "highlights": true}
    });
    exa.response_map = ResponseMap {
        items: "results".into(),
        title: "title".into(),
        url: "url".into(),
        snippet: "highlights".into(),
        fallback_snippet: "text".into(),
        published_at: "publishedDate".into(),
    };

    let mut tavily = SearchEngineEntry::http_json("tavily", "Tavily（每月免费额度）", 3, "system", true, true);
    tavily.request.url = "https://api.tavily.com/search".into();
    tavily.request.headers = BTreeMap::from([
        ("Authorization".into(), "Bearer {{api_key}}".into()),
        ("Content-Type".into(), "application/json".into()),
    ]);
    tavily.request.body = serde_json::json!({
        "query": "{{query}}", "search_depth": "advanced", "max_results": "{{limit}}"
    });
    tavily.response_map = ResponseMap {
        items: "results".into(),
        title: "title".into(),
        url: "url".into(),
        snippet: "content".into(),
        fallback_snippet: String::new(),
        published_at: "published_date".into(),
    };

    let mut bocha = SearchEngineEntry::http_json("bocha", "博查", 4, "direct", true, true);
    bocha.request.url = "https://api.bochaai.com/v1/web-search".into();
    bocha.request.headers = BTreeMap::from([
        ("Authorization".into(), "Bearer {{api_key}}".into()),
        ("Content-Type".into(), "application/json".into()),
    ]);
    bocha.request.body = serde_json::json!({
        "query": "{{query}}", "count": "{{limit}}", "summary": true
    });
    bocha.response_map = ResponseMap {
        items: "data.webPages.value".into(),
        title: "name".into(),
        url: "url".into(),
        snippet: "summary".into(),
        fallback_snippet: "snippet".into(),
        published_at: "datePublished".into(),
    };

    let mut searxng = SearchEngineEntry::http_json("searxng", "SearXNG（自建，可内网）", 5, "direct", false, false);
    searxng.request.method = "GET".into();
    searxng.request.query_params = BTreeMap::from([
        ("q".into(), serde_json::json!("{{query}}")),
        ("format".into(), serde_json::json!("json")),
    ]);
    searxng.response_map = ResponseMap {
        items: "results".into(),
        title: "title".into(),
        url: "url".into(),
        snippet: "content".into(),
        fallback_snippet: "snippet".into(),
        published_at: "publishedDate".into(),
    };

    let ddg = SearchEngineEntry::builtin_type("duckduckgo", "DuckDuckGo（免 Key）", "builtin_ddg", 6, "system", false);
    let bing = SearchEngineEntry::builtin_type("bing_cn", "必应中国（免 Key 兜底）", "builtin_bing_cn", 7, "direct", true);

    vec![langsearch, exa, tavily, bocha, searxng, ddg, bing]
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct WebSearchConfig {
    pub schema_version: u32,
    pub enabled: bool,
    pub proxy_url: String,
    pub timeout_ms: u64,
    pub jina_reader_enabled: bool,
    pub jina_reader_prefix: String,
    pub engines: Vec<SearchEngineEntry>,
    // ---- v0 旧字段：仅供启动期自动迁移读取，不再写回配置文件 ----
    #[serde(skip_serializing)]
    pub provider: String,
    #[serde(skip_serializing)]
    pub api_key: Option<String>,
    #[serde(skip_serializing)]
    pub fallback_providers: Vec<String>,
    #[serde(skip_serializing)]
    pub searxng_url: String,
}

impl Default for WebSearchConfig {
    fn default() -> Self {
        Self {
            schema_version: SEARCH_SCHEMA_VERSION,
            enabled: true,
            proxy_url: String::new(),
            timeout_ms: 10_000,
            jina_reader_enabled: true,
            jina_reader_prefix: DEFAULT_JINA_PREFIX.into(),
            engines: builtin_engines(),
            provider: "bing_cn".into(),
            api_key: None,
            fallback_providers: vec!["searxng".into(), "duckduckgo".into()],
            searxng_url: String::new(),
        }
    }
}

impl WebSearchConfig {
    pub fn validate(&self) -> Result<(), String> {
        if self.timeout_ms < 1000 || self.timeout_ms > 60_000 {
            return Err("搜索超时须在 1000–60000 毫秒之间".into());
        }
        let proxy = self.proxy_url.trim();
        if !proxy.is_empty() {
            let url = reqwest::Url::parse(proxy).map_err(|_| "代理地址无效".to_string())?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err("代理地址必须为 HTTP(S) URL".into());
            }
        }
        let prefix = self.jina_reader_prefix.trim();
        if !prefix.is_empty() {
            let url = reqwest::Url::parse(prefix).map_err(|_| "Jina Reader 前缀无效".to_string())?;
            if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
                return Err("Jina Reader 前缀必须为 HTTP(S) URL".into());
            }
        }
        if self.engines.len() > 32 {
            return Err("搜索引擎数量不能超过 32".into());
        }
        let mut ids = std::collections::HashSet::new();
        for engine in &self.engines {
            if engine.id.is_empty()
                || !engine
                    .id
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
                || !ids.insert(engine.id.clone())
            {
                return Err(format!("搜索引擎 ID 无效或重复：{}", engine.id));
            }
            if engine.name.trim().is_empty() {
                return Err(format!("搜索引擎 {} 缺少名称", engine.id));
            }
            if !ENGINE_TYPES.contains(&engine.engine_type.as_str()) {
                return Err(format!("搜索引擎 {} 类型无效", engine.id));
            }
            if !PROXY_MODES.contains(&engine.proxy_mode.as_str()) {
                return Err(format!("搜索引擎 {} 代理模式无效", engine.id));
            }
            if engine.timeout_ms != 0 && (engine.timeout_ms < 1000 || engine.timeout_ms > 60_000) {
                return Err(format!("搜索引擎 {} 超时须为 0（跟随全局）或 1000–60000 毫秒", engine.id));
            }
            if engine.priority == 0 {
                return Err(format!("搜索引擎 {} 优先级必须大于 0", engine.id));
            }
            if engine.engine_type != "http_json" {
                continue;
            }
            let url = engine.request.url.trim();
            if !url.is_empty() {
                let parsed = reqwest::Url::parse(url).map_err(|_| format!("搜索引擎 {} 的 URL 无效", engine.id))?;
                if !matches!(parsed.scheme(), "http" | "https")
                    || parsed.host_str().is_none()
                    || !parsed.username().is_empty()
                    || parsed.password().is_some()
                {
                    return Err(format!("搜索引擎 {} 的 URL 必须为无凭据的 HTTP(S) 地址", engine.id));
                }
            }
            let method = engine.request.method.to_ascii_uppercase();
            if !matches!(method.as_str(), "GET" | "POST") {
                return Err(format!("搜索引擎 {} 仅支持 GET / POST", engine.id));
            }
        }
        Ok(())
    }
}

/// 启动期迁移：`engines` 为空（v0 旧配置）时，按旧 `provider` / `fallback_providers` /
/// `api_key` / `searxng_url` 重建引擎链——主源置为优先级 1，备源依次，其余预设保持默认。
pub fn migrate_web_search(config: &mut WebSearchConfig) {
    config.schema_version = SEARCH_SCHEMA_VERSION;
    if !config.engines.is_empty() {
        return;
    }
    let provider = config.provider.trim().to_owned();
    let legacy_key = config.api_key.clone().unwrap_or_default();
    let searxng_base = config.searxng_url.trim().trim_end_matches('/').to_owned();
    let legacy_chain = std::iter::once(provider.clone())
        .chain(config.fallback_providers.iter().cloned())
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    let mut engines = builtin_engines();
    let mut next_priority = 1usize;
    for legacy in &legacy_chain {
        let matched = engines.iter_mut().find(|engine| match legacy.as_str() {
            "duckduckgo" => engine.engine_type == "builtin_ddg",
            "bing_cn" => engine.engine_type == "builtin_bing_cn",
            other => engine.id == other && engine.engine_type == "http_json",
        });
        let Some(engine) = matched else { continue };
        engine.enabled = true;
        engine.priority = next_priority as u32;
        next_priority += 1;
        if engine.requires_key && !legacy_key.is_empty() {
            engine.api_key = legacy_key.clone();
        }
        if engine.id == "searxng" && !searxng_base.is_empty() {
            engine.request.url = format!("{searxng_base}/search");
        }
    }
    for engine in engines.iter_mut() {
        if !legacy_chain.contains(&engine.id) && engine.engine_type != "builtin_bing_cn" && engine.engine_type != "builtin_ddg" {
            engine.enabled = false;
        }
    }
    config.engines = engines;
}

#[derive(Clone, Default, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct McpServerConfig {
    pub id: String,
    pub name: String,
    pub enabled: bool,
    pub transport: String,
    pub command: Option<String>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub url: Option<String>,
    pub headers: BTreeMap<String, String>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct AgentConfig {
    pub max_steps: u32,
}

impl Default for AgentConfig {
    fn default() -> Self {
        Self { max_steps: 8 }
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    pub llama_binary: PathBuf,
    pub models_dir: PathBuf,
    #[serde(default)]
    pub model_dirs: Vec<String>,
    pub logs_dir: PathBuf,
    pub proxy_port: u16,
    pub llama_port: u16,
    #[serde(default)]
    pub lan_access: bool,
    #[serde(default)]
    pub lan_api_key: Option<String>,
    pub idle_ttl_seconds: u64,
    pub auto_load_on_startup: bool,
    pub active_model: String,
    pub presets: BTreeMap<String, ModelPreset>,
    pub remote_nodes: Vec<RemoteNode>,
    pub cloud_providers: Vec<CloudProvider>,
    #[serde(default = "default_skills_dir")]
    pub skills_dir: Option<String>,
    #[serde(default)]
    pub active_skills: Vec<String>,
    #[serde(default)]
    pub web_search: WebSearchConfig,
    #[serde(default)]
    pub mcp_servers: Vec<McpServerConfig>,
    #[serde(default)]
    pub agent: AgentConfig,
    #[serde(default)]
    pub local_services: Vec<LocalService>,
    #[serde(default)]
    pub model_overrides: BTreeMap<String, ModelOverride>,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct RemoteNode {
    pub id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub no_auto_v1: bool,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub admin_token: String,
    #[serde(default)]
    pub enabled: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub struct CloudProvider {
    pub id: String,
    pub name: String,
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default)]
    pub models: Vec<String>,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub protocol: Protocol,
    #[serde(default)]
    pub preset_id: Option<String>,
    #[serde(default)]
    pub quota_endpoint: Option<String>,
    #[serde(default)]
    pub monthly_token_limit: Option<u64>,
    #[serde(default)]
    pub daily_request_limit: Option<u64>,
}

#[derive(Clone, Copy, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Protocol {
    #[default]
    Openai,
    Anthropic,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct LocalService {
    #[serde(default)]
    pub port: u16,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct ModelOverride {
    #[serde(default)]
    pub alias: String,
    #[serde(default)]
    pub context_length: Option<u32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub enable_thinking: Option<bool>,
    #[serde(default)]
    pub cache_type_k: Option<String>,
    #[serde(default)]
    pub cache_type_v: Option<String>,
    #[serde(default)]
    pub flash_attn: Option<bool>,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub mmproj_path: Option<String>,
    #[serde(default = "enabled_by_default")]
    pub enabled: bool,
}

fn enabled_by_default() -> bool {
    true
}

impl Default for ModelOverride {
    fn default() -> Self {
        Self {
            alias: String::new(),
            context_length: None,
            max_tokens: None,
            enable_thinking: None,
            cache_type_k: None,
            cache_type_v: None,
            flash_attn: None,
            vision: false,
            mmproj_path: None,
            enabled: true,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ModelPreset {
    pub alias: String,
    pub ngl: u32,
    pub ctx_size: u32,
    pub parallel: u32,
    #[serde(default)]
    pub flash_attn: Option<bool>,
    pub ctk: String,
    pub ctv: String,
    pub jinja: bool,
    #[serde(default)]
    pub context_length: Option<u32>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub cache_type_k: Option<String>,
    #[serde(default)]
    pub cache_type_v: Option<String>,
    #[serde(default = "enabled_by_default")]
    pub enable_thinking: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub mmproj_path: Option<String>,
    #[serde(default)]
    pub idle_ttl_seconds: Option<u64>,
    #[serde(default)]
    pub mlock: bool,
    #[serde(default)]
    pub auto_restart: bool,
}

impl Default for Config {
    fn default() -> Self {
        let root = mixai_root();
        let proxy_port = 18080;
        let llama_binary = llama_binary_path();
        Self {
            llama_binary,
            models_dir: root.join("models"),
            model_dirs: vec![root.join("models").to_string_lossy().into_owned()],
            logs_dir: root.join("logs"),
            proxy_port,
            llama_port: 18081,
            lan_access: false,
            lan_api_key: None,
            idle_ttl_seconds: 600,
            auto_load_on_startup: false,
            active_model: DEFAULT_MODEL.to_owned(),
            presets: BTreeMap::from([(
                DEFAULT_MODEL.to_owned(),
                ModelPreset {
                    alias: "qwen4-35b-q5".to_owned(),
                    ..ModelPreset::default()
                },
            )]),
            remote_nodes: vec![RemoteNode {
                id: "win11-12400t".into(),
                name: "Win11-12400T".into(),
                base_url: format!("http://192.168.50.17:{proxy_port}"),
                no_auto_v1: false,
                api_key: String::new(),
                admin_token: String::new(),
                enabled: false,
            }],
            cloud_providers: Vec::new(),
            skills_dir: default_skills_dir(),
            active_skills: Vec::new(),
            web_search: WebSearchConfig::default(),
            mcp_servers: Vec::new(),
            agent: AgentConfig::default(),
            local_services: Vec::new(),
            model_overrides: BTreeMap::new(),
        }
    }
}

impl Default for ModelPreset {
    fn default() -> Self {
        Self {
            alias: String::new(),
            ngl: 99,
            ctx_size: DEFAULT_CONTEXT_LENGTH,
            parallel: 1,
            flash_attn: None,
            ctk: "q8_0".to_owned(),
            ctv: "q8_0".to_owned(),
            jinja: true,
            context_length: None,
            max_tokens: None,
            cache_type_k: None,
            cache_type_v: None,
            enable_thinking: true,
            vision: false,
            mmproj_path: None,
            idle_ttl_seconds: None,
            mlock: false,
            auto_restart: false,
        }
    }
}

impl Config {
    pub fn load_or_create() -> Result<Self, String> {
        let settings_path = settings_path();
        let config: Self = match fs::read_to_string(&settings_path) {
            Ok(contents) => {
                let document: serde_yaml::Value =
                    serde_yaml::from_str(&contents).map_err(|err| err.to_string())?;
                let needs_migration = [
                    "remote_nodes",
                    "cloud_providers",
                    "auto_load_on_startup",
                    "model_dirs",
                    "local_services",
                    "model_overrides",
                ]
                .into_iter()
                .any(|key| document.get(key).is_none())
                    || document
                        .get("web_search")
                        .and_then(|item| item.get("engines"))
                        .is_none();
                let legacy_dirs = document.get("model_dirs").is_none();
                // v0 旧配置没有 engines 键：容器级 serde default 会先填入内置预设，需清空后再按旧字段迁移。
                let legacy_search = document
                    .get("web_search")
                    .is_some_and(|item| item.get("engines").is_none());
                let mut config: Self =
                    serde_yaml::from_value(document).map_err(|err| err.to_string())?;
                if legacy_dirs {
                    config.model_dirs = vec![config.models_dir.to_string_lossy().into_owned()];
                }
                if legacy_search {
                    config.web_search.engines.clear();
                }
                migrate_web_search(&mut config.web_search);
                if needs_migration {
                    config.save()?;
                }
                config
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                let config = Self::default();
                config.save()?;
                config
            }
            Err(err) => return Err(format!("Cannot read {}: {err}", settings_path.display())),
        };
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self) -> Result<(), String> {
        self.validate()?;
        let settings_path = settings_path();
        let path = &settings_path;
        let directory = path.parent().expect("settings path is absolute");
        let contents = serde_yaml::to_string(self).map_err(|err| err.to_string())?;
        let write = || -> io::Result<()> {
            fs::create_dir_all(directory)?;
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            file.write_all(contents.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist(path)?;
            Ok(())
        };
        write().map_err(|err| format!("Cannot write {}: {err}", settings_path.display()))
    }

    pub fn validate(&self) -> Result<(), String> {
        self.web_search.validate()?;
        if self.proxy_port == 0 || self.llama_port == 0 || self.proxy_port == self.llama_port {
            return Err("Proxy and llama ports must be distinct and nonzero".to_owned());
        }
        if ![&self.llama_binary, &self.models_dir, &self.logs_dir]
            .into_iter()
            .all(|path| path.is_absolute())
        {
            return Err("llama_binary, models_dir and logs_dir must be absolute paths".to_owned());
        }
        if self
            .model_dirs
            .iter()
            .any(|dir| !Path::new(dir).is_absolute())
        {
            return Err("模型目录必须为绝对路径".into());
        }
        if self.lan_api_key.as_ref().is_some_and(|value| {
            value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_graphic())
        }) {
            return Err("局域网密钥只能包含非空白 ASCII 字符".into());
        }
        for (key, item) in &self.model_overrides {
            if key.is_empty()
                || item.alias.trim() != item.alias
                || item
                    .alias
                    .chars()
                    .any(|c| c.is_whitespace() || c.is_control() || c == '/' || c == ',')
                || item.context_length == Some(0)
                || item.max_tokens == Some(0)
                || !valid_cache(&item.cache_type_k)
                || !valid_cache(&item.cache_type_v)
            {
                return Err(format!("模型配置无效：{key}"));
            }
        }
        let mut service_ports = std::collections::HashSet::new();
        for service in &self.local_services {
            if service.port == 0 || !service_ports.insert(service.port) {
                return Err("本机服务端口无效或重复".into());
            }
        }
        model_entry(&self.active_model)?;
        for (path, preset) in &self.presets {
            model_entry(path)?;
            if preset.alias.contains(['/', '\\', ',', '\n', '\r', '\0'])
                || preset.alias == "."
                || preset.alias == ".."
                || preset.ctx_size == 0
                || preset.context_length == Some(0)
                || preset.max_tokens == Some(0)
                || preset.parallel == 0
                || !valid_cache(&preset.cache_type_k)
                || !valid_cache(&preset.cache_type_v)
            {
                return Err(format!("Invalid model alias for {path}"));
            }
        }
        validate_sources(
            self.remote_nodes
                .iter()
                .map(|item| (&item.id, &item.name, &item.base_url)),
            |base| crate::lan::normalize_lan_urls(base).map(drop),
        )?;
        validate_sources(
            self.cloud_providers
                .iter()
                .map(|item| (&item.id, &item.name, &item.base_url)),
            |base| upstream_url(base).map(drop),
        )?;
        for provider in &self.cloud_providers {
            if provider.daily_request_limit == Some(0) || provider.monthly_token_limit == Some(0) {
                return Err(format!("预算上限必须大于 0（{}）", provider.name));
            }
            let mut models = std::collections::HashSet::new();
            if provider
                .models
                .iter()
                .any(|model| model.is_empty() || model.trim() != model || !models.insert(model))
            {
                return Err(format!("模型列表包含空白或重复名称（{}）", provider.name));
            }
        }
        Ok(())
    }

    pub fn preset(&self, relative_path: &str) -> ModelPreset {
        let mut preset = self.presets.get(relative_path).cloned().unwrap_or_default();
        if preset.alias.trim().is_empty() {
            let stem = Path::new(relative_path)
                .file_stem()
                .and_then(|name| name.to_str())
                .unwrap_or("model");
            let name = crate::models::split_shard(stem).map_or(stem, |(base, _, _)| base);
            preset.alias = name.replace([',', '\\', '\r', '\n'], "_");
        }
        if let Some(item) = self.model_overrides.get(&format!("local/{relative_path}")) {
            preset.context_length = preset.context_length.or(item.context_length);
            preset.max_tokens = preset.max_tokens.or(item.max_tokens);
        }
        preset
    }

    pub fn model_ttl(&self, relative_path: &str) -> u64 {
        self.presets
            .get(relative_path)
            .and_then(|preset| preset.idle_ttl_seconds)
            .unwrap_or(self.idle_ttl_seconds)
    }

    pub fn llama_args(
        &self,
        relative_path: &str,
        model: &Path,
        port: u16,
    ) -> Vec<std::ffi::OsString> {
        let preset = self.preset(relative_path);
        let mut args = vec!["--model".into(), model.as_os_str().to_owned()];
        args.extend(
            [
                "--alias",
                &preset.alias,
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "--n-gpu-layers",
                &preset.ngl.to_string(),
                "--ctx-size",
                &preset.context().to_string(),
                "--parallel",
                &preset.parallel.to_string(),
                "--flash-attn",
                if preset.flash() { "on" } else { "off" },
                "--cache-type-k",
                preset.cache_k(),
                "--cache-type-v",
                preset.cache_v(),
                if preset.jinja {
                    "--jinja"
                } else {
                    "--no-jinja"
                },
            ]
            .into_iter()
            .map(std::ffi::OsString::from),
        );
        if !preset.enable_thinking {
            args.extend(["--reasoning".into(), "off".into()]);
        }
        if preset.mlock && self.model_ttl(relative_path) == 0 {
            let modern = std::process::Command::new(&self.llama_binary)
                .arg("--help")
                .output()
                .is_ok_and(|help| {
                    [&help.stdout, &help.stderr]
                        .iter()
                        .any(|output| String::from_utf8_lossy(output).contains("--load-mode"))
                });
            if modern {
                args.extend(["--load-mode".into(), "mmap+mlock".into()]);
            } else {
                args.push("--mlock".into());
            }
        }
        if let Some(path) = preset.projector().filter(|path| path.is_file()) {
            args.extend(["--mmproj".into(), path.as_os_str().to_owned()]);
        }
        args
    }

    pub fn preview_command(
        &self,
        relative_path: &str,
        preset: ModelPreset,
        port: u16,
    ) -> Result<String, String> {
        model_entry(relative_path)?;
        let mut draft = self.clone();
        draft.presets.insert(relative_path.to_owned(), preset);
        let model = draft.resolve_model(relative_path)?;
        let quote = |value: &std::ffi::OsStr| -> String {
            let value = value.to_string_lossy();
            if !value.is_empty()
                && value
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_./:".contains(&c))
            {
                value.into_owned()
            } else {
                format!("'{}'", value.replace(char::from(39), "'\"'\"'"))
            }
        };
        let args = draft.llama_args(relative_path, &model, port);
        Ok(std::iter::once(draft.llama_binary.into_os_string())
            .chain(args)
            .map(|arg| quote(&arg))
            .collect::<Vec<_>>()
            .join(" "))
    }

    pub fn resolve_model(&self, path: &str) -> Result<PathBuf, String> {
        crate::models::resolve(self, path)
    }
}

impl ModelPreset {
    pub fn context(&self) -> u32 {
        self.context_length.unwrap_or(self.ctx_size)
    }

    pub fn cache_k(&self) -> &str {
        self.cache_type_k.as_deref().unwrap_or(&self.ctk)
    }

    pub fn cache_v(&self) -> &str {
        self.cache_type_v.as_deref().unwrap_or(&self.ctv)
    }

    fn flash(&self) -> bool {
        self.flash_attn.unwrap_or(true)
            || [self.cache_k(), self.cache_v()]
                .iter()
                .any(|kind| matches!(*kind, "q8_0" | "q4_0"))
    }

    pub fn projector(&self) -> Option<&Path> {
        self.mmproj_path
            .as_deref()
            .filter(|path| !path.is_empty())
            .map(Path::new)
    }
}

fn valid_cache(value: &Option<String>) -> bool {
    value
        .as_deref()
        .is_none_or(|cache| matches!(cache, "q8_0" | "q4_0" | "f16"))
}

pub fn upstream_url(base: &str) -> Result<reqwest::Url, String> {
    let url = reqwest::Url::parse(base).map_err(|_| "Base URL 格式无效".to_owned())?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err("Base URL 必须为 HTTP(S)，且不能包含凭据、查询参数或片段".to_owned());
    }
    Ok(url)
}

fn validate_sources<'a>(
    sources: impl Iterator<Item = (&'a String, &'a String, &'a String)>,
    validate_url: impl Fn(&str) -> Result<(), String>,
) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for (id, name, base) in sources {
        if id.is_empty()
            || !id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            || !ids.insert(id)
        {
            return Err("来源 ID 必须唯一，且只可使用字母、数字、连字符和下划线".to_owned());
        }
        if name.trim().is_empty() {
            return Err("来源名称不能为空".to_owned());
        }
        validate_url(base).map_err(|err| format!("{name}：{err}"))?;
    }
    Ok(())
}
