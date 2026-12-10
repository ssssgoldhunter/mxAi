use crate::cloud;
use crate::config::{upstream_url, CloudProvider, Protocol};
use crate::glm_usage::{self, CodingPlanSnapshot};
use chrono::{DateTime, TimeDelta, Utc};
use futures_util::{future::join_all, StreamExt};
use reqwest::header::HeaderMap;
use reqwest::{Client, Url};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct CloudMonitor {
    cache: Arc<Mutex<Cache>>,
}

#[derive(Default)]
struct Cache {
    balances: HashMap<String, (u64, BalanceSnapshot)>,
    rates: HashMap<String, RateSnapshot>,
    coding_plans: HashMap<String, (u64, CodingPlanSnapshot)>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum QuotaStatus {
    Ok,
    Unsupported,
    Error,
}

#[derive(Clone, Serialize)]
struct BalanceInfo {
    currency: String,
    total_balance: String,
    granted_balance: Option<String>,
    topped_up_balance: Option<String>,
}

#[derive(Clone, Serialize)]
struct BalanceSnapshot {
    status: QuotaStatus,
    balance_display: Option<String>,
    balance_kind: Option<&'static str>,
    currency: Option<String>,
    is_available: Option<bool>,
    balance_infos: Vec<BalanceInfo>,
    updated_at: Option<DateTime<Utc>>,
    message: Option<String>,
}

impl BalanceSnapshot {
    fn state(status: QuotaStatus, message: impl Into<String>) -> Self {
        Self {
            status,
            balance_display: None,
            balance_kind: None,
            currency: None,
            is_available: None,
            balance_infos: vec![],
            updated_at: None,
            message: Some(message.into()),
        }
    }
}

#[derive(Clone, Default, Serialize)]
struct RateSnapshot {
    rpm_limit: Option<u64>,
    rpm_remaining: Option<u64>,
    tpm_limit: Option<u64>,
    tpm_remaining: Option<u64>,
    rpm_reset_at: Option<DateTime<Utc>>,
    tpm_reset_at: Option<DateTime<Utc>>,
    reset_at: Option<DateTime<Utc>>,
    rate_updated_at: Option<DateTime<Utc>>,
    rate_model: Option<String>,
}

#[derive(Serialize)]
pub struct ProviderQuotaSnapshot {
    provider_id: String,
    #[serde(flatten)]
    balance: BalanceSnapshot,
    #[serde(flatten)]
    rates: RateSnapshot,
    coding_plan: Option<CodingPlanSnapshot>,
    summary_badge: String,
    health_level: &'static str,
}

impl CloudMonitor {
    pub fn observe_headers(&self, provider_id: &str, model: &str, headers: &HeaderMap) {
        if let Some(snapshot) = read_rates(headers, model, Utc::now()) {
            self.cache
                .lock()
                .unwrap()
                .rates
                .insert(provider_id.to_owned(), snapshot);
        }
    }

    pub fn snapshots(&self, providers: &[CloudProvider]) -> Vec<ProviderQuotaSnapshot> {
        let cache = self.cache.lock().unwrap();
        providers
            .iter()
            .map(|provider| {
                let balance = cache
                    .balances
                    .get(&provider.id)
                    .filter(|(key, _)| *key == balance_key(provider))
                    .map(|(_, balance)| balance.clone())
                    .unwrap_or_else(|| {
                        if balance_endpoint(provider).is_some() {
                            BalanceSnapshot::state(QuotaStatus::Ok, "余额尚未查询")
                        } else {
                            unsupported()
                        }
                    });
                let rates = cache.rates.get(&provider.id).cloned().unwrap_or_default();
                let coding_plan = glm_usage::monitor_endpoint(provider, "quota/limit").map(|_| {
                    cache
                        .coding_plans
                        .get(&provider.id)
                        .filter(|(key, _)| *key == balance_key(provider))
                        .map(|(_, plan)| plan.clone())
                        .unwrap_or_default()
                });
                let (summary_badge, health_level) =
                    summarize(&balance, &rates, coding_plan.as_ref());
                ProviderQuotaSnapshot {
                    provider_id: provider.id.clone(),
                    balance,
                    rates,
                    coding_plan,
                    summary_badge,
                    health_level,
                }
            })
            .collect()
    }

    async fn refresh_plan(&self, client: &Client, provider: &CloudProvider) {
        if let Some(plan) = glm_usage::query_plan(client, provider).await {
            self.cache
                .lock()
                .unwrap()
                .coding_plans
                .insert(provider.id.clone(), (balance_key(provider), plan));
        }
    }

    pub async fn refresh(
        &self,
        client: &Client,
        providers: &[CloudProvider],
    ) -> Vec<ProviderQuotaSnapshot> {
        join_all(providers.iter().map(|provider| async {
            let balance = async {
                let mut snapshot = match balance_endpoint(provider) {
                    Some(endpoint) => fetch_balance(client, provider, &endpoint).await,
                    None => unsupported(),
                };
                snapshot.updated_at = Some(Utc::now());
                snapshot
            };
            let (balance, ()) = tokio::join!(balance, self.refresh_plan(client, provider));
            self.cache
                .lock()
                .unwrap()
                .balances
                .insert(provider.id.clone(), (balance_key(provider), balance));
        }))
        .await;
        self.snapshots(providers)
    }
}

fn summarize(
    balance: &BalanceSnapshot,
    rates: &RateSnapshot,
    plan: Option<&CodingPlanSnapshot>,
) -> (String, &'static str) {
    let windows = plan
        .into_iter()
        .flat_map(|plan| {
            [
                ("5H", plan.five_hours.as_ref()),
                ("WK", plan.weekly.as_ref()),
            ]
        })
        .filter_map(|(label, window)| window.map(|window| (label, window.remaining_percent)))
        .collect::<Vec<_>>();
    let rate_pairs = [
        ("RPM", rates.rpm_remaining, rates.rpm_limit),
        ("TPM", rates.tpm_remaining, rates.tpm_limit),
    ];
    let minimum = windows
        .iter()
        .map(|(_, percent)| *percent)
        .reduce(f64::min)
        .or_else(|| {
            rate_pairs
                .iter()
                .filter_map(|(_, remaining, limit)| {
                    let limit = limit.filter(|value| *value > 0)?;
                    Some(remaining.as_ref().copied()? as f64 * 100.0 / limit as f64)
                })
                .reduce(f64::min)
        });
    let health =
        if balance.is_available == Some(false) || minimum.is_some_and(|value| value <= 20.0) {
            "low"
        } else if matches!(balance.status, QuotaStatus::Error)
            || plan.is_some_and(|plan| plan.message.is_some())
            || minimum.is_some_and(|value| value <= 40.0)
        {
            "warn"
        } else {
            "ok"
        };
    let label = if !windows.is_empty() {
        windows
            .iter()
            .map(|(name, percent)| format!("{name} {percent:.0}%"))
            .collect::<Vec<_>>()
            .join(" | ")
    } else if let Some(amount) = &balance.balance_display {
        let label = if balance.balance_kind == Some("limit") {
            "LIMIT"
        } else {
            "BAL"
        };
        format!("{label} {amount}")
    } else {
        let rates = rate_pairs
            .iter()
            .filter_map(|(name, remaining, limit)| {
                let remaining = (*remaining)?;
                Some(if let Some(limit) = limit.filter(|value| *value > 0) {
                    format!("{name} {:.0}%", remaining as f64 * 100.0 / limit as f64)
                } else {
                    format!("{name} {remaining}")
                })
            })
            .collect::<Vec<_>>();
        if rates.is_empty() {
            "QUOTA: N/A".into()
        } else {
            rates.join(" | ")
        }
    };
    (label, health)
}

fn balance_key(provider: &CloudProvider) -> u64 {
    let mut hash = DefaultHasher::new();
    provider.base_url.hash(&mut hash);
    provider.quota_endpoint.hash(&mut hash);
    provider.api_key.hash(&mut hash);
    hash.finish()
}

fn unsupported() -> BalanceSnapshot {
    BalanceSnapshot::state(
        QuotaStatus::Unsupported,
        "此服务商的推理 API 目前未提供可用余额接口",
    )
}

fn balance_endpoint(provider: &CloudProvider) -> Option<String> {
    if let Some(url) = provider
        .quota_endpoint
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    {
        return Some(url.into());
    }
    if upstream_url(&provider.base_url).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host_str() == Some("api.deepseek.com")
            && url.port_or_known_default() == Some(443)
    }) {
        return Some("https://api.deepseek.com/user/balance".into());
    }
    None
}

async fn fetch_balance(
    client: &Client,
    provider: &CloudProvider,
    endpoint: &str,
) -> BalanceSnapshot {
    const MAX_BYTES: usize = 512 * 1024;
    let invalid = || {
        BalanceSnapshot::state(
            QuotaStatus::Error,
            "自定义余额 URL 必须使用 HTTP(S)，且不能包含账号或片段",
        )
    };
    let Ok(url) = Url::parse(endpoint) else {
        return invalid();
    };
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return invalid();
    }
    let request = cloud::authorize(
        client.get(url).timeout(Duration::from_secs(8)),
        Protocol::Openai,
        &provider.api_key,
    );
    let response = match request.send().await {
        Ok(response) => response,
        Err(err) => return BalanceSnapshot::state(QuotaStatus::Error, cloud::upstream_error(err)),
    };
    match response.status().as_u16() {
        401 | 403 | 404 => {
            return BalanceSnapshot::state(
                QuotaStatus::Unsupported,
                format!(
                    "余额接口返回 HTTP {}，已切换为本地统计与限流余量",
                    response.status().as_u16()
                ),
            )
        }
        200..=299 => {}
        status => {
            return BalanceSnapshot::state(
                QuotaStatus::Error,
                format!("余额查询返回 HTTP {status}"),
            )
        }
    }
    let mut bytes = Vec::new();
    let mut body = response.bytes_stream();
    while let Some(chunk) = body.next().await {
        let Ok(chunk) = chunk else {
            return BalanceSnapshot::state(QuotaStatus::Error, "余额接口响应读取失败");
        };
        if bytes.len().saturating_add(chunk.len()) > MAX_BYTES {
            return BalanceSnapshot::state(QuotaStatus::Error, "余额接口响应过大");
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|value| parse_balance(&value))
        .unwrap_or_else(|| {
            BalanceSnapshot::state(QuotaStatus::Error, "余额接口未返回可识别的金额字段")
        })
}

fn amount(value: &Value) -> Option<String> {
    let num = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse::<f64>().ok())?;
    num.is_finite().then(|| format!("{num:.2}"))
}

fn currency(value: &Value) -> Option<String> {
    let code = value.as_str()?.trim();
    (code.len() == 3 && code.bytes().all(|byte| byte.is_ascii_alphabetic()))
        .then(|| code.to_ascii_uppercase())
}

fn money(amount: &str, currency: Option<&str>) -> String {
    match currency {
        Some("CNY") => format!("¥{amount}"),
        Some("USD") => format!("${amount}"),
        Some("EUR") => format!("€{amount}"),
        Some("GBP") => format!("£{amount}"),
        Some(code) => format!("{amount} {code}"),
        None => amount.to_owned(),
    }
}

fn parse_balance(value: &Value) -> Option<BalanceSnapshot> {
    if let Some(items) = value["balance_infos"].as_array() {
        let balances: Vec<_> = items
            .iter()
            .filter_map(|balance| {
                Some(BalanceInfo {
                    currency: currency(&balance["currency"])?,
                    total_balance: amount(&balance["total_balance"])?,
                    granted_balance: amount(&balance["granted_balance"]),
                    topped_up_balance: amount(&balance["topped_up_balance"]),
                })
            })
            .collect();
        let available = value["is_available"].as_bool();
        if balances.is_empty() && available.is_none() {
            return None;
        }
        let mut snapshot = BalanceSnapshot::state(QuotaStatus::Ok, "");
        snapshot.is_available = available;
        snapshot.message = if available == Some(false) {
            Some("上游标记此账户暂不可用".into())
        } else {
            None
        };
        snapshot.balance_kind = Some("available");
        snapshot.currency = (balances.len() == 1).then(|| balances[0].currency.clone());
        snapshot.balance_display = (!balances.is_empty()).then(|| {
            balances
                .iter()
                .map(|item| money(&item.total_balance, Some(&item.currency)))
                .collect::<Vec<_>>()
                .join(" · ")
        });
        snapshot.balance_infos = balances;
        return Some(snapshot);
    }

    let nested = &value["data"];
    for payload in [nested, value] {
        let code = currency(&payload["currency"]).or_else(|| currency(&value["currency"]));
        for key in ["total_available", "balance", "hard_limit_usd"] {
            if let Some(amount) = amount(&payload[key]) {
                let limit = key == "hard_limit_usd";
                let currency = if limit {
                    Some("USD".to_owned())
                } else {
                    code.clone()
                };
                let mut snapshot = BalanceSnapshot::state(QuotaStatus::Ok, "");
                snapshot.balance_display = Some(money(&amount, currency.as_deref()));
                snapshot.currency = currency;
                snapshot.balance_kind = Some(if limit { "limit" } else { "available" });
                snapshot.message = None;
                return Some(snapshot);
            }
        }
    }
    None
}

fn raw_header<'a>(headers: &'a HeaderMap, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok().map(str::trim))
}

fn read_rates(headers: &HeaderMap, model: &str, now: DateTime<Utc>) -> Option<RateSnapshot> {
    fn number(headers: &HeaderMap, names: &[&str]) -> Option<u64> {
        names
            .iter()
            .find_map(|name| headers.get(*name)?.to_str().ok()?.trim().parse().ok())
    }
    fn reset(headers: &HeaderMap, names: &[&str], now: DateTime<Utc>) -> Option<DateTime<Utc>> {
        names
            .iter()
            .find_map(|name| parse_reset(raw_header(headers, &[*name])?, now))
    }

    let rpm_limit = number(
        headers,
        &[
            "x-ratelimit-limit-requests",
            "anthropic-ratelimit-requests-limit",
        ],
    );
    let rpm_remaining = number(
        headers,
        &[
            "x-ratelimit-remaining-requests",
            "anthropic-ratelimit-requests-remaining",
        ],
    );
    let tpm_limit = number(
        headers,
        &[
            "x-ratelimit-limit-tokens",
            "anthropic-ratelimit-tokens-limit",
        ],
    );
    let tpm_remaining = number(
        headers,
        &[
            "x-ratelimit-remaining-tokens",
            "anthropic-ratelimit-tokens-remaining",
        ],
    );
    let rpm_reset_at = reset(
        headers,
        &[
            "x-ratelimit-reset-requests",
            "anthropic-ratelimit-requests-reset",
        ],
        now,
    );
    let tpm_reset_at = reset(
        headers,
        &[
            "x-ratelimit-reset-tokens",
            "anthropic-ratelimit-tokens-reset",
        ],
        now,
    );
    let retry = reset(headers, &["retry-after"], now);
    let reset_at = [rpm_reset_at, tpm_reset_at, retry]
        .into_iter()
        .flatten()
        .min();
    (rpm_limit.is_some()
        || rpm_remaining.is_some()
        || tpm_limit.is_some()
        || tpm_remaining.is_some()
        || reset_at.is_some())
    .then(|| RateSnapshot {
        rpm_limit,
        rpm_remaining,
        tpm_limit,
        tpm_remaining,
        rpm_reset_at,
        tpm_reset_at,
        reset_at,
        rate_updated_at: Some(now),
        rate_model: Some(model.to_owned()),
    })
}

fn parse_reset(value: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if let Ok(date) = DateTime::parse_from_rfc3339(value) {
        return Some(date.to_utc());
    }
    if let Ok(number) = value.parse::<f64>() {
        if !number.is_finite() || number < 0.0 {
            return None;
        }
        if number >= 1e12 {
            return DateTime::from_timestamp_millis(number as i64);
        }
        if number >= 1e9 {
            return DateTime::from_timestamp_millis((number * 1000.0) as i64);
        }
        return now.checked_add_signed(TimeDelta::try_milliseconds((number * 1000.0) as i64)?);
    }
    let mut rest = value;
    let mut millis = 0.0;
    while !rest.is_empty() {
        let number = rest.find(|ch: char| !ch.is_ascii_digit() && ch != '.')?;
        let amount = rest[..number].parse::<f64>().ok()?;
        rest = &rest[number..];
        let (unit, multiplier) = [
            ("ms", 1.0),
            ("s", 1000.0),
            ("m", 60_000.0),
            ("h", 3_600_000.0),
            ("d", 86_400_000.0),
        ]
        .into_iter()
        .find(|(unit, _)| rest.starts_with(unit))?;
        millis += amount * multiplier;
        rest = &rest[unit.len()..];
    }
    if value.is_empty() || !millis.is_finite() {
        return None;
    }
    now.checked_add_signed(TimeDelta::try_milliseconds(millis.round() as i64)?)
}
