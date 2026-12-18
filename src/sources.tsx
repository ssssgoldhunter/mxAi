import { useCallback, useRef, useState, type FormEvent, type ReactNode } from "react";
import { Activity, Cpu, HardDrive, Network, Pencil, Play, Plus, RefreshCw, SlidersHorizontal, Square, Timer, Trash2 } from "lucide-react";
import { commands, formatGb, labels, toError, usePolling, type ChatSpeed, type LanProbe, type ModelOverride, type RemoteNode, type SettingsPatch, type Source } from "./api";
import { Button, CopyButton, Empty, Head, Loading, Toggle } from "./ui";
import { ModelOverrideEditor } from "./modelOverride";

type Persist<T> = (items: T[]) => Promise<boolean>;
const createId = () => crypto.randomUUID();

function sourceFields<T extends Source>(item: T) {
  return { ...item, name: item.name.trim(), base_url: item.base_url.trim(), api_key: item.api_key.trim() };
}

type SaveOverride = (patch: SettingsPatch) => Promise<boolean>;
const number = new Intl.NumberFormat("zh-CN");
const kindLabel: Record<LanProbe["node_kind"], string> = {
  managed: "mixAi 托管",
  llama_server: "llama.cpp 直连",
  openai: "OpenAI 直连",
  ollama: "Ollama 直连",
};

export function LanPage({ nodes, save, overrides, saveOverride }: {
  nodes: RemoteNode[]; save: Persist<RemoteNode>; overrides: Record<string, ModelOverride>; saveOverride: SaveOverride;
}) {
  const [draft, setDraft] = useState<RemoteNode>();
  const [saving, setSaving] = useState(false);
  const [testing, setTesting] = useState(false);
  const [tested, setTested] = useState<{ node: RemoteNode; probe?: LanProbe; error?: string }>();
  const [testModel, setTestModel] = useState("");
  const result = tested?.node === draft ? tested : undefined;
  async function persist(items: RemoteNode[]) {
    setSaving(true);
    try { return await save(items); } finally { setSaving(false); }
  }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (!draft) return;
    const item = { ...sourceFields(draft), admin_token: draft.admin_token.trim() };
    const next = nodes.some(node => node.id === item.id) ? nodes.map(node => node.id === item.id ? item : node) : [...nodes, item];
    if (await persist(next)) setDraft(undefined);
  }
  function editDraft(node?: RemoteNode) {
    setDraft(node);
    setTestModel("");
  }
  async function test(node: RemoteNode) {
    setTesting(true);
    try { setTested({ node, probe: await commands.testLanNode(node) }); }
    catch (error) { setTested({ node, error: toError(error) }); }
    finally { setTesting(false); }
  }

  return <>
    <Head code="MAGI-02 · BALTHASAR // LAN NODE" title="局域网节点" subtitle="连接局域网模型，查看推理状态和网关模型 ID。" actions={
      <Button kind="primary" disabled={saving} onClick={() => editDraft({
        id: createId(), name: "", base_url: "http://", api_key: "", admin_token: "", no_auto_v1: false, enabled: false,
      })}><Plus size={16} />添加节点</Button>
    } />
    <div className="page-content">
      {draft && <form className="source-form" onSubmit={submit}>
        <h2>节点配置</h2><SourceFields value={draft} change={editDraft}
          baseHint="支持 http://IP:端口 或 http://IP:端口/v1，系统自动规范化">
          <label>Admin Token<input type="password" autoComplete="off" value={draft.admin_token} onChange={event => setDraft({ ...draft, admin_token: event.target.value })} /></label>
          <Toggle checked={draft.no_auto_v1} onChange={no_auto_v1 => setDraft({ ...draft, no_auto_v1 })}>不自动追加 /v1</Toggle>
        </SourceFields>
        <div className="form-end">
          <Button onClick={() => void test(draft)} disabled={testing || !draft.base_url.trim()}>{testing && <Loading />}测试连接</Button>
          <Button onClick={() => editDraft(undefined)}>取消</Button>
          <Button kind="primary" type="submit" disabled={saving}>{saving && <Loading />}保存节点</Button>
        </div>
        {result?.error && <p className="inline-error" role="alert">{result.error}</p>}
        {result?.probe && <div className="lan-test-result" aria-live="polite">
          <span className={`badge ${result.probe.status === "online" ? "green" : "amber"}`}>
            {result.probe.status === "online" ? "在线" : result.probe.status === "loading" ? "加载中" : "不可用"}
          </span>
          <div className="remote-metrics">
            {[result.probe.health, result.probe.model_list, result.probe.slots_check].map((check, index) =>
              <span key={index} title={check.error ?? undefined}><code>{check.path}</code>
                <strong>{check.status_code === null ? "无响应" : `HTTP ${check.status_code}`}</strong>
              </span>)
            }
          </div>
          <p>实际 Base URL <code>{result.probe.openai_base_url}</code></p>
          <p>发现模型 <strong>{result.probe.models.map(model => model.id).join("、") || "未发现"}</strong></p>
          {result.probe.status !== "online" && <div className="source-actions">
            <input aria-label="测试模型 ID" placeholder="测试模型 ID" value={testModel} onChange={event => setTestModel(event.target.value)} />
            <LanSpeedButton key={testModel} node={draft} model={testModel} label="测试对话" refresh={() => void test(draft)} />
          </div>}
        </div>}
      </form>}
      {nodes.length === 0 && <Empty icon={<Network size={24} />} title="暂无局域网节点" detail="添加 OpenAI 兼容节点后即可查看状态并通过网关调用。" />}
      <div className="card-stack">
        {nodes.map(node => <LanCard key={`${node.id}:${node.enabled}:${node.base_url}:${node.no_auto_v1}`} node={node} saving={saving}
          edit={() => editDraft(node)} overrides={overrides} saveOverride={saveOverride}
          toggle={enabled => void persist(nodes.map(item => item.id === node.id ? { ...item, enabled } : item))}
          remove={() => void persist(nodes.filter(item => item.id !== node.id))} />)}
      </div>
    </div>
  </>;
}

function LanCard({ node, saving, edit, toggle, remove, overrides, saveOverride }: {
  node: RemoteNode; saving: boolean; edit: () => void; toggle: (enabled: boolean) => void; remove: () => void;
  overrides: Record<string, ModelOverride>; saveOverride: SaveOverride;
}) {
  const [selected, setSelected] = useState("");
  const [settings, setSettings] = useState(false);
  const [busy, setBusy] = useState("");
  const [failure, setFailure] = useState("");
  const [revision, setRevision] = useState(0);
  const [probePending, setProbePending] = useState(false);
  const forceNextProbe = useRef(false);
  const [manualModel, setManualModel] = useState("");
  const read = useCallback(async () => {
    void revision;
    if (!node.enabled) return undefined;
    const force = forceNextProbe.current;
    forceNextProbe.current = false;
    try { return await commands.lanProbe(node.id, force); }
    finally { if (force) setProbePending(false); }
  }, [node.enabled, node.id, node.base_url, node.api_key, node.admin_token, node.no_auto_v1, revision]);
  const { value, error } = usePolling(read, 1250);
  const probe = value;
  const remote = probe?.managed_status;
  const models = probe?.managed_models.filter(model => model.relative_path || model.id) ?? [];
  const selectedPath = models.some(model => (model.relative_path ?? model.id) === selected) ? selected : (models[0]?.relative_path ?? models[0]?.id ?? "");
  const selectedModel = models.find(model => (model.relative_path ?? model.id) === selectedPath);
  const directModels = probe?.models ?? [];
  const directModel = directModels.find(model => model.id === selected) ?? directModels[0];
  const managed = probe?.node_kind === "managed";
  const modelId = managed ? selectedModel?.alias || selectedModel?.id || selectedModel?.relative_path : directModel?.id;
  const modelKey = modelId ? `lan/${node.id}/${modelId}` : undefined;
  const cpu = remote?.system_cpu_usage_percent ?? remote?.cpu_usage_percent ?? remote?.cpu_percent;
  const online = probe?.status === "online" && !error;
  const stateLabel = !node.enabled ? "未启用" : error ? "不可用" :
    probe?.status === "online" ? "在线" : probe?.status === "loading" ? "加载中" : probe ? "不可用" : "连接中";

  function probeNow() {
    forceNextProbe.current = true;
    setProbePending(true);
    setFailure("");
    setRevision(value => value + 1);
  }

  async function act(action: "load" | "unload") {
    setBusy(action);
    setFailure("");
    try {
      if (action === "load") await commands.remoteLoad(node.id, selectedPath);
      else await commands.remoteUnload(node.id);
      setRevision(value => value + 1);
    } catch (error) {
      setFailure(toError(error));
    } finally {
      setBusy("");
    }
  }

  return <article className="source-card">
    <div className="source-head">
      <span className="feature-icon"><Network size={20} /></span>
      <div className="source-name"><h2>{node.name}</h2><code>{node.base_url}</code></div>
      {node.enabled && probe && <span className="badge">{kindLabel[probe.node_kind]}</span>}
      <span className={`badge ${node.enabled && (online ? "green" : probe || error ? "amber" : "")}`}>
        {stateLabel}{online && probe?.rtt_ms != null ? ` · ${probe.rtt_ms} ms` : ""}
      </span>
      <Button kind="quiet" onClick={edit} title="编辑节点" aria-label="编辑节点"><Pencil size={16} /></Button>
      <RemoveButton disabled={saving} remove={remove} />
    </div>
    <div className="source-body">
      <Toggle checked={node.enabled} onChange={toggle}>{node.enabled ? "节点已启用" : "启用节点"}</Toggle>
      {node.enabled && online && managed && <>
        <div className="remote-metrics">
          <span><Cpu size={15} /> CPU <strong>{cpu == null ? "—" : `${cpu.toFixed(0)}%`}</strong></span>
          <span><HardDrive size={15} /> 内存 <strong>{remote?.system_used_memory_mb == null ? "—" : `${formatGb(remote.system_used_memory_mb / 1000)} / ${formatGb((remote.system_total_memory_mb ?? 0) / 1000)}`}</strong></span>
          <span><Activity size={15} /> {remote?.state ? labels[remote.state] ?? remote.state : "模型"} <strong>{remote?.state === "stopped" ? "—" : remote?.active_alias || remote?.loaded_model || remote?.active_model || "—"}</strong></span>
        </div>
        <div className="source-actions">
          <select aria-label="远端模型" value={selectedPath} onChange={event => setSelected(event.target.value)} disabled={!models.length}>
            {models.length ? models.map(model => <option key={model.relative_path ?? model.id} value={model.relative_path ?? model.id}>{model.alias || model.id || model.relative_path}</option>) : <option value="">无可加载模型</option>}
          </select>
          <Button kind="primary" disabled={!selectedPath || !!busy} onClick={() => void act("load")}>{busy === "load" ? <Loading /> : <Play size={14} />}远程加载</Button>
          <Button disabled={!!busy || remote?.state === "stopped"} onClick={() => void act("unload")}>{busy === "unload" ? <Loading /> : <Square size={14} />}远程卸载</Button>
          {modelKey && <Button kind="quiet" aria-expanded={settings} onClick={() => setSettings(!settings)}><SlidersHorizontal size={14} />配置</Button>}
        </div>
      </>}
      {node.enabled && !managed && <>
        {probe && <LanMetrics probe={probe} model={directModel} />}
        <div className="source-actions lan-actions">
          <Button onClick={probeNow} disabled={probePending}>
            {probePending ? <Loading /> : <RefreshCw size={14} />}立即探测
          </Button>
          {directModels.length > 1 && <select aria-label="网关模型" value={directModel?.id ?? ""} onChange={event => setSelected(event.target.value)}>
            {directModels.map(model => <option key={model.id} value={model.id}>{model.id}</option>)}
          </select>}
          {modelKey && <CopyButton text={modelKey} label="复制网关模型ID" />}
          {probe && !directModel && <input aria-label="测速模型 ID" placeholder="测速模型 ID" value={manualModel} onChange={event => setManualModel(event.target.value)} />}
          {probe && <LanSpeedButton key={directModel?.id ?? manualModel} node={node} model={directModel?.id ?? manualModel}
            refresh={() => setRevision(previous => previous + 1)} />}
          {modelKey && <Button kind="quiet" aria-expanded={settings} onClick={() => setSettings(!settings)}><SlidersHorizontal size={14} />配置</Button>}
        </div>
      </>}
      {node.enabled && modelKey && settings && <ModelOverrideEditor key={modelKey} modelKey={modelKey} value={overrides[modelKey]} save={saveOverride} expose />}
      {node.enabled && (failure || error) && <p className="inline-error" role="alert">{failure || error}</p>}
    </div>
  </article>;
}

function LanMetrics({ probe, model }: { probe: LanProbe; model?: LanProbe["models"][number] }) {
  const { slots, ollama_models: ollamaModels } = probe;
  const loaded = probe.node_kind === "ollama" ? ollamaModels.map(item => item.id) : model ? [model.id] : [];
  const context = slots?.slot_ctx ?? model?.context_length ??
    ollamaModels.find(item => item.id === model?.id)?.context_length;
  const vram = ollamaModels.filter(item => item.size_vram !== null);
  if (!loaded.length && !slots && context == null && probe.node_kind !== "ollama") return null;
  const tasks = slots?.active_tasks.map(task => {
    if (task.id == null || task.n_past == null) return "";
    return `槽位 ${task.id} · ${number.format(task.n_past)}${task.n_predict != null && task.n_predict > 0 ? ` / ${number.format(task.n_predict)}` : ""} tokens`;
  }).filter(Boolean);
  return <div className="remote-metrics">
    {(loaded.length > 0 || probe.node_kind === "ollama") && <span><Activity size={15} />运行模型 <strong>{loaded.join("、") || "未加载模型"}</strong></span>}
    {slots && <span data-slot-busy={slots.busy_slots > 0} title={tasks?.join("；") || undefined}>
      并发槽位 <strong>{slots.busy_slots ? `推理中 ${slots.busy_slots} / ${slots.total_slots}` : `空闲 ${slots.total_slots} / ${slots.total_slots}`}</strong>
    </span>}
    {context != null && <span>上下文窗口 <strong>{number.format(context)}</strong></span>}
    {vram.length > 0 && <span><HardDrive size={15} />显存 <strong>{formatGb(vram.reduce((total, item) => total + (item.size_vram ?? 0), 0) / 1024 ** 3)}</strong></span>}
  </div>;
}

function LanSpeedButton({ node, model, refresh, label = "快捷测速" }: {
  node: RemoteNode; model: string; refresh: () => void; label?: string;
}) {
  const [busy, setBusy] = useState(false);
  const [result, setResult] = useState<ChatSpeed>();
  const [error, setError] = useState("");
  async function measure() {
    setBusy(true);
    setError("");
    setResult(undefined);
    try {
      setResult(await commands.measureLanChat(node, model));
      refresh();
    } catch (error) {
      setError(toError(error));
    } finally {
      setBusy(false);
    }
  }
  return <>
    <Button onClick={() => void measure()} disabled={busy || !model.trim()}>{busy ? <Loading /> : <Timer size={14} />}{label}</Button>
    {result && <output className="lan-speed-result">
      {result.ttft_ms === null ? "对话成功" : `首字 ${number.format(result.ttft_ms)} ms`}
      {result.tokens_per_second !== null ? ` · ${result.tokens_per_second.toFixed(1)} tokens/s`
        : result.chunks_per_second !== null ? ` · ${result.chunks_per_second.toFixed(1)} 响应片段/s` : ""}
    </output>}
    {error && <span className="inline-error" role="alert">{error}</span>}
  </>;
}

export function SourceFields<T extends Source>({ value, change, children, enableToggle = true, baseHint }: {
  value: T; change: (source: T) => void; children: ReactNode; enableToggle?: boolean; baseHint?: string;
}) {
  return <div className="form-grid">
    <label>名称<input required value={value.name} onChange={event => change({ ...value, name: event.target.value })} /></label>
    <label>Base URL<input required type="url" value={value.base_url} onChange={event => change({ ...value, base_url: event.target.value })} />{baseHint && <small>{baseHint}</small>}</label>
    <label>API Key<input type="password" autoComplete="off" value={value.api_key} onChange={event => change({ ...value, api_key: event.target.value })} /></label>
    {children}
    {enableToggle && <Toggle checked={value.enabled} onChange={enabled => change({ ...value, enabled })}>启用</Toggle>}
  </div>;
}

export function RemoveButton({ remove, disabled }: { remove: () => void; disabled: boolean }) {
  const [confirm, setConfirm] = useState(false);
  return confirm ? <div className="actions">
    <Button kind="danger" disabled={disabled} onClick={() => { setConfirm(false); remove(); }}>确认删除</Button>
    <Button kind="quiet" onClick={() => setConfirm(false)}>取消</Button>
  </div> : <Button kind="quiet" aria-label="删除" title="删除" disabled={disabled} onClick={() => setConfirm(true)}><Trash2 size={16} /></Button>;
}
