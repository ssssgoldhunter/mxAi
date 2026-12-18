import { useCallback, useEffect, useState, type FormEvent } from "react";
import { ChevronDown, ChevronRight, Cloud, Plus, RefreshCw, Search, SlidersHorizontal } from "lucide-react";
import { commands, defaultOverride, toError, usePolling, type CloudPreset, type CloudProvider, type Config, type ModelRefresh, type Protocol, type ProviderQuotaSnapshot, type SettingsPatch } from "./api";
import { ModelOverrideEditor } from "./modelOverride";
import { RemoveButton, SourceFields } from "./sources";
import { Button, Empty, Head, Loading, Toggle } from "./ui";
import { QuotaStrip, QuotaTime, WindowQuota } from "./usage";

type Save = (patch: SettingsPatch) => Promise<boolean>;

export function CloudPage({ config, save }: { config: Config; save: Save }) {
  const providers = config.cloud_providers;
  const [presets, setPresets] = useState<CloudPreset[]>([]);
  const [presetError, setPresetError] = useState("");
  const [draft, setDraft] = useState<CloudProvider>();
  const [expanded, setExpanded] = useState<string[]>([]);
  const [saving, setSaving] = useState(false);
  const [quotaRevision, setQuotaRevision] = useState(0);
  const readQuotas = useCallback(() => { void quotaRevision; return commands.quotaSnapshots(); }, [quotaRevision]);
  const quotas = usePolling(readQuotas, 2000);
  useEffect(() => {
    let active = true;
    void commands.cloudPresets().then(
      presets => { if (active) setPresets(presets); },
      error => { if (active) setPresetError(toError(error)); },
    );
    return () => { active = false; };
  }, []);

  function newProvider(preset?: CloudPreset) {
    setDraft({
      id: crypto.randomUUID(), name: preset?.name ?? "", base_url: preset?.base_url ?? "https://",
      api_key: "", enabled: true, models: [], protocol: preset?.protocol ?? "openai", preset_id: preset?.id ?? null,
      quota_endpoint: null,
    });
  }

  async function persist(items: CloudProvider[], model_override?: SettingsPatch["model_override"]) {
    setSaving(true);
    try { return await save({ cloud_providers: items, model_override }); }
    finally { setSaving(false); }
  }
  function setOpen(id: string, open: boolean) {
    setExpanded(current => open ? [...new Set([...current, id])] : current.filter(item => item !== id));
  }

  return <>
    <Head code="MAGI-03 · CASPER // CLOUD API" title="云端 API" subtitle="云端模型与服务商额度" actions={providers.length > 0 && <div className="actions">
      <Button onClick={() => setExpanded(providers.map(provider => provider.id))}>全部展开</Button>
      <Button onClick={() => setExpanded([])}>全部折叠</Button>
    </div>} />
    <div className="page-content">
      {(presetError || quotas.error) && <p className="inline-error">{presetError || quotas.error}</p>}
      <div className="preset-picker">
        {presets.map(preset => <button type="button" key={preset.id} className="preset-tile" onClick={() => newProvider(preset)}>
          <Cloud size={16} /><strong>{preset.name}</strong><small>{preset.protocol === "anthropic" ? "Anthropic Messages" : "OpenAI 兼容"}</small>
        </button>)}
        <button type="button" className="preset-tile custom" onClick={() => newProvider()}><Plus size={16} /><strong>自定义 OpenAI 兼容</strong></button>
      </div>

      {draft && <ProviderForm key={draft.id} value={draft} saving={saving} close={() => setDraft(undefined)}
        save={async provider => { const saved = await persist([...providers, provider]); if (saved) setDraft(undefined); return saved; }} />}

      {providers.length === 0 && <Empty icon={<Cloud size={24} />} title="暂无云端服务商" detail="可从上方选一个预设开始。" />}
      <div className="card-stack">
        {providers.map(provider => <CloudCard key={provider.id} provider={provider} config={config} saving={saving} save={save}
          quota={quotas.value?.find(snapshot => snapshot.provider_id === provider.id)} quotaChanged={() => setQuotaRevision(value => value + 1)}
          expanded={expanded.includes(provider.id)} toggleExpanded={() => setOpen(provider.id, !expanded.includes(provider.id))}
          remove={() => void persist(providers.filter(item => item.id !== provider.id))}
          update={(next, override) => persist(providers.map(item => item.id === provider.id ? next : item), override)} />)}
      </div>
    </div>
  </>;
}

function ProviderForm({ value, saving, save, close }: {
  value: CloudProvider; saving: boolean; save: (value: CloudProvider) => Promise<boolean>; close?: () => void;
}) {
  const [draft, setDraft] = useState(value);
  const [modelText, setModelText] = useState(value.models.join("\n"));
  const fields = ["name", "base_url", "api_key", "quota_endpoint", "protocol"] as const;
  const modelListEdited = modelText !== draft.models.join("\n");
  const dirty = fields.some(key => draft[key] !== value[key]) || modelListEdited;
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const models = !modelListEdited ? value.models :
      [...new Set(modelText.split(/[\n,]/).map(model => model.trim()).filter(Boolean))];
    const next = {
      ...draft, enabled: close ? draft.enabled : value.enabled, name: draft.name.trim(), base_url: draft.base_url.trim(),
      api_key: draft.api_key.trim(), quota_endpoint: draft.quota_endpoint?.trim() || null, models,
    };
    if (await save(next)) { setDraft(next); setModelText(next.models.join("\n")); }
  }
  return <form className={close ? "source-form" : "provider-editor"} onSubmit={event => void submit(event)}>
    {close && <h2>{draft.name || "自定义服务商"}</h2>}
    <SourceFields value={draft} change={setDraft} enableToggle={!!close}>
      <label>协议<select value={draft.protocol} onChange={event => setDraft({ ...draft, protocol: event.target.value as Protocol })}>
        <option value="openai">OpenAI Chat Completions</option><option value="anthropic">Anthropic Messages</option>
      </select></label>
    </SourceFields>
    <div className="form-grid provider-quota-fields">
      <label className="wide">自定义余额查询 URL<input type="url" placeholder="可选，留空使用服务商默认方式"
        value={draft.quota_endpoint ?? ""} onChange={event => setDraft({ ...draft, quota_endpoint: event.target.value || null })} /></label>
    </div>
    <details className="custom-models"><summary>手动添加模型 ID</summary>
      <textarea aria-label="模型 ID 列表" rows={2} placeholder="每行一个模型 ID" value={modelText} onChange={event => setModelText(event.target.value)} />
    </details>
    <div className="form-end">{close && <Button onClick={close}>取消</Button>}
      <Button kind="primary" disabled={saving || (!close && !dirty)} type="submit">{saving && <Loading />}保存服务商</Button>
    </div>
  </form>;
}

function CompactQuota({ quota }: { quota?: ProviderQuotaSnapshot }) {
  const plan = quota?.coding_plan;
  if (plan) {
    return <div className="compact-quota compact-plan" aria-label="GLM Coding Plan 额度">
      <WindowQuota label="5 小时剩余" window={plan.five_hours} />
      <WindowQuota label="本周剩余" window={plan.weekly} />
      <div className="compact-plan-refresh">
        <span>上次刷新</span>
        <strong>{plan.updated_at ? <QuotaTime at={plan.updated_at} /> : "—"}</strong>
      </div>
    </div>;
  }
  const percent = (remaining?: number | null, limit?: number | null) => remaining != null && limit ? remaining / limit * 100 : undefined;
  const rates = [
    ["RPM", "RPM 余量", percent(quota?.rpm_remaining, quota?.rpm_limit)],
    ["TPM", "TPM 余量", percent(quota?.tpm_remaining, quota?.tpm_limit)],
  ] as const;
  const meters = quota?.balance_display ? [] : rates;
  return <div className="compact-quota" data-level={quota?.health_level ?? "ok"} title={quota?.summary_badge ?? "QUOTA: N/A"}>
    <strong>{quota?.summary_badge ?? "QUOTA: N/A"}</strong>
    {meters.some(([, , value]) => value != null) && <div className="compact-bars">{meters.map(([key, label, value]) =>
      value == null ? null : <progress key={key} max={100} value={value} aria-label={label} />,
    )}</div>}
  </div>;
}

function CloudCard({ provider, config, saving, save, expanded, toggleExpanded, remove, update, quota, quotaChanged }: {
  provider: CloudProvider; config: Config; saving: boolean; save: Save; expanded: boolean; toggleExpanded: () => void; remove: () => void;
  quota?: ProviderQuotaSnapshot; quotaChanged: () => void;
  update: (provider: CloudProvider, override?: SettingsPatch["model_override"]) => Promise<boolean>;
}) {
  const [refresh, setRefresh] = useState<ModelRefresh>();
  const [busy, setBusy] = useState(false);
  const [showModels, setShowModels] = useState(false);
  const [query, setQuery] = useState("");
  const [editing, setEditing] = useState("");
  const [quotaBusy, setQuotaBusy] = useState(false);
  const [quotaError, setQuotaError] = useState("");
  async function refreshQuota() {
    setQuotaBusy(true);
    setQuotaError("");
    try { await commands.queryQuota(provider.id); quotaChanged(); }
    catch (error) { setQuotaError(toError(error)); }
    finally { setQuotaBusy(false); }
  }
  const keyFor = (model: string) => `cloud/${provider.id}/${model}`;
  const choices = [...new Set([...(refresh?.error ? refresh.recommended : refresh?.models ?? []), ...provider.models])]
    .filter(model => model.toLowerCase().includes(query.trim().toLowerCase()));
  async function fetchModels() {
    setBusy(true);
    setShowModels(true);
    try { setRefresh(await commands.refreshProvider(provider.id)); }
    catch (error) { setRefresh({ models: [], recommended: [], error: toError(error) }); }
    finally { setBusy(false); }
  }
  function toggle(model: string, enabled: boolean) {
    const key = keyFor(model);
    const override = config.model_overrides[key];
    const models = enabled ? [...new Set([...provider.models, model])] : provider.models.filter(item => item !== model);
    void update({ ...provider, models }, [key, { ...(override ?? defaultOverride), enabled }]);
  }

  const active = provider.enabled ? provider.models.filter(model => config.model_overrides[keyFor(model)]?.enabled !== false).length : 0;
  const controlsId = `provider-${provider.id}`;
  return <article className="source-card provider-card" data-expanded={expanded}>
    <div className="provider-hud">
      <button className="provider-heading" type="button" aria-expanded={expanded} aria-controls={controlsId} onClick={toggleExpanded}>
        {expanded ? <ChevronDown size={15} /> : <ChevronRight size={15} />}
        <span className="feature-icon"><Cloud size={17} /></span>
        <h2>{provider.name}</h2><span className="badge">{active} ACTIVE</span>
      </button>
      <CompactQuota quota={quota} />
      <Button kind="quiet" aria-label={`刷新 ${provider.name} 余额`} title={quotaError || "刷新余额与余量"} disabled={quotaBusy} onClick={() => void refreshQuota()}>
        {quotaBusy ? <Loading /> : <RefreshCw size={15} />}
      </Button>
      <Toggle checked={provider.enabled} disabled={saving} onChange={enabled => void update({ ...provider, enabled })}>
        <span className="visually-hidden">{provider.name} 启用</span>
      </Toggle>
    </div>
    {expanded && <div className="source-body" id={controlsId}>
      <div className="provider-configuration">
        <ProviderForm value={provider} saving={saving} save={async next => { const saved = await update(next); if (saved) quotaChanged(); return saved; }} />
        <RemoveButton remove={remove} disabled={saving} />
      </div>
      <QuotaStrip snapshot={quota} refresh={() => void refreshQuota()} refreshing={quotaBusy} />
      {quotaError && <p className="inline-error" role="alert">{quotaError}</p>}
      <div className="tool-line">
        <strong>已选模型 · {provider.models.length}</strong>
        <Button disabled={busy} onClick={() => void fetchModels()}>{busy ? <Loading /> : <RefreshCw size={15} />}刷新可用模型</Button>
      </div>
      {showModels && <div className="model-picker">
        <div className="tool-line"><label className="search"><Search size={16} /><input aria-label="搜索可用模型" placeholder="搜索可用模型" value={query} onChange={event => setQuery(event.target.value)} /></label>
          <Button kind="quiet" onClick={() => setShowModels(false)}>收起<ChevronDown size={14} /></Button>
        </div>
        {refresh?.error && <p className="inline-error" role="alert">{refresh.error}{refresh.recommended.length ? "。可手动勾选以下推荐模型。" : "。可通过编辑服务商手动添加模型 ID。"}</p>}
        <div className="model-picker-list">
          {choices.map(model => <label key={model}>
            <input type="checkbox" disabled={saving} checked={provider.models.includes(model) && config.model_overrides[keyFor(model)]?.enabled !== false}
              onChange={event => toggle(model, event.target.checked)} /><code>{model}</code>
          </label>)}
          {!busy && choices.length === 0 && !refresh?.error && <p className="muted-small">没有匹配的模型。</p>}
        </div>
      </div>}
      {provider.models.map(model => {
        const key = keyFor(model);
        const override = config.model_overrides[key];
        return <div className="managed-model" key={model}>
          <div className="tool-line"><div><code>{override?.alias || model}</code>{override?.alias && <small className="muted-small"> · {model}</small>}</div>
            <Button kind="quiet" aria-label={`配置模型 ${model}`} aria-expanded={editing === model} onClick={() => setEditing(editing === model ? "" : model)}><SlidersHorizontal size={16} />配置</Button>
          </div>
          {editing === model && <ModelOverrideEditor modelKey={key} value={override} save={save} />}
        </div>;
      })}
    </div>}
  </article>;
}
