use crate::cloud;
use crate::config::{upstream_url, CloudProvider, Protocol};
use chrono::{DateTime, Days, Local, TimeDelta, Utc};
use futures_util::{future::join_all, StreamExt};
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Default, Serialize)]
pub struct CodingPlanSnapshot {
    pub five_hours: Option<QuotaWindow>,
    pub weekly: Option<QuotaWindow>,
    pub updated_at: Option<DateTime<Utc>>,
    pub message: Option<String>,
}

#[derive(Clone, Serialize)]
pub struct QuotaWindow {
    pub remaining_percent: f64,
    pub reset_at: Option<DateTime<Utc>>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum UsageRange {
    #[serde(rename = "today")]
    Today,
    #[serde(rename = "7d")]
    SevenDays,
    #[serde(rename = "30d")]
    ThirtyDays,
}

#[derive(Serialize)]
pub struct ProviderUsageSummary {
    pub range: UsageRange,
    pub providers: Vec<ProviderUsage>,
}

#[derive(Serialize)]
pub struct ProviderUsage {
    pub provider_id: String,
    pub requests: Option<u64>,
    pub total_tokens: Option<u64>,
    pub models: Vec<ModelUsage>,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct ModelUsage {
    pub model: String,
    pub total_tokens: u64,
}

pub fn monitor_endpoint(provider: &CloudProvider, path: &str) -> Option<Url> {
    let mut url = upstream_url(&provider.base_url).ok()?;
    if url.scheme() != "https"
        || url.port_or_known_default() != Some(443)
        || !matches!(
            url.host_str(),
            Some("open.bigmodel.cn" | "bigmodel.cn" | "api.z.ai")
        )
    {
        return None;
    }
    url.set_path(&format!("/api/monitor/usage/{path}"));
    Some(url)
}

async fn monitor_data(
    client: &Client,
    provider: &CloudProvider,
    url: Url,
) -> Result<Value, String> {
    if provider.api_key.trim().is_empty() {
        return Err("请填写智谱 API Key 后刷新".into());
    }
    let response = cloud::authorize(
        client
            .get(url)
            .header("Accept", "application/json")
            .timeout(Duration::from_secs(10)),
        Protocol::Openai,
        &provider.api_key,
    )
    .send()
    .await
    .map_err(cloud::upstream_error)?;
    if !response.status().is_success() {
        let status = response.status().as_u16();
        return Err(match status {
            401 | 403 => format!("智谱拒绝额度查询（HTTP {status}），请确认 API Key 和套餐权限"),
            _ => format!("智谱监控接口返回 HTTP {status}"),
        });
    }
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(cloud::upstream_error)?;
        if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
            return Err("智谱监控响应过大".into());
        }
        bytes.extend_from_slice(&chunk);
    }
    let mut envelope: Value = serde_json::from_slice(&bytes).map_err(|_| "智谱监控响应格式无效")?;
    let code = envelope.get("code").and_then(integer);
    if envelope["success"] == false || code.is_some_and(|code| code != 200 && code != 0) {
        return Err(match code {
            Some(401 | 403) => "智谱拒绝额度查询，请确认 API Key 和套餐权限".into(),
            Some(code) => format!("智谱监控接口返回错误（{code}）"),
            None => "智谱监控接口返回错误".into(),
        });
    }
    let data = envelope["data"].take();
    if !data.is_object() {
        return Err("智谱未返回可用的套餐数据".into());
    }
    Ok(data)
}

fn integer(value: &Value) -> Option<u64> {
    value
        .as_u64()
        .or_else(|| value.as_str()?.trim().parse().ok())
}

fn number(value: &Value) -> Option<f64> {
    let value = value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())?;
    value.is_finite().then_some(value)
}

fn parse_plan(data: &Value) -> CodingPlanSnapshot {
    let mut plan = CodingPlanSnapshot::default();
    if let Some(limits) = data["limits"].as_array() {
        for limit in limits {
            if !matches!(
                limit["type"].as_str(),
                Some("TOKENS_LIMIT" | "CREDIT_LIMIT")
            ) {
                continue;
            }
            let target = match (integer(&limit["unit"]), integer(&limit["number"])) {
                (Some(3), Some(5)) | (Some(2), Some(300)) => &mut plan.five_hours,
                (Some(6), Some(1)) | (Some(1), Some(7)) => &mut plan.weekly,
                _ => continue,
            };
            let remaining = number(&limit["percentage"])
                .map(|used| 100.0 - used)
                .or_else(|| {
                    let total = number(&limit["usage"]).filter(|total| *total > 0.0)?;
                    let remaining = number(&limit["remaining"])
                        .or_else(|| number(&limit["currentValue"]).map(|used| total - used))?;
                    Some(100.0 * remaining / total)
                });
            if let Some(remaining) = remaining.filter(|value| value.is_finite()) {
                *target = Some(QuotaWindow {
                    remaining_percent: remaining.clamp(0.0, 100.0),
                    reset_at: integer(&limit["nextResetTime"])
                        .filter(|value| *value > 0)
                        .and_then(|value| i64::try_from(value).ok())
                        .and_then(DateTime::from_timestamp_millis),
                });
            }
        }
    }
    if plan.five_hours.is_none() && plan.weekly.is_none() {
        plan.message =
            Some("智谱未返回 5 小时或周额度，请确认此 Key 对应的 Coding Plan 权限".into());
    }
    plan
}

pub async fn query_plan(client: &Client, provider: &CloudProvider) -> Option<CodingPlanSnapshot> {
    let url = monitor_endpoint(provider, "quota/limit")?;
    let mut plan = match monitor_data(client, provider, url).await {
        Ok(data) => parse_plan(&data),
        Err(message) => CodingPlanSnapshot {
            message: Some(message),
            ..Default::default()
        },
    };
    plan.updated_at = Some(Utc::now());
    Some(plan)
}

pub async fn usage_summary(
    client: &Client,
    providers: &[CloudProvider],
    range: UsageRange,
) -> ProviderUsageSummary {
    let providers = join_all(
        providers
            .iter()
            .filter(|provider| provider.enabled)
            .filter_map(|provider| {
                let mut url = monitor_endpoint(provider, "model-usage")?;
                let china = url.host_str() != Some("api.z.ai");
                let now = if china {
                    (Utc::now() + TimeDelta::hours(8)).naive_utc()
                } else {
                    Local::now().naive_local()
                };
                let previous_days = match range {
                    UsageRange::Today => 0,
                    UsageRange::SevenDays => 6,
                    UsageRange::ThirtyDays => 29,
                };
                let start = (now.date() - Days::new(previous_days))
                    .and_hms_opt(0, 0, 0)
                    .expect("midnight");
                const FORMAT: &str = "%Y-%m-%d %H:%M:%S";
                url.query_pairs_mut()
                    .append_pair("startTime", &start.format(FORMAT).to_string())
                    .append_pair("endTime", &now.format(FORMAT).to_string());
                Some(async move {
                    match monitor_data(client, provider, url).await {
                        Ok(data) => parse_usage(provider.id.clone(), &data),
                        Err(error) => ProviderUsage {
                            provider_id: provider.id.clone(),
                            requests: None,
                            total_tokens: None,
                            models: vec![],
                            error: Some(error),
                        },
                    }
                })
            }),
    )
    .await;
    ProviderUsageSummary { range, providers }
}

fn parse_usage(provider_id: String, data: &Value) -> ProviderUsage {
    let totals = &data["totalUsage"];
    let requests = integer(&totals["totalModelCallCount"]);
    let total_tokens = integer(&totals["totalTokensUsage"]);
    let items = data["modelSummaryList"]
        .as_array()
        .filter(|items| !items.is_empty())
        .or_else(|| totals["modelSummaryList"].as_array());
    let mut models: Vec<_> = items
        .into_iter()
        .flatten()
        .filter_map(|item| {
            Some(ModelUsage {
                model: item["modelName"].as_str()?.to_owned(),
                total_tokens: integer(&item["totalTokens"])?,
            })
        })
        .collect();
    models.sort_by(|a, b| {
        b.total_tokens
            .cmp(&a.total_tokens)
            .then(a.model.cmp(&b.model))
    });
    let error = (requests.is_none() && total_tokens.is_none() && models.is_empty())
        .then(|| "智谱没有返回该时段的用量数据".into());
    ProviderUsage {
        provider_id,
        requests,
        total_tokens,
        models,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn coding_plan_windows_are_cut_by_type_and_duration() {
        let plan = parse_plan(&json!({"limits":[
            {"type":"TIME_LIMIT","unit":5,"number":1,"percentage":1},
            {"type":"CREDIT_LIMIT","unit":6,"number":1,"usage":1000,"remaining":450},
            {"type":"TOKENS_LIMIT","unit":3,"number":5,"percentage":15,"nextResetTime":1796894146894i64}
        ]}));
        let five = plan.five_hours.unwrap();
        assert_eq!(five.remaining_percent, 85.0);
        assert_eq!(five.reset_at.unwrap().timestamp_millis(), 1796894146894);
        assert_eq!(plan.weekly.unwrap().remaining_percent, 45.0);
        assert!(parse_plan(&json!({"limits":[]})).weekly.is_none());
    }

    #[test]
    fn usage_uses_provider_totals_and_preserves_unreported_counts() {
        let stats = parse_usage(
            "glm".into(),
            &json!({
                "totalUsage":{"totalModelCallCount":2,"totalTokensUsage":42,"modelSummaryList":[
                    {"modelName":"example","totalTokens":17}
                ]}
            }),
        );
        assert_eq!(stats.requests, Some(2));
        assert_eq!(stats.total_tokens, Some(42));
        assert_eq!(stats.models[0].total_tokens, 17);
        assert!(parse_usage("glm".into(), &json!({})).requests.is_none());
    }
}
