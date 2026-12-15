use crate::config::{SearchEngineEntry, WebSearchConfig};
use base64::Engine as _;
use futures_util::StreamExt;
use reqwest::{Client, Response, Url};
use scraper::{ElementRef, Html, Selector};
use serde::Serialize;
use serde_json::{json, Value};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

const MAX_BODY: usize = 768 * 1024;
const MAX_TEXT: usize = 8000;
const JINA_TIMEOUT: Duration = Duration::from_secs(5);
const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_CAPACITY: usize = 200;
const PREVIEW_LIMIT: usize = 4096;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const USER_AGENT: &str =
    "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/125.0.0.0 Safari/537.36";

pub const DEFAULT_JINA_PREFIX: &str = crate::config::DEFAULT_JINA_PREFIX;

#[derive(Debug, Serialize, Clone)]
pub struct SearchResult {
    title: String,
    url: String,
    snippet: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    published_at: String,
}

/// 单个引擎的尝试记录，`status` 取值：`ok` / `timeout` / `network` / `auth` / `rate_limited` / `empty` / `skipped`。
#[derive(Debug, Serialize, Clone)]
pub struct SearchAttempt {
    engine_id: String,
    engine_name: String,
    status: &'static str,
    message: String,
    elapsed_ms: u64,
}

/// 整条降级链的执行结果：`engine_id`/`engine_name` 为实际命中的引擎，`degraded` 表示主引擎失败后切换了备源。
#[derive(Debug, Serialize, Clone)]
pub struct SearchReport {
    engine_id: String,
    engine_name: String,
    degraded: bool,
    elapsed_ms: u64,
    cached: bool,
    results: Vec<SearchResult>,
    attempts: Vec<SearchAttempt>,
}

/// 「测试此引擎 / 整链试跑」报告：单引擎测试附带 ≤4KB 的脱敏原始响应片段。
#[derive(Debug, Serialize, Clone)]
pub struct EngineTestReport {
    engine_id: String,
    engine_name: String,
    degraded: bool,
    elapsed_ms: u64,
    results: Vec<SearchResult>,
    attempts: Vec<SearchAttempt>,
    raw_preview: String,
}

#[derive(Debug, Clone)]
enum Failure {
    Timeout(String),
    Network(String),
    Auth(String),
    RateLimited(String),
    Empty(String),
}

impl Failure {
    fn status(&self) -> &'static str {
        match self {
            Self::Timeout(_) => "timeout",
            Self::Network(_) => "network",
            Self::Auth(_) => "auth",
            Self::RateLimited(_) => "rate_limited",
            Self::Empty(_) => "empty",
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Timeout(message)
            | Self::Network(message)
            | Self::Auth(message)
            | Self::RateLimited(message)
            | Self::Empty(message) => message,
        }
    }

    fn search_timeout(message: String) -> Self {
        Self::Timeout(format!("{message}（请求超时）"))
    }
}

fn classify_request_error(error: reqwest::Error) -> Failure {
    let timed_out = error.is_timeout();
    let message = error.without_url().to_string();
    if timed_out || message.to_lowercase().contains("timed out") {
        Failure::search_timeout(message)
    } else {
        Failure::Network(message)
    }
}

fn read_body(response: Response, limit: usize) -> impl Future<Output = Result<(Vec<u8>, bool), Failure>> {
    let status = response.status();
    async move {
        if !status.is_success() {
            let detail = format!("服务返回 HTTP {}", status.as_u16());
            return Err(match status.as_u16() {
                408 | 504 => Failure::search_timeout(detail),
                401 | 403 => Failure::Auth(detail),
                429 => Failure::RateLimited(detail),
                _ => Failure::Network(detail),
            });
        }
        bounded_body(response, limit)
            .await
            .map_err(Failure::Network)
    }
}

// ---------------------------------------------------------------------------
// 配置校验（深度校验在 config.rs 的 WebSearchConfig::validate）
// ---------------------------------------------------------------------------

pub fn checked_config(config: &WebSearchConfig) -> Result<(), String> {
    config.validate()
}

fn engine_timeout(engine: &SearchEngineEntry, config: &WebSearchConfig) -> Duration {
    let ms = if engine.timeout_ms != 0 { engine.timeout_ms } else { config.timeout_ms };
    Duration::from_millis(ms.clamp(1000, 60_000))
}

// ---------------------------------------------------------------------------
// 内存 TTL 缓存（LRU 上限 200 条，TTL 5 分钟）
// ---------------------------------------------------------------------------

struct TtlCache<V> {
    entries: HashMap<String, (Instant, V)>,
    order: VecDeque<String>,
    ttl: Duration,
    capacity: usize,
}

impl<V: Clone> TtlCache<V> {
    fn new(ttl: Duration, capacity: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            ttl,
            capacity: capacity.max(1),
        }
    }

    fn get(&mut self, key: &str) -> Option<V> {
        let (stamp, value) = self.entries.get(key)?;
        if stamp.elapsed() >= self.ttl {
            self.entries.remove(key);
            return None;
        }
        Some(value.clone())
    }

    fn insert(&mut self, key: String, value: V) {
        self.purge();
        if !self.entries.contains_key(&key) {
            self.order.push_back(key.clone());
        }
        self.entries.insert(key, (Instant::now(), value));
        while self.order.len() > self.capacity {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            }
        }
    }

    fn purge(&mut self) {
        self.order.retain(|key| {
            self.entries
                .get(key)
                .is_some_and(|(stamp, _)| stamp.elapsed() < self.ttl)
        });
        self.entries.retain(|_, (stamp, _)| stamp.elapsed() < self.ttl);
    }
}

static SEARCH_CACHE: LazyLock<Mutex<TtlCache<SearchReport>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(CACHE_TTL, CACHE_CAPACITY)));
static FETCH_CACHE: LazyLock<Mutex<TtlCache<Value>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(CACHE_TTL, CACHE_CAPACITY)));
static PROXY_CLIENTS: LazyLock<Mutex<HashMap<String, Client>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn normalize_query(query: &str) -> String {
    query.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

pub fn normalize_cache_url(url: &str) -> Option<String> {
    let mut parsed = Url::parse(url.trim()).ok()?;
    parsed.set_fragment(None);
    if matches!(parsed.scheme(), "http" | "https") {
        if let Some(host) = parsed.host_str() {
            let _ = parsed.set_host(Some(&host.to_lowercase()));
        }
    }
    Some(parsed.to_string())
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9f48_4222_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

/// 引擎请求要素指纹：URL / 方法 / Key 任一变更都会生成新缓存键，避免编辑引擎后命中旧缓存。
fn engine_fingerprint(engine: &SearchEngineEntry) -> u64 {
    fnv1a(format!("{}|{}|{}", engine.request.method, engine.request.url, engine.api_key).as_bytes())
}

// ---------------------------------------------------------------------------
// 代理分流：direct → no_proxy 客户端；system → proxy_url 显式代理，否则跟随系统代理
// ---------------------------------------------------------------------------

fn proxy_client(url: &str) -> Result<Client, String> {
    let mut clients = PROXY_CLIENTS.lock().unwrap();
    if let Some(client) = clients.get(url) {
        return Ok(client.clone());
    }
    if clients.len() > 8 {
        clients.clear();
    }
    let client = Client::builder()
        .redirect(reqwest::redirect::Policy::limited(3))
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .proxy(reqwest::Proxy::all(url).map_err(|error| format!("代理地址无效：{error}"))?)
        .build()
        .map_err(|error| format!("代理客户端构建失败：{error}"))?;
    clients.insert(url.to_owned(), client.clone());
    Ok(client)
}

fn client_for(
    engine: &SearchEngineEntry,
    direct: &Client,
    system: &Client,
    proxy_url: &str,
) -> Result<Client, String> {
    match engine.proxy_mode.as_str() {
        "direct" => Ok(direct.clone()),
        _ => {
            let proxy = proxy_url.trim();
            if proxy.is_empty() {
                Ok(system.clone())
            } else {
                proxy_client(proxy)
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 多源自动降级链
// ---------------------------------------------------------------------------

/// 过滤出可用引擎：已启用且前置条件满足（http_json 需 URL 非空；requires_key 需 Key 非空），按 priority 升序。
/// 被过滤掉的已启用引擎生成 `skipped` 尝试记录，保证「为什么没走到这个源」可查。
fn ready_chain(config: &WebSearchConfig) -> (Vec<SearchEngineEntry>, Vec<SearchAttempt>) {
    let mut engines: Vec<SearchEngineEntry> = config
        .engines
        .iter()
        .filter(|engine| engine.enabled)
        .cloned()
        .collect();
    engines.sort_by_key(|engine| engine.priority);
    let mut chain = Vec::new();
    let mut skipped = Vec::new();
    for engine in engines {
        if engine.ready() {
            chain.push(engine);
        } else {
            let reason = if engine.requires_key && engine.api_key.trim().is_empty() {
                "已启用但未配置 API Key，已跳过"
            } else {
                "已启用但未配置请求 URL，已跳过"
            };
            skipped.push(SearchAttempt {
                engine_id: engine.id.clone(),
                engine_name: engine.name.clone(),
                status: "skipped",
                message: reason.into(),
                elapsed_ms: 0,
            });
        }
    }
    (chain, skipped)
}

/// 按 priority 顺序执行；某引擎超时/网络错/风控/未配置/0 条结果时记录原因并自动切换下一个。
/// 全部失败时返回带类别与各引擎尝试记录的汇总错误。
async fn execute_chain<C, Fut>(
    chain: &[SearchEngineEntry],
    limit: usize,
    mut attempts: Vec<SearchAttempt>,
    mut runner: C,
) -> Result<(String, String, Vec<SearchResult>, Vec<SearchAttempt>), String>
where
    C: FnMut(&SearchEngineEntry, usize) -> Fut,
    Fut: Future<Output = Result<Vec<SearchResult>, Failure>>,
{
    for engine in chain {
        let started = Instant::now();
        let outcome = runner(engine, limit).await;
        let elapsed_ms = started.elapsed().as_millis() as u64;
        match outcome {
            Ok(results) if !results.is_empty() => {
                attempts.push(SearchAttempt {
                    engine_id: engine.id.clone(),
                    engine_name: engine.name.clone(),
                    status: "ok",
                    message: format!("返回 {results_len} 条", results_len = results.len()),
                    elapsed_ms,
                });
                return Ok((engine.id.clone(), engine.name.clone(), results, attempts));
            }
            Ok(_) => attempts.push(SearchAttempt {
                engine_id: engine.id.clone(),
                engine_name: engine.name.clone(),
                status: "empty",
                message: "未返回可用的搜索结果".into(),
                elapsed_ms,
            }),
            Err(failure) => attempts.push(SearchAttempt {
                engine_id: engine.id.clone(),
                engine_name: engine.name.clone(),
                status: failure.status(),
                message: failure.message().to_owned(),
                elapsed_ms,
            }),
        }
    }
    let summary = attempts
        .iter()
        .map(|attempt| format!("{}（{}）：{}", attempt.engine_name, attempt.status, attempt.message))
        .collect::<Vec<_>>()
        .join("；");
    Err(format!("全部搜索引擎均失败。{summary}"))
}

pub async fn search(
    direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    query: &str,
    limit: usize,
) -> Result<SearchReport, String> {
    run_chain(direct, system, config, query, limit, true).await
}

async fn run_chain(
    direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    query: &str,
    limit: usize,
    use_cache: bool,
) -> Result<SearchReport, String> {
    checked_config(config)?;
    if !config.enabled {
        return Err("联网搜索已关闭".into());
    }
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 500 {
        return Err("搜索词须为 1–500 字".into());
    }
    let limit = limit.clamp(1, 10);
    let (chain, skipped) = ready_chain(config);
    if chain.is_empty() {
        return Err("没有可用的搜索引擎：请先在搜索引擎配置中启用引擎并补全 API Key / URL".into());
    }
    let cache_key = format!(
        "{}|{limit}|{}",
        normalize_query(query),
        chain.iter().map(|engine| format!("{}:{:x}", engine.id, engine_fingerprint(engine))).collect::<Vec<_>>().join(",")
    );
    if use_cache {
        if let Some(mut report) = SEARCH_CACHE.lock().unwrap().get(&cache_key) {
            report.cached = true;
            return Ok(report);
        }
    }
    let config = config.clone();
    let direct = direct.clone();
    let system = system.clone();
    let query = query.to_owned();
    let started = Instant::now();
    let (engine_id, engine_name, results, attempts) =
        execute_chain(&chain, limit, skipped, |engine, limit| {
            let engine = engine.clone();
            let config = config.clone();
            let direct = direct.clone();
            let system = system.clone();
            let query = query.clone();
            async move { run_engine(&engine, &direct, &system, &config, &query, limit).await }
        })
        .await?;
    let report = SearchReport {
        degraded: engine_id != chain[0].id,
        elapsed_ms: started.elapsed().as_millis() as u64,
        cached: false,
        engine_id,
        engine_name,
        results,
        attempts,
    };
    if use_cache {
        SEARCH_CACHE.lock().unwrap().insert(cache_key, report.clone());
    }
    Ok(report)
}

// ---------------------------------------------------------------------------
// 引擎分发执行
// ---------------------------------------------------------------------------

async fn run_engine(
    engine: &SearchEngineEntry,
    direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchResult>, Failure> {
    let client = client_for(engine, direct, system, &config.proxy_url).map_err(Failure::Network)?;
    let timeout = engine_timeout(engine, config);
    match engine.engine_type.as_str() {
        "http_json" => http_json_search(engine, &client, query, limit, timeout).await.map(|(results, _)| results),
        "builtin_bing_cn" => bing_cn(&client, query, limit, timeout).await,
        "builtin_ddg" => duckduckgo(&client, query, limit, timeout).await,
        other => Err(Failure::Auth(format!("未知引擎类型 {other}"))),
    }
}

// ---------------------------------------------------------------------------
// 通用 http_json 引擎：模板替换 + 请求发送 + 点路径提取
// ---------------------------------------------------------------------------

fn percent_encode_query(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            other => encoded.push_str(&format!("%{other:02X}")),
        }
    }
    encoded
}

fn substitute(template: &str, query: &str, limit: usize, api_key: &str) -> String {
    template
        .replace("{{query}}", query)
        .replace("{{limit}}", &limit.to_string())
        .replace("{{api_key}}", api_key)
}

/// 递归替换 JSON 中的模板变量；字符串值恰好为 `"{{limit}}"` 时保留整数类型。
fn substitute_json(value: &Value, query: &str, limit: usize, api_key: &str) -> Value {
    match value {
        Value::String(text) => {
            if text == "{{limit}}" {
                json!(limit as u64)
            } else if text.contains("{{") {
                json!(substitute(text, query, limit, api_key))
            } else {
                value.clone()
            }
        }
        Value::Array(list) => Value::Array(
            list.iter()
                .map(|item| substitute_json(item, query, limit, api_key))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, item)| (key.clone(), substitute_json(item, query, limit, api_key)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// 点路径提取：段按 `.` 拆分，支持对象键与数组下标（如 `highlights.0`）。
fn dot_path<'a>(value: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return None;
    }
    let mut current = value;
    for segment in path.split('.') {
        current = match current {
            Value::Object(map) => map.get(segment)?,
            Value::Array(list) => list.get(segment.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(current)
}

/// 提取字段文本：字符串原样；数组拼接前几段字符串（适配 highlights 之类）；其余转字符串表示。
fn value_text(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(list)) => list
            .iter()
            .filter_map(Value::as_str)
            .filter(|text| !text.trim().is_empty())
            .take(2)
            .collect::<Vec<_>>()
            .join(" "),
        Some(Value::Number(number)) => number.to_string(),
        Some(Value::Bool(flag)) => flag.to_string(),
        _ => String::new(),
    }
}

fn map_results(items: &[Value], map: &crate::config::ResponseMap, limit: usize) -> Vec<SearchResult> {
    items
        .iter()
        .filter_map(|item| {
            let url = value_text(dot_path(item, &map.url));
            let mut snippet = value_text(dot_path(item, &map.snippet));
            if snippet.trim().is_empty() && !map.fallback_snippet.is_empty() {
                snippet = value_text(dot_path(item, &map.fallback_snippet));
            }
            result(
                &value_text(dot_path(item, &map.title)),
                &url,
                &snippet,
                &value_text(dot_path(item, &map.published_at)),
            )
        })
        .take(limit)
        .collect()
}

async fn http_json_search(
    engine: &SearchEngineEntry,
    client: &Client,
    query: &str,
    limit: usize,
    timeout: Duration,
) -> Result<(Vec<SearchResult>, String), Failure> {
    let template = &engine.request;
    let api_key = engine.api_key.trim();
    let url = substitute(&template.url, &percent_encode_query(query), limit, api_key);
    let request = match template.method.to_ascii_uppercase().as_str() {
        "GET" => {
            let mut request = client.get(&url);
            for (key, value) in &template.query_params {
                let text = match value {
                    Value::String(text) => substitute(text, query, limit, api_key),
                    Value::Number(number) => number.to_string(),
                    Value::Bool(flag) => flag.to_string(),
                    _ => continue,
                };
                request = request.query(&[(key.as_str(), text)]);
            }
            request
        }
        _ => {
            let mut request = client.post(&url);
            for (key, value) in &template.headers {
                request = request.header(key.as_str(), substitute(value, query, limit, api_key));
            }
            request = request.json(&substitute_json(&template.body, query, limit, api_key));
            // GET 语义的 query_params 在 POST 引擎上同样支持（如附加追踪参数）。
            for (key, value) in &template.query_params {
                if let Value::String(text) = value {
                    request = request.query(&[(key.as_str(), substitute(text, query, limit, api_key))]);
                }
            }
            request
        }
    };
    let response = request
        .header("User-Agent", USER_AGENT)
        .timeout(timeout)
        .send()
        .await
        .map_err(classify_request_error)?;
    let (body, _) = read_body(response, MAX_BODY).await?;
    let raw = String::from_utf8_lossy(&body).into_owned();
    let preview = sanitize_preview(&raw, api_key);
    let data: Value = serde_json::from_slice(&body)
        .map_err(|_| Failure::Empty("引擎返回了无法解析的 JSON".into()))?;
    let items: Vec<Value> = if engine.response_map.items.is_empty() {
        data.as_array().cloned().unwrap_or_default()
    } else {
        dot_path(&data, &engine.response_map.items)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
    };
    let results = map_results(&items, &engine.response_map, limit);
    if results.is_empty() {
        Err(Failure::Empty("引擎未返回可解析的结果".into()))
    } else {
        Ok((results, preview))
    }
}

/// 脱敏原始响应片段：掩去 API Key 字面值，截断至 4096 字符。
fn sanitize_preview(raw: &str, api_key: &str) -> String {
    let mut text = raw.to_owned();
    let key = api_key.trim();
    if !key.is_empty() {
        text = text.replace(key, "***");
    }
    text.chars().take(PREVIEW_LIMIT).collect()
}

// ---------------------------------------------------------------------------
// builtin_bing_cn（免 Key 直连 HTML 解析）
// ---------------------------------------------------------------------------

async fn bing_cn(
    client: &Client,
    query: &str,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<SearchResult>, Failure> {
    let response = client
        .get("https://cn.bing.com/search")
        .query(&[("q", query), ("mkt", "zh-CN"), ("setlang", "zh-hans")])
        .header("User-Agent", USER_AGENT)
        .header("Accept-Language", "zh-CN,zh;q=0.9,en;q=0.6")
        .timeout(timeout)
        .send()
        .await
        .map_err(classify_request_error)?;
    let (body, _) = read_body(response, MAX_BODY).await?;
    let results = parse_bing_cn(&String::from_utf8_lossy(&body), limit);
    if results.is_empty() {
        Err(Failure::Empty("必应未返回可解析的结果".into()))
    } else {
        Ok(results)
    }
}

fn parse_bing_cn(body: &str, limit: usize) -> Vec<SearchResult> {
    let html = Html::parse_document(body);
    let items = Selector::parse("li.b_algo").unwrap();
    let anchor = Selector::parse("h2 a").unwrap();
    let caption = Selector::parse("p").unwrap();
    html.select(&items)
        .filter_map(|item| {
            let link = item.select(&anchor).next()?;
            let href = link.value().attr("href")?;
            let url = bing_redirect_url(href)?;
            let snippet = item
                .select(&caption)
                .next()
                .map(|text| text.text().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            result(
                &link.text().collect::<Vec<_>>().join(" "),
                &url,
                &snippet,
                "",
            )
        })
        .take(limit)
        .collect()
}

/// 解码必应跳转链接：`https://www.bing.com/ck/a?...&u=a1<base64url>` 内嵌真实目标地址。
fn bing_redirect_url(href: &str) -> Option<String> {
    let url = Url::parse(href)
        .or_else(|_| Url::parse("https://cn.bing.com/").unwrap().join(href))
        .ok()?;
    if url.host_str()?.ends_with("bing.com") && url.path() == "/ck/a" {
        let token = url
            .query_pairs()
            .find(|(key, _)| key == "u")
            .map(|(_, value)| value.into_owned())?;
        let token = token.strip_prefix("a1")?;
        let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(token)
            .ok()?;
        return String::from_utf8(bytes).ok();
    }
    Some(url.into())
}

// ---------------------------------------------------------------------------
// builtin_ddg（免 Key HTML 解析）
// ---------------------------------------------------------------------------

async fn duckduckgo(
    client: &Client,
    query: &str,
    limit: usize,
    timeout: Duration,
) -> Result<Vec<SearchResult>, Failure> {
    let mut failure = Failure::Network("DuckDuckGo 请求失败".into());
    for (url, lite) in [
        ("https://html.duckduckgo.com/html/", false),
        ("https://lite.duckduckgo.com/lite/", true),
    ] {
        let response = client
            .get(url)
            .query(&[("q", query)])
            .header("User-Agent", USER_AGENT)
            .timeout(timeout)
            .send()
            .await;
        match response {
            Ok(response) if response.status() == reqwest::StatusCode::ACCEPTED => {
                failure = Failure::RateLimited("DuckDuckGo 当前返回了访问验证页".into());
            }
            Ok(response) => match read_body(response, MAX_BODY).await {
                Ok((body, _)) => {
                    let results = parse_duckduckgo(&String::from_utf8_lossy(&body), lite, limit);
                    if !results.is_empty() {
                        return Ok(results);
                    }
                    failure = Failure::Empty("DuckDuckGo 未返回可解析的结果".into());
                }
                Err(error) => failure = error,
            },
            Err(error) => failure = classify_request_error(error),
        }
    }
    Err(match failure {
        Failure::Timeout(message) => Failure::Timeout(format!("{message}。可在「搜索引擎配置」调整降级链")),
        Failure::Network(message) => Failure::Network(format!("{message}。可在「搜索引擎配置」调整降级链")),
        Failure::Auth(message) => Failure::Auth(format!("{message}。可在「搜索引擎配置」调整降级链")),
        Failure::RateLimited(message) => Failure::RateLimited(format!("{message}。可在「搜索引擎配置」调整降级链")),
        Failure::Empty(message) => Failure::Empty(format!("{message}。可在「搜索引擎配置」调整降级链")),
    })
}

fn parse_duckduckgo(body: &str, lite: bool, limit: usize) -> Vec<SearchResult> {
    let html = Html::parse_document(body);
    let select = |s: &str| Selector::parse(s).unwrap();
    let links = select(if lite { "a.result-link" } else { ".result__a" });
    let snippets = select(if lite {
        ".result-snippet"
    } else {
        ".result__snippet"
    });
    let container_selector = select(if lite { "tr" } else { ".result" });
    html.select(&links)
        .filter_map(|link| {
            let href = link.value().attr("href")?;
            let url = Url::parse(href)
                .or_else(|_| Url::parse("https://duckduckgo.com/").unwrap().join(href))
                .ok()?;
            let target = if url.path().starts_with("/l/") {
                url.query_pairs()
                    .find(|(key, _)| key == "uddg")
                    .map(|(_, value)| value.into_owned())?
            } else {
                url.into()
            };
            let container = link
                .ancestors()
                .filter_map(ElementRef::wrap)
                .find(|item| container_selector.matches(item));
            let snippet = container
                .and_then(|item| {
                    if lite {
                        item.next_siblings()
                            .filter_map(ElementRef::wrap)
                            .find_map(|row| row.select(&snippets).next())
                    } else {
                        item.select(&snippets).next()
                    }
                })
                .map(|item| item.text().collect::<Vec<_>>().join(" "))
                .unwrap_or_default();
            result(
                &link.text().collect::<Vec<_>>().join(" "),
                &target,
                &snippet,
                "",
            )
        })
        .take(limit)
        .collect()
}

fn result(title: &str, url: &str, snippet: &str, published: &str) -> Option<SearchResult> {
    let url = Url::parse(url).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    Some(SearchResult {
        title: title
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(250)
            .collect(),
        url: url.into(),
        snippet: snippet
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(400)
            .collect(),
        published_at: published.trim().to_owned(),
    })
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !((a == 100 && (64..128).contains(&b))
                    || (a == 169 && b == 254)
                    || (a == 172 && (16..32).contains(&b))
                    || (a == 192 && (b == 168 || (b == 0 && matches!(c, 0 | 2))))
                    || (a == 198 && (matches!(b, 18 | 19) || (b == 51 && c == 100)))
                    || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let segments = ip.segments();
            segments[0] & 0xe000 == 0x2000
                && segments[0] != 0x2002
                && !(segments[0] == 0x2001 && (segments[1] < 0x200 || segments[1] == 0xdb8))
        }
    }
}

// ---------------------------------------------------------------------------
// 测试入口（全部跳过缓存）
// ---------------------------------------------------------------------------

/// 试跑单个引擎草稿（不要求已保存、不要求启用），返回解析结果与前 3 条预览 + 脱敏原始 JSON。
pub async fn test_engine(
    direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    engine: &SearchEngineEntry,
    query: &str,
    limit: usize,
) -> Result<EngineTestReport, String> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 500 {
        return Err("搜索词须为 1–500 字".into());
    }
    let limit = limit.clamp(1, 10);
    if !engine.ready() {
        let reason = if engine.requires_key && engine.api_key.trim().is_empty() {
            "缺少 API Key"
        } else {
            "缺少请求 URL"
        };
        return Err(format!("引擎尚未就绪：{reason}"));
    }
    let started = Instant::now();
    let client = client_for(engine, direct, system, &config.proxy_url).map_err(|message| message)?;
    let timeout = engine_timeout(engine, config);
    let outcome: Result<(Vec<SearchResult>, String), Failure> = match engine.engine_type.as_str() {
        "http_json" => http_json_search(engine, &client, query, limit, timeout).await,
        "builtin_bing_cn" => bing_cn(&client, query, limit, timeout).await.map(|results| (results, String::new())),
        "builtin_ddg" => duckduckgo(&client, query, limit, timeout).await.map(|results| (results, String::new())),
        other => Err(Failure::Auth(format!("未知引擎类型 {other}"))),
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    let (results, raw_preview) = outcome.map_err(|failure| failure.message().to_owned())?;
    let count = results.len();
    Ok(EngineTestReport {
        engine_id: engine.id.clone(),
        engine_name: engine.name.clone(),
        degraded: false,
        elapsed_ms,
        results,
        attempts: vec![SearchAttempt {
            engine_id: engine.id.clone(),
            engine_name: engine.name.clone(),
            status: "ok",
            message: format!("返回 {count} 条"),
            elapsed_ms,
        }],
        raw_preview,
    })
}

/// 试跑整条降级链（跳过缓存），返回实际命中引擎与各引擎尝试记录。
pub async fn test_chain(
    direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    query: &str,
    limit: usize,
) -> Result<EngineTestReport, String> {
    let report = run_chain(direct, system, config, query, limit, false).await?;
    Ok(EngineTestReport {
        engine_id: report.engine_id,
        engine_name: report.engine_name,
        degraded: report.degraded,
        elapsed_ms: report.elapsed_ms,
        results: report.results,
        attempts: report.attempts,
        raw_preview: String::new(),
    })
}

// ---------------------------------------------------------------------------
// fetch_webpage：Jina Reader 优先（远程抓取，遵循代理）→ 本地 SSRF 安全抓取回落
// ---------------------------------------------------------------------------

pub async fn fetch(
    _direct: &Client,
    system: &Client,
    config: &WebSearchConfig,
    url: &str,
) -> Result<Value, String> {
    let normalized = normalize_cache_url(url).ok_or("网页 URL 无效")?;
    if let Some(hit) = FETCH_CACHE.lock().unwrap().get(&normalized) {
        let mut hit = hit;
        hit["cached"] = json!(true);
        return Ok(hit);
    }
    // 总预算 = 单源超时 + （启用 Jina 时的 5 秒 Reader 预算），保证回落本地抓取时仍有完整超时额度。
    let mut timeout = Duration::from_millis(config.timeout_ms.clamp(1000, 60_000));
    if config.jina_reader_enabled {
        timeout += JINA_TIMEOUT;
    }
    let result = tokio::time::timeout(timeout, fetch_uncached(system, config, url))
        .await
        .map_err(|_| "网页请求超时".to_owned())?;
    if let Ok(value) = &result {
        FETCH_CACHE.lock().unwrap().insert(normalized, value.clone());
    }
    result
}

async fn fetch_uncached(system: &Client, config: &WebSearchConfig, url: &str) -> Result<Value, String> {
    if config.jina_reader_enabled {
        // Jina Reader 走 system 语义客户端：proxy_url 优先，否则跟随系统代理。
        let client = if config.proxy_url.trim().is_empty() {
            system.clone()
        } else {
            proxy_client(config.proxy_url.trim()).unwrap_or_else(|_| system.clone())
        };
        if let Ok(value) = jina_reader(&client, config, url).await {
            return Ok(value);
        }
    }
    // 回落本地抓取：独立构建客户端，逐跳校验 scheme 与公网 IP，防 DNS 重绑定。
    fetch_public(url).await
}

async fn jina_reader(client: &Client, config: &WebSearchConfig, url: &str) -> Result<Value, String> {
    let target = Url::parse(url).map_err(|_| "网页 URL 无效")?;
    // 正文抓取由远程 Reader 服务执行，不经过本机网络，因此无本机 SSRF 面；仅校验 scheme。
    if !matches!(target.scheme(), "http" | "https")
        || !target.username().is_empty()
        || target.password().is_some()
    {
        return Err("只支持公开的 HTTP/HTTPS 网页".into());
    }
    let prefix = if config.jina_reader_prefix.trim().is_empty() {
        DEFAULT_JINA_PREFIX
    } else {
        config.jina_reader_prefix.trim()
    };
    let endpoint = format!("{}{}", prefix, target.as_str());
    let response = client
        .get(&endpoint)
        .header("User-Agent", "mixAi/1.0")
        .timeout(JINA_TIMEOUT)
        .send()
        .await
        .map_err(|error| format!("Jina Reader 不可用：{}", error.without_url()))?;
    if !response.status().is_success() {
        return Err(format!("Jina Reader 返回 HTTP {}", response.status().as_u16()));
    }
    let (bytes, clipped) = bounded_body(response, MAX_BODY).await?;
    let content: String = String::from_utf8_lossy(&bytes).chars().take(MAX_TEXT).collect();
    if content.trim().is_empty() {
        return Err("Jina Reader 返回空内容".into());
    }
    Ok(
        json!({"url":target.as_str(),"content":content,"truncated":clipped,"reader":"jina"}),
    )
}

pub async fn fetch_public(url: &str) -> Result<Value, String> {
    let mut url = Url::parse(url).map_err(|_| "网页 URL 无效")?;
    for _ in 0..=4 {
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err("只支持公开的 HTTP/HTTPS 网页".into());
        }
        let host = url
            .host_str()
            .ok_or("网页 URL 缺少主机")?
            .trim_matches(['[', ']']);
        let port = url.port_or_known_default().ok_or("网页端口无效")?;
        let addresses = match host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => tokio::net::lookup_host((host, port))
                .await
                .map_err(|_| "网页域名解析失败")?
                .collect(),
        };
        if addresses.is_empty() || addresses.iter().any(|addr| !public_ip(addr.ip())) {
            return Err("网页抓取只支持公网地址".into());
        }
        let client = Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(host, &addresses)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .map_err(|e| e.to_string())?;
        let response = client
            .get(url.clone())
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        if response.status().is_redirection() {
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("网页重定向缺少目标")?;
            url = url.join(location).map_err(|_| "网页重定向地址无效")?;
            continue;
        }
        let kind = response
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_owned();
        if !kind.is_empty()
            && !kind.starts_with("text/")
            && !kind.starts_with("application/xhtml+xml")
        {
            return Err("网页未返回可读文本".into());
        }
        let (bytes, clipped) = bounded_body(response, MAX_BODY).await?;
        let decoded = String::from_utf8_lossy(&bytes);
        let text = if kind.contains("html") || kind.is_empty() {
            web_text(&decoded)
        } else {
            decoded.into_owned()
        };
        let mut chars = text.chars();
        let content: String = chars.by_ref().take(MAX_TEXT).collect();
        return Ok(
            json!({"url":url.as_str(),"content":content,"truncated":clipped || chars.next().is_some()}),
        );
    }
    Err("网页重定向次数过多".into())
}

fn web_text(html: &str) -> String {
    let html = Html::parse_document(html);
    let scope = Selector::parse("main, article, [role=main]").unwrap();
    let root = html
        .select(&scope)
        .next()
        .unwrap_or_else(|| html.root_element());
    root.descendants()
        .filter_map(|node| {
            let text = node.value().as_text()?.trim();
            let ignored = node.ancestors().filter_map(ElementRef::wrap).any(|el| {
                matches!(
                    el.value().name(),
                    "script" | "style" | "nav" | "footer" | "noscript" | "svg" | "head"
                )
            });
            (!ignored && !text.is_empty()).then_some(text)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub async fn bounded_body(response: Response, limit: usize) -> Result<(Vec<u8>, bool), String> {
    if !response.status().is_success() {
        return Err(format!("服务返回 HTTP {}", response.status().as_u16()));
    }
    let mut stream = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.without_url().to_string())?;
        let available = limit - bytes.len();
        if chunk.len() > available {
            bytes.extend_from_slice(&chunk[..available]);
            return Ok((bytes, true));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, false))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{builtin_engines, migrate_web_search, HttpRequestTemplate, ResponseMap, SEARCH_SCHEMA_VERSION};

    fn entry(id: &str) -> SearchEngineEntry {
        SearchEngineEntry {
            id: id.into(),
            name: format!("引擎{id}"),
            ..SearchEngineEntry::default()
        }
    }

    #[test]
    fn duckduckgo_results_and_public_only_fetch() {
        let html = r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.org%2Fnews">News</a><a class="result__snippet">Read this</a></div>"#;
        let results = parse_duckduckgo(html, false, 3);
        assert_eq!(results[0].url, "https://example.org/news");
        assert_eq!(results[0].snippet, "Read this");
        for host in [
            "127.0.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public_ip(host.parse().unwrap()));
        }
        assert_eq!(
            web_text("<main>Hello <script>bad()</script><p>World</p></main>"),
            "Hello\nWorld"
        );
    }

    #[test]
    fn bing_results_and_redirect_decode() {
        let html = r#"<li class="b_algo"><h2><a href="https://www.bing.com/ck/a?!&&p=x&u=a1aHR0cHM6Ly9leGFtcGxlLmNuL3BhZ2U">示例标题</a></h2><div class="b_caption"><p>示例摘要内容</p></div></li>
<li class="b_algo"><h2><a href="https://direct.example.org/page">直链标题</a></h2><p>直链摘要</p></li>"#;
        let results = parse_bing_cn(html, 5);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].url, "https://example.cn/page");
        assert_eq!(results[0].title, "示例标题");
        assert_eq!(results[0].snippet, "示例摘要内容");
        assert_eq!(results[1].url, "https://direct.example.org/page");
    }

    #[test]
    fn http_json_templates_and_dot_paths() {
        // 模板替换：{{limit}} 独立值保留整数，其余做文本替换
        let body = json!({
            "query": "{{query}}", "count": "{{limit}}", "flag": true,
            "note": "关于 {{query}} 的结果", "list": ["{{api_key}}", 3]
        });
        let out = substitute_json(&body, "天气预报", 5, "sk-secret");
        assert_eq!(out["query"], "天气预报");
        assert!(out["count"].is_number());
        assert_eq!(out["count"], 5);
        assert_eq!(out["note"], "关于 天气预报 的结果");
        assert_eq!(out["list"][0], "sk-secret");
        assert_eq!(out["list"][1], 3);
        assert_eq!(percent_encode_query("天 气&x"), "%E5%A4%A9%20%E6%B0%94%26x");

        // 点路径：嵌套对象与数组拼接
        let data = json!({"data": {"webPages": {"value": [
            {"name": "标题", "url": "https://a.dev/x", "summary": "", "snippet": "回退摘要", "datePublished": "2026-12-15"}
        ]}}});
        let items = dot_path(&data, "data.webPages.value").and_then(Value::as_array).unwrap();
        let map = ResponseMap {
            items: "data.webPages.value".into(),
            title: "name".into(),
            url: "url".into(),
            snippet: "summary".into(),
            fallback_snippet: "snippet".into(),
            published_at: "datePublished".into(),
        };
        let results = map_results(items, &map, 5);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "标题");
        assert_eq!(results[0].snippet, "回退摘要");
        assert_eq!(results[0].published_at, "2026-12-15");
        let highlights = json!({"highlights": ["第一句。", "第二句。", "第三句。"]});
        assert_eq!(value_text(dot_path(&highlights, "highlights")), "第一句。 第二句。");
    }

    #[tokio::test]
    async fn chain_falls_over_on_failure_and_reports_attempts() {
        let chain = vec![entry("a"), entry("b"), entry("c")];
        let calls = std::sync::Arc::new(Mutex::new(Vec::new()));
        let log = calls.clone();
        let (engine_id, engine_name, results, attempts) = execute_chain(
            &chain,
            3,
            Vec::new(),
            |engine, _limit| {
                let log = log.clone();
                let id = engine.id.clone();
                async move {
                    log.lock().unwrap().push(id.clone());
                    match id.as_str() {
                        "a" => Err(Failure::search_timeout("operation timed out".into())),
                        "b" => Ok(vec![]),
                        _ => Ok(vec![SearchResult {
                            title: "标题".into(),
                            url: "https://example.org/a".into(),
                            snippet: "摘要".into(),
                            published_at: String::new(),
                        }]),
                    }
                }
            },
        )
        .await
        .unwrap();
        assert_eq!(engine_id, "c");
        assert_eq!(engine_name, "引擎c");
        assert_eq!(results.len(), 1);
        assert_eq!(calls.lock().unwrap().len(), 3);
        assert_eq!(
            [attempts[0].status, attempts[1].status, attempts[2].status],
            ["timeout", "empty", "ok"]
        );
        let error = execute_chain(&chain, 3, Vec::new(), |_engine, _limit| async {
            Err::<Vec<SearchResult>, Failure>(Failure::RateLimited("HTTP 429".into()))
        })
        .await
        .unwrap_err();
        assert!(error.contains("rate_limited") && error.contains("引擎a（rate_limited）"));
    }

    #[test]
    fn ready_chain_filters_and_skips_transparently() {
        let mut config = WebSearchConfig::default();
        for engine in config.engines.iter_mut() {
            match engine.id.as_str() {
                "langsearch" => {
                    engine.enabled = true;
                    engine.api_key = "ls-key".into();
                }
                "searxng" => {
                    engine.enabled = true;
                    engine.request.url = "http://192.168.50.17:8080/search".into();
                }
                "exa" | "tavily" | "bocha" | "duckduckgo" => engine.enabled = false,
                _ => {}
            }
        }
        let (chain, skipped) = ready_chain(&config);
        let ids: Vec<&str> = chain.iter().map(|engine| engine.id.as_str()).collect();
        assert_eq!(ids, vec!["langsearch", "searxng", "bing_cn"]);
        assert!(skipped.is_empty());
        // 清空 langsearch 的 Key 后：前置条件不满足 → 移出链并留下 skipped 记录
        config
            .engines
            .iter_mut()
            .find(|engine| engine.id == "langsearch")
            .unwrap()
            .api_key
            .clear();
        let (chain, skipped) = ready_chain(&config);
        let ids: Vec<&str> = chain.iter().map(|engine| engine.id.as_str()).collect();
        assert_eq!(ids, vec!["searxng", "bing_cn"]);
        assert_eq!(skipped.len(), 1);
        assert_eq!(skipped[0].status, "skipped");
        assert_eq!(skipped[0].engine_id, "langsearch");
        assert!(skipped[0].message.contains("API Key"));
        // 全默认：需要 Key 的 4 个预设未配置 → skipped；只有免 Key 的 bing_cn 就绪，开箱即用
        let (default_chain, default_skipped) = ready_chain(&WebSearchConfig::default());
        assert_eq!(default_chain.len(), 1);
        assert_eq!(default_chain[0].engine_type, "builtin_bing_cn");
        assert_eq!(default_skipped.len(), 4);
        assert!(default_skipped.iter().all(|attempt| attempt.status == "skipped"));
    }

    #[test]
    fn ttl_cache_hits_expires_and_evicts() {
        let mut cache = TtlCache::new(Duration::from_millis(40), 2);
        cache.insert("a".into(), 1);
        assert_eq!(cache.get(&"a".to_string()), Some(1));
        std::thread::sleep(Duration::from_millis(60));
        assert_eq!(cache.get(&"a".to_string()), None);
        cache.insert("b".into(), 2);
        cache.insert("c".into(), 3);
        cache.insert("d".into(), 4);
        assert_eq!(cache.entries.len(), 2);
        assert_eq!(cache.get(&"b".to_string()), None);
        assert_eq!(cache.get(&"c".to_string()), Some(3));
        assert_eq!(cache.get(&"d".to_string()), Some(4));
    }

    #[test]
    fn legacy_config_migrates_to_engine_registry() {
        // 模拟 v0 旧配置：serde default 会先填入内置预设，加载路径会先清空再迁移
        let mut legacy: WebSearchConfig = serde_json::from_str(
            r#"{"enabled":true,"provider":"tavily","api_key":"tv-key",
                "fallback_providers":["searxng","duckduckgo"],
                "searxng_url":"http://192.168.50.17:8080","timeout_ms":10000,
                "jina_reader_enabled":true,"jina_reader_prefix":"https://r.jina.ai/"}"#,
        )
        .unwrap();
        legacy.engines.clear();
        migrate_web_search(&mut legacy);
        assert_eq!(legacy.schema_version, SEARCH_SCHEMA_VERSION);
        let by_id = |id: &str| legacy.engines.iter().find(|engine| engine.id == id).unwrap();
        let tavily = by_id("tavily");
        assert!(tavily.enabled && tavily.priority == 1 && tavily.api_key == "tv-key");
        let searxng = by_id("searxng");
        assert!(searxng.enabled && searxng.priority == 2);
        assert_eq!(searxng.request.url, "http://192.168.50.17:8080/search");
        let ddg = by_id("duckduckgo");
        assert!(ddg.enabled && ddg.priority == 3 && ddg.engine_type == "builtin_ddg");
        assert!(by_id("bing_cn").enabled, "免 Key 兜底保持启用");
        assert!(!by_id("langsearch").enabled);
        // 旧字段不再写回配置文件（跨机器干净迁移）
        let saved = serde_json::to_string(&legacy).unwrap();
        assert!(!saved.contains("\"provider\"") && !saved.contains("fallback_providers"));
        assert!(legacy.validate().is_ok());
    }

    #[test]
    fn fresh_default_is_portable_and_ready() {
        let fresh = WebSearchConfig::default();
        assert_eq!(fresh.schema_version, 1);
        assert_eq!(fresh.engines.len(), 7);
        assert_eq!(fresh.engines[0].id, "langsearch");
        assert_eq!(fresh.engines[6].engine_type, "builtin_bing_cn");
        assert!(fresh.validate().is_ok());
        let exported = serde_json::to_value(&fresh).unwrap();
        // 与 EVA-Pet 互通：统一 schema 顶层字段，无 v0 遗留键
        for key in ["schema_version", "enabled", "timeout_ms", "jina_reader_prefix", "engines"] {
            assert!(exported.get(key).is_some(), "缺少 {key}");
        }
        assert!(exported.get("provider").is_none());
        // 请求模板带 url 的 http_json 引擎，body 里 limit 模板为字符串占位
        let langsearch = &fresh.engines[0];
        assert_eq!(langsearch.request.url, "https://api.langsearch.com/v1/web-search");
        assert_eq!(langsearch.request.body["count"], "{{limit}}");
        assert_eq!(
            langsearch.request.headers["Authorization"],
            "Bearer {{api_key}}"
        );
        assert_eq!(builtin_engines().len(), 7);
        assert_eq!(
            HttpRequestTemplate::default().method,
            ""
        );
    }

    #[test]
    fn preview_masks_key_and_caps_size() {
        let raw = r#"{"code":200,"echo":"sk-secret-123","data":[]}"#;
        let masked = sanitize_preview(raw, "sk-secret-123");
        assert!(masked.contains("***"));
        assert!(!masked.contains("sk-secret-123"));
        let big = "x".repeat(10_000);
        assert!(sanitize_preview(&big, "").chars().count() <= PREVIEW_LIMIT);
    }

    #[test]
    fn engine_fingerprint_changes_with_request_shape() {
        let mut engine = entry("x");
        let first = engine_fingerprint(&engine);
        engine.request.url = "https://other.example.dev".into();
        assert_ne!(first, engine_fingerprint(&engine));
        engine.api_key = "k2".into();
        assert_ne!(engine_fingerprint(&engine), fnv1a(b""));
    }
}
