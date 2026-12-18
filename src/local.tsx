import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Boxes, ChevronDown, FolderOpen, Info, Play, RefreshCw, SlidersHorizontal, Terminal, Trash2, TriangleAlert, Radio } from "lucide-react";
import { commands, fileName, formatGb, toError, type Config, type Model, type Preset, type SettingsPatch, type Status } from "./api";
import { DirectoryDialog, Inspector, ServiceDialog } from "./discovery";
import { ModelOverrideEditor } from "./modelOverride";
import { Button, CopyButton, Empty, Loading, Toggle } from "./ui";
import type { Theme } from "./tactical";

interface Props {
  theme: Theme;
  config: Config;
  status?: Status;
  models: Model[];
  refresh: () => void;
  save: (patch: SettingsPatch) => Promise<boolean>;
  load: (path: string, force?: boolean) => Promise<void>;
  unload: (path: string) => Promise<void>;
  reload: (path: string) => Promise<void>;
  pending: Record<string, boolean>;
  memoryWarnings: Record<string, string | undefined>;
  register: (port: number) => Promise<boolean>;
}

export function LocalPage({ theme, config, status, models, refresh, save, load, unload, reload, pending, memoryWarnings, register }: Props) {
  const [openModel, setOpenModel] = useState("");
  const [details, setDetails] = useState<Model>();
  const [dialog, setDialog] = useState<"directories" | "services">();
  const [serviceModel, setServiceModel] = useState("");
  const [confirmRemove, setConfirmRemove] = useState("");
  const [removed, setRemoved] = useState<string[]>([]);
  const [savingStartup, setSavingStartup] = useState(false);
  const visibleModels = models.filter(model => !removed.includes(model.relative_path));
  const runningCount = status?.instances.filter(instance => instance.state === "running").length ?? 0;
  const missingStartupModel = config.auto_load_on_startup && !models.some(model => model.relative_path === config.active_model);

  async function changeStartup(modelId?: string) {
    setSavingStartup(true);
    try {
      await save(modelId ? { active_model: modelId, auto_load_on_startup: true } : { auto_load_on_startup: false });
    } finally { setSavingStartup(false); }
  }

  async function removeConfig(modelId: string) {
    setConfirmRemove("");
    if (await save({ remove_preset: modelId })) {
      setRemoved(current => [...new Set([...current, modelId])]);
    }
  }

  // 重新扫描时清除删除记忆，让仍在目录里的模型重新出现。
  function rescan() {
    setRemoved([]);
    refresh();
  }

  return <>
    <header className="local-hero">
      <div className="local-hero-main">
        <div className="unit-mark">{theme === "eva-00" ? "EVA-00 / 零号機 · PROTOTYPE" : "EVA-02 / 弐号機 · PRODUCTION"}</div>
        <h1>本机模型</h1>
        <div className="local-hero-metrics">
          <span><strong>{visibleModels.length}</strong> 个 GGUF 模型</span>
          <span><strong className="metric-active">{runningCount}</strong> 个运行中</span>
        </div>
        <div className="actions">
          <Button onClick={() => setDialog("directories")}><FolderOpen size={15} />扫描目录管理</Button>
          <Button onClick={() => setDialog("services")}><Radio size={15} />发现本机服务</Button>
          <Button onClick={rescan} aria-label="重新扫描模型" title="重新扫描模型"><RefreshCw size={15} /></Button>
        </div>
      </div>
      <div className="eva-illustration" aria-hidden="true">
        <b className="eva-unit-serial">{theme === "eva-00" ? "00" : "02"}</b>
        <i /><span />
      </div>
    </header>
    {dialog === "directories" && <DirectoryDialog config={config} save={save} close={() => setDialog(undefined)} />}
    {dialog === "services" && <ServiceDialog config={config} register={register} save={save} close={() => setDialog(undefined)} />}
    {details && <Inspector key={details.relative_path} model={details} config={config} status={status} save={save} close={() => setDetails(undefined)} />}
    <div className="page-content">
      <section className="inventory">
        <div className="inventory-title"><h2>模型目录</h2></div>
        {missingStartupModel && <div className="actions missing-startup">
          <span>未找到启动自加载模型 {fileName(config.active_model)}</span>
          <Button kind="quiet" disabled={savingStartup} onClick={() => void changeStartup()}>关闭自加载</Button>
        </div>}
        {visibleModels.length === 0 && <Empty icon={<Boxes size={23} />} title="未扫描到模型" detail="将 GGUF 文件放入模型目录后，点击扫描模型。" />}
        {visibleModels.map(model => {
          const id = model.relative_path;
          const instance = status?.instances.find(item => item.model_id === id);
          const settings = config.presets[id];
          const memoryWarning = memoryWarnings[id];
          const override = config.model_overrides[`local/${id}`];
          const startup = config.auto_load_on_startup && config.active_model === id;
          const modelTtl = settings?.idle_ttl_seconds ?? config.idle_ttl_seconds;
          const thinking = settings?.enable_thinking ?? true;
          const alias = override?.alias || model.alias;
          return <article className={`model-card ${instance ? "active-card" : ""}`} key={id}>
            <div className="model-card-top">
              <span className="model-icon"><Boxes size={20} /></span>
              <div className="model-name"><div><h3>{alias}</h3>
                {override?.enabled === false && <span className="badge">网关已禁用</span>}
              </div><code title={id}>{id}</code></div>
              <span className="model-telemetry" data-state={instance?.state ?? "stopped"}>
                {instance?.state === "running" ? `ACTIVE :${instance.port} · ${formatGb(instance.rss_mb / 1024)}` : instance ? `${instance.state.toUpperCase()} :${instance.port}` : "STANDBY"}
              </span>
            </div>
            <div className="model-card-bottom">
              <div className="model-meta"><span><strong>{formatGb(model.size_gb)}</strong> 总大小</span><span><strong>{model.found_shards < model.shard_count ? `${model.found_shards}/${model.shard_count}` : model.shard_count}</strong> 分片</span></div>
              <div className="actions">
                <Button onClick={() => setDetails(model)}><Info size={15} />详情</Button>
                <Button onClick={() => setOpenModel(openModel === id ? "" : id)} aria-expanded={openModel === id}><SlidersHorizontal size={15} />参数配置<ChevronDown size={14} /></Button>
                <Button onClick={() => void commands.reveal(model.absolute_path).catch(() => {})} title="在访达中显示"><FolderOpen size={15} />打开路径</Button>
                {confirmRemove === id
                  ? <>
                    <Button kind="danger" onClick={() => void removeConfig(id)}>确认删除配置</Button>
                    <Button kind="quiet" onClick={() => setConfirmRemove("")}>取消</Button>
                  </>
                  : <Button kind="quiet" aria-label="删除配置" title="删除配置（仅清理预设与网关设置，不影响模型文件）" onClick={() => setConfirmRemove(id)}><Trash2 size={15} />删除配置</Button>}
                {instance ? <Button disabled={pending[id] || instance.state === "stopping"} onClick={() => void unload(id)}>卸载</Button>
                  : <Button kind="primary" disabled={pending[id]} onClick={() => void load(id)}>{pending[id] ? <Loading /> : <Play size={15} />}启动</Button>}
              </div>
            </div>
            {memoryWarning && !instance && <div className="model-memory-warning">
              <TriangleAlert size={18} aria-hidden="true" />
              <p role="alert">{memoryWarning}</p>
              <Button kind="danger" disabled={pending[id]} onClick={() => void load(id, true)}>强制启动（忽略阈值）</Button>
            </div>}
            <div className="model-controls">
              <label className="model-timeout">内存策略
                <select value={modelTtl} onChange={event => void save({ local_runtime: [id, { idle_ttl_seconds: Number(event.target.value) }] })}>
                  <option value={0}>内存常驻</option>
                  {![0, 300, 600, 900, 1800].includes(modelTtl) && <option value={modelTtl}>空闲 {modelTtl} 秒后卸载</option>}
                  {[5, 10, 15, 30].map(minutes => <option key={minutes} value={minutes * 60}>空闲 {minutes} 分钟后卸载</option>)}
                </select>
              </label>
              <Toggle checked={startup} disabled={savingStartup} onChange={on => void changeStartup(on ? id : undefined)}>启动自加载</Toggle>
              <Toggle checked={thinking} onChange={enable_thinking => void save({ local_runtime: [id, { enable_thinking }] })}>
                {thinking ? "THINKING: ON" : "THINKING: OFF"}
              </Toggle>
              {instance?.state === "running" && <small>CTX {instance.context_length.toLocaleString("en-US")}</small>}
              {instance?.idle_remaining_seconds != null && <small>{instance.idle_remaining_seconds}s 后卸载</small>}
            </div>
            {openModel === id && <PresetEditor model={model} preset={settings} legacyContext={override?.context_length}
              save={save} running={instance?.state === "running"} reload={() => reload(id)} resident={modelTtl === 0} />}
          </article>;
        })}
      </section>
      {config.local_services.length > 0 && <section className="inventory">
        <div className="inventory-title"><h2>已纳管的本机服务</h2><span>{config.local_services.length} 个服务</span></div>
        {config.local_services.map(service => <article className="model-card" key={service.port}>
          <div className="section-heading"><span className="feature-icon"><Radio size={18} /></span><div><h2>{service.name} · {service.port}</h2><p>由本机服务提供</p></div></div>
          {service.models.map(model => {
            const key = `service/${service.port}/${model}`;
            return <div className="managed-model" key={key}>
              <div className="tool-line"><code>{config.model_overrides[key]?.alias || model}</code><Button kind="quiet" onClick={() => setServiceModel(serviceModel === key ? "" : key)} aria-expanded={serviceModel === key}><SlidersHorizontal size={15} />配置</Button></div>
              {serviceModel === key && <ModelOverrideEditor modelKey={key} value={config.model_overrides[key]} save={save} expose />}
            </div>;
          })}
        </article>)}
      </section>}
    </div>
  </>;
}

const contextChoices = [16384, 32768, 65536, 131072, 262144];
const cacheChoices = [["q8_0", "推荐 · 省内存"], ["q4_0", "极限大上下文"], ["f16", "原生无损"]];

function PresetEditor({ model, preset, legacyContext, save, running, reload, resident }: {
  model: Model; preset?: Preset; legacyContext?: number | null; save: Props["save"];
  running: boolean; reload: () => Promise<void>; resident: boolean;
}) {
  const [draft, setDraft] = useState<Preset>({
    alias: model.alias, ngl: 99, ctx_size: 32768, flash_attn: true, ctk: "q8_0", ctv: "q8_0", jinja: true,
    ...preset, parallel: 1,
  });
  const [context, setContext] = useState(String(preset?.context_length ?? legacyContext ?? draft.ctx_size));
  const [maxTokens, setMaxTokens] = useState(String(draft.max_tokens ?? 4096));
  const [preview, setPreview] = useState("");
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const contextSize = Number(context);
  const tokens = Number(maxTokens);
  const valid = [contextSize, tokens].every(value => Number.isInteger(value) && value > 0 && value <= 4294967295);
  const thinking = preset?.enable_thinking ?? true;
  const quantized = [draft.cache_type_k ?? draft.ctk, draft.cache_type_v ?? draft.ctv].some(kind => kind === "q8_0" || kind === "q4_0");

  function edit<T extends keyof Preset>(key: T, value: Preset[T]) { setDraft(current => ({ ...current, [key]: value })); }

  useEffect(() => {
    if (!valid) return;
    let active = true;
    void commands.preview(model.relative_path, { ...draft, context_length: contextSize, max_tokens: tokens, enable_thinking: thinking }).then(
      command => { if (active) { setPreview(command); setError(""); } },
      err => { if (active) setError(toError(err)); },
    );
    return () => { active = false; };
  }, [model.relative_path, draft, contextSize, tokens, thinking, valid]);

  async function chooseProjector() {
    try {
      const file = await open({ multiple: false, directory: false, filters: [{ name: "GGUF", extensions: ["gguf"] }] });
      if (typeof file === "string") edit("mmproj_path", file);
    } catch (err) { setError(toError(err)); }
  }

  async function persist(restart: boolean) {
    setSaving(true);
    try {
      if (await save({ preset: [model.relative_path, { ...draft, context_length: contextSize, max_tokens: tokens }] }) && restart) await reload();
    } finally { setSaving(false); }
  }

  return <div className="preset">
    <div className="form-grid preset-numbers">
      <fieldset><legend>上下文长度</legend>
        <div className="segments">{contextChoices.map(size => <Button key={size} aria-pressed={contextSize === size} onClick={() => setContext(String(size))}>{size / 1024}K</Button>)}</div>
        <input type="number" min={1} max={4294967295} step={1} value={context} aria-label="自定义上下文长度" onChange={event => setContext(event.target.value)} />
        {contextSize >= 65536 && <small>大上下文建议使用 q8_0 KV Cache。</small>}
      </fieldset>
      <fieldset><legend>默认最大输出 Max Tokens</legend>
        <div className="segments">{[2048, 4096, 8192].map(size => <Button key={size} aria-pressed={tokens === size} onClick={() => setMaxTokens(String(size))}>{size}</Button>)}</div>
        <input type="number" min={1} max={4294967295} step={1} value={maxTokens} aria-label="自定义最大输出" onChange={event => setMaxTokens(event.target.value)} />
      </fieldset>
      {(["k", "v"] as const).map(side => {
        const key = side === "k" ? "cache_type_k" : "cache_type_v";
        const value = draft[key] ?? (side === "k" ? draft.ctk : draft.ctv);
        return <fieldset key={side}><legend>KV Cache · {side.toUpperCase()}</legend>
          <div className="segments">{cacheChoices.map(([type, label]) => <Button key={type} title={label} aria-pressed={value === type} onClick={() => edit(key, type)}>{type}</Button>)}</div>
        </fieldset>;
      })}
      <label>模型别名<input value={draft.alias} onChange={event => edit("alias", event.target.value)} /></label>
    </div>
    <div className="preset-toggles">
      <Toggle checked={quantized || (draft.flash_attn ?? true)} onChange={on => edit("flash_attn", on)}>Flash Attention{quantized ? " · 量化时强制开启" : ""}</Toggle>
      <Toggle checked={draft.jinja} onChange={on => edit("jinja", on)}>Jinja</Toggle>
      <Toggle checked={draft.vision ?? false} onChange={on => edit("vision", on)}>支持识图</Toggle>
      <Toggle checked={draft.mlock ?? false} onChange={on => edit("mlock", on)}>锁定内存 mlock</Toggle>
      <Toggle checked={draft.auto_restart ?? false} onChange={on => edit("auto_restart", on)}>异常掉线自动恢复</Toggle>
      <span className="badge">单并发 · 1</span>
    </div>
    {(draft.mlock || draft.auto_restart) && !resident && <p className="muted-small">锁定内存和自动恢复适用于内存常驻实例。</p>}
    {draft.vision && <div className="projector"><label>mmproj 路径
      <input placeholder="/path/to/mmproj.gguf" value={draft.mmproj_path ?? ""} onChange={event => edit("mmproj_path", event.target.value || null)} />
      </label><Button onClick={() => void chooseProjector()}><FolderOpen size={15} />选择文件</Button></div>}
    <div className="code-title"><span><Terminal size={15} />CLI 预览</span><CopyButton text={preview} /></div>
    <pre className="command">{error || preview}</pre>
    <div className="form-end">
      {running && <Button disabled={saving || !valid} onClick={() => void persist(true)}>保存并重启实例生效</Button>}
      <Button kind="primary" disabled={saving || !valid} onClick={() => void persist(false)}>{saving && <Loading />}保存配置</Button>
    </div>
  </div>;
}
