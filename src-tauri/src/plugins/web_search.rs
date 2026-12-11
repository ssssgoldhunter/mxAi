use crate::config::WebSearchConfig;
use futures_util::StreamExt;
use reqwest::{Client, Response, Url};
use scraper::{ElementRef, Html, Selector};
use serde::Serialize;
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(12);
const MAX_BODY: usize = 768 * 1024;
const MAX_TEXT: usize = 8000;

#[derive(Serialize)]
pub struct SearchResult {
    title: String,
    url: String,
    snippet: String,
}

pub fn checked_config(config: &WebSearchConfig) -> Result<(), String> {
    if !["duckduckgo", "tavily", "brave", "bocha"].contains(&config.provider.as_str()) {
        return Err("请选择支持的搜索服务商".into());
    }
    Ok(())
}

pub async fn search(
    client: &Client,
    config: &WebSearchConfig,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchResult>, String> {
    checked_config(config)?;
    if !config.enabled {
        return Err("联网搜索已关闭".into());
    }
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 500 {
        return Err("搜索词须为 1–500 字".into());
    }
    let limit = limit.clamp(1, 10);
    if config.provider == "duckduckgo" {
        return duckduckgo(client, query, limit).await;
    }
    let key = config
        .api_key
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or("请先填写搜索 API Key")?;
    let (request, path, title, snippet) = match config.provider.as_str() {
        "tavily" => (
            client
                .post("https://api.tavily.com/search")
                .bearer_auth(key)
                .json(&json!({"query":query,"max_results":limit})),
            "/results",
            "title",
            "content",
        ),
        "brave" => (
            client
                .get("https://api.search.brave.com/res/v1/web/search")
                .header("X-Subscription-Token", key)
                .query(&[("q", query.to_owned()), ("count", limit.to_string())]),
            "/web/results",
            "title",
            "description",
        ),
        "bocha" => (
            client
                .post("https://api.bocha.cn/v1/web-search")
                .bearer_auth(key)
                .json(&json!({"query":query,"count":limit,"summary":true})),
            "/data/webPages/value",
            "name",
            "summary",
        ),
        _ => return Err("未知搜索服务商".into()),
    };
    let response = request
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|e| e.without_url().to_string())?;
    let (body, _) = bounded_body(response, MAX_BODY).await?;
    let data: Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
    if config.provider == "bocha" && data["code"].as_u64().is_some_and(|code| code != 200) {
        return Err("博查搜索返回错误，请检查 API Key 和账户额度".into());
    }
    Ok(data
        .pointer(path)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|item| {
            result(
                item[title].as_str().unwrap_or_default(),
                item["url"].as_str()?,
                item[snippet]
                    .as_str()
                    .or_else(|| item["snippet"].as_str())
                    .unwrap_or_default(),
            )
        })
        .take(limit)
        .collect())
}

async fn duckduckgo(
    client: &Client,
    query: &str,
    limit: usize,
) -> Result<Vec<SearchResult>, String> {
    let mut failure = String::new();
    for (url, lite) in [
        ("https://html.duckduckgo.com/html/", false),
        ("https://lite.duckduckgo.com/lite/", true),
    ] {
        let response = client
            .get(url)
            .query(&[("q", query)])
            .header(
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 Safari/537.36",
            )
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await;
        match response {
            Ok(response) if response.status() == reqwest::StatusCode::ACCEPTED => {
                failure = "DuckDuckGo 当前返回了访问验证页".into();
            }
            Ok(response) => match bounded_body(response, MAX_BODY).await {
                Ok((body, _)) => {
                    let results = parse_duckduckgo(&String::from_utf8_lossy(&body), lite, limit);
                    if !results.is_empty() {
                        return Ok(results);
                    }
                    failure = "DuckDuckGo 未返回可解析的结果".into();
                }
                Err(error) => failure = error,
            },
            Err(error) => failure = error.without_url().to_string(),
        }
    }
    Err(format!("{failure}。可在「技能与插件」切换搜索引擎"))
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
            )
        })
        .take(limit)
        .collect()
}

fn result(title: &str, url: &str, snippet: &str) -> Option<SearchResult> {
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

pub async fn fetch(url: &str) -> Result<Value, String> {
    tokio::time::timeout(REQUEST_TIMEOUT, fetch_public(url))
        .await
        .map_err(|_| "网页请求超时".to_owned())?
}

async fn fetch_public(url: &str) -> Result<Value, String> {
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
}
