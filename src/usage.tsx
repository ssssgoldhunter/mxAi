import { useCallback, useEffect, useState } from "react";
import { Activity, CircleDollarSign, Gauge, RefreshCw } from "lucide-react";
import { commands, toError, usePolling, type CloudProvider, type ProviderQuotaSnapshot, type QuotaWindow, type UsageRange, type UsageSummary } from "./api";
import { Button, Empty, Head, Loading } from "./ui";

const ranges = [
  { id: "today", label: "今日" },
  { id: "7d", label: "近 7 天" },
  { id: "30d", label: "近 30 天" },
] as const;
const dates = new Intl.DateTimeFormat("zh-CN", { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit", hour12: false });

function count(value: number | null | undefined) {
  return value == null ? "—" : value.toLocaleString("zh-CN");
}

function time(value: string | null | undefined) {
  return value ? new Date(value).toLocaleTimeString("zh-CN", { hour12: false }) : "—";
}

export function QuotaTime({ at, withDate = false }: { at: string; withDate?: boolean }) {
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return <>—</>;
  return <time dateTime={at} title={date.toLocaleString("zh-CN", { hour12: false })}>
    {withDate ? dates.format(date) : time(at)}
  </time>;
}

export function WindowQuota({ label, window }: { label: string; window: QuotaWindow | null }) {
  const percent = window?.remaining_percent;
  return <div className={`plan-window ${percent === 0 ? "spent" : percent != null && percent <= 20 ? "low" : ""}`}>
    <div><span>{label}</span><strong>{percent == null ? "—" : `${percent.toLocaleString("zh-CN", { maximumFractionDigits: 1 })}%`}</strong></div>
    {percent != null && <progress max={100} value={percent} aria-label={label} />}
    <small>重置 {window?.reset_at
      ? <QuotaTime at={window.reset_at} withDate />
      : <span title="服务商未返回重置时间">—</span>}
    </small>
  </div>;
}

function Rate({ label, limit, remaining, reset }: { label: string; limit?: number | null; remaining?: number | null; reset?: string | null }) {
  return <div className="rate-metric"><span>{label} 余量</span><strong>{count(remaining)}{limit != null && ` / ${count(limit)}`}</strong>
    {reset && <small>重置 {time(reset)}</small>}
  </div>;
}

export function QuotaStrip({ snapshot, refresh, refreshing }: {
  snapshot?: ProviderQuotaSnapshot; refresh?: () => void; refreshing?: boolean;
}) {
  const { balance_kind: kind, balance_display: balance, updated_at: updated, coding_plan: plan } = snapshot ?? {};
  const showBalance = !plan || Boolean(balance) || snapshot?.status === "error";
  return <section className="quota-strip" aria-label="额度与限流">
    <div className="quota-strip-heading">
      <span><Gauge size={16} />额度与限流</span>
      {refresh && <Button disabled={refreshing} onClick={refresh}>{refreshing ? <Loading /> : <RefreshCw size={15} />}刷新额度</Button>}
    </div>
    {plan && <div className="coding-plan">
      <div className="coding-plan-title"><strong>GLM Coding Plan</strong>{plan.updated_at && <small>上次刷新 <QuotaTime at={plan.updated_at} /></small>}</div>
      <div className="coding-windows">
        <WindowQuota label="5 小时剩余" window={plan.five_hours} />
        <WindowQuota label="本周剩余" window={plan.weekly} />
      </div>
      {!plan.updated_at && <small className="muted-small">点击刷新，读取智谱账号额度。</small>}
      {plan.message && <p className="inline-error" role="status">{plan.message}</p>}
    </div>}
    <div className={`quota-details ${showBalance ? "" : "rates-only"}`}>
      {showBalance && <div className="balance-cell">
        <span>{kind === "limit" ? "额度上限" : balance ? "可用余额" : "余额"}</span>
        {balance ? <strong className="balance-value">{balance}</strong> : <strong className="muted-small">
          {snapshot?.status === "unsupported" ? "上游未提供" : snapshot?.status === "error" ? "查询失败" : "待查询"}</strong>}
        {updated && <small>刷新于 {time(updated)}</small>}
      </div>}
      <Rate label="RPM" limit={snapshot?.rpm_limit} remaining={snapshot?.rpm_remaining} reset={snapshot?.rpm_reset_at} />
      <Rate label="TPM" limit={snapshot?.tpm_limit} remaining={snapshot?.tpm_remaining} reset={snapshot?.tpm_reset_at} />
    </div>
    {snapshot?.balance_infos.some(info => info.granted_balance != null || info.topped_up_balance != null) && <p className="muted-small balance-breakdown">
      {snapshot.balance_infos.map(info => <span key={info.currency}>{info.currency} 赠金 {info.granted_balance ?? "—"} · 充值余额 {info.topped_up_balance ?? "—"}</span>)}
    </p>}
    {snapshot?.rate_updated_at && <small className="muted-small quota-capture">上游限流头 {snapshot.rate_model} · {time(snapshot.rate_updated_at)}
      {!snapshot.rpm_reset_at && !snapshot.tpm_reset_at && snapshot.reset_at && ` · 下次重置 ${time(snapshot.reset_at)}`}</small>}
    {showBalance && snapshot?.message && <p className={snapshot.status === "error" ? "inline-error" : "muted-small"}>{snapshot.message}</p>}
  </section>;
}

export function UsagePage({ providers }: { providers: CloudProvider[] }) {
  const [range, setRange] = useState<UsageRange>("today");
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState("");
  const [usageError, setUsageError] = useState("");
  const [usage, setUsage] = useState<UsageSummary>();
  const [loading, setLoading] = useState(true);
  const [revision, setRevision] = useState(0);
  const readQuotas = useCallback(() => { void revision; return commands.quotaSnapshots(); }, [revision]);
  const quotas = usePolling(readQuotas, 2000);
  const enabled = providers.filter(provider => provider.enabled);
  const period = usage?.range === range ? usage : undefined;

  useEffect(() => {
    let current = true;
    setLoading(true);
    setUsageError("");
    void commands.usage(range).then(
      data => { if (current) setUsage(data); },
      err => { if (current) setUsageError(toError(err)); },
    ).finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [range, revision]);

  async function refreshAll() {
    setRefreshing(true);
    setError("");
    try { await commands.queryAllQuotas(); setRevision(previous => previous + 1); }
    catch (err) { setError(toError(err)); }
    finally { setRefreshing(false); }
  }

  return <>
    <Head code="NERV // TELEMETRY & QUOTA" title="额度与流量监控" subtitle="余额、套餐剩余量和用量均来自云端服务商。" actions={
      <Button kind="primary" disabled={refreshing} onClick={() => void refreshAll()}>{refreshing ? <Loading /> : <RefreshCw size={15} />}刷新全部额度</Button>} />
    <div className="page-content">
      {(error || quotas.error) && <p className="inline-error" role="alert">{error || quotas.error}</p>}
      <section className="inventory">
        <div className="inventory-title"><h2>服务商额度</h2></div>
        {!enabled.length && <Empty icon={<CircleDollarSign size={22} />} title="暂无已启用的云端服务商" detail="启用服务商后可查询额度。" />}
        <div className="usage-providers">
          {enabled.map(provider => <article className="source-card usage-provider" key={provider.id}>
            <div className="source-head"><span className="feature-icon"><Activity size={18} /></span><div className="source-name"><h2>{provider.name}</h2></div></div>
            <div className="source-body">
              <QuotaStrip snapshot={quotas.value?.find(item => item.provider_id === provider.id)} />
            </div>
          </article>)}
        </div>
      </section>

      <section className="inventory">
        <div className="usage-range"><div className="inventory-title"><h2>服务商用量</h2></div>
          <div className="range-control" role="group" aria-label="统计时间范围">
            {ranges.map(({ id, label }) => <Button key={id} kind="quiet" aria-pressed={id === range} onClick={() => setRange(id)}>{label}</Button>)}
          </div>
        </div>
        {loading && <p className="muted-small">正在读取服务商用量…</p>}
        {usageError && <p className="inline-error" role="alert">{usageError}</p>}
        {!loading && period?.providers.length === 0 && <Empty icon={<Activity size={22} />} title="暂无可查询用量" detail="服务商提供用量查询时，这里会显示实际用量。" />}
        {period?.providers.map(provider => <details key={provider.provider_id} className="usage-ranking" open>
          <summary><strong>{providers.find(item => item.id === provider.provider_id)?.name ?? provider.provider_id}</strong>
            <span>{count(provider.total_tokens)} Token · {count(provider.requests)} 次请求</span></summary>
          {provider.error && <p className="inline-error provider-usage-error">{provider.error}</p>}
          {provider.models.length > 0 && <div className="usage-table-wrap"><table className="usage-table">
            <thead><tr><th>模型</th><th>服务商报告 Token</th></tr></thead>
            <tbody>{provider.models.map(model => <tr key={model.model}><th scope="row"><code>{model.model}</code></th><td>{count(model.total_tokens)}</td></tr>)}</tbody>
          </table></div>}
        </details>)}
      </section>
    </div>
  </>;
}
