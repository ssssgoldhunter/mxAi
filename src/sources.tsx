import { useCallback, useState, type FormEvent, type ReactNode } from "react";
import { Activity, Cpu, HardDrive, Network, Pencil, Play, Plus, SlidersHorizontal, Square, Trash2 } from "lucide-react";
import { commands, formatGb, labels, toError, usePolling, type ModelOverride, type RemoteModel, type RemoteNode, type SettingsPatch, type Source } from "./api";
import { Button, Empty, Head, Loading, Toggle } from "./ui";
import { ModelOverrideEditor } from "./modelOverride";

type Persist<T> = (items: T[]) => Promise<boolean>;
const createId = () => crypto.randomUUID();

function sourceFields<T extends Source>(item: T) {
  return { ...item, name: item.name.trim(), base_url: item.base_url.trim(), api_key: item.api_key.trim() };
}

type SaveOverride = (patch: SettingsPatch) => Promise<boolean>;

export function LanPage({ nodes, save, overrides, saveOverride }: {
  nodes: RemoteNode[]; save: Persist<RemoteNode>; overrides: Record<string, ModelOverride>; saveOverride: SaveOverride;
}) {
  const [draft, setDraft] = useState<RemoteNode>();
  const [saving, setSaving] = useState(false);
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

  return <>
    <Head title="局域网节点" subtitle="监控局域网推理主机，从这台 Mac 远程加载或卸载模型。" actions={
      <Button kind="primary" disabled={saving} onClick={() => setDraft({ id: createId(), name: "", base_url: "http://", api_key: "", admin_token: "", enabled: false })}><Plus size={16} />添加节点</Button>
    } />
    <div className="page-content">
      {draft && <form className="source-form" onSubmit={submit}>
        <h2>节点配置</h2><SourceFields value={draft} change={setDraft}>
          <label>Admin Token<input type="password" autoComplete="off" value={draft.admin_token} onChange={event => setDraft({ ...draft, admin_token: event.target.value })} /></label>
        </SourceFields>
        <div className="form-end"><Button onClick={() => setDraft(undefined)}>取消</Button><Button kind="primary" type="submit" disabled={saving}>{saving && <Loading />}保存节点</Button></div>
      </form>}
      {nodes.length === 0 && <Empty icon={<Network size={24} />} title="暂无局域网节点" detail="添加 OpenAI 兼容节点后即可查看状态和远程管理模型。" />}
      <div className="card-stack">
        {nodes.map(node => <LanCard key={`${node.id}:${node.enabled}:${node.base_url}`} node={node} saving={saving}
          edit={() => setDraft(node)} overrides={overrides} saveOverride={saveOverride}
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
  const read = useCallback(async () => {
    if (!node.enabled) return undefined;
    const [status, result] = await Promise.all([
      commands.remoteStatus(node.id),
      commands.remoteModels(node.id).then(value => ({ value, error: "" }), error => ({ value: undefined, error: toError(error) })),
    ]);
    const models: RemoteModel[] = Array.isArray(result.value) ? result.value : (result.value?.data ?? []);
    return { status, models, modelError: result.error };
  }, [node.enabled, node.id, node.base_url, node.admin_token, revision]);
  const { value, error } = usePolling(read, 4000);
  const remote = value?.status;
  const models = value?.models.filter(model => model.relative_path || model.id) ?? [];
  const selectedPath = models.some(model => (model.relative_path ?? model.id) === selected) ? selected : (models[0]?.relative_path ?? models[0]?.id ?? "");
  const selectedModel = models.find(model => (model.relative_path ?? model.id) === selectedPath);
  const modelKey = selectedModel && `lan/${node.id}/${selectedModel.alias || selectedModel.id || selectedModel.relative_path}`;
  const cpu = remote?.system_cpu_usage_percent ?? remote?.cpu_usage_percent ?? remote?.cpu_percent;
  const online = Boolean(remote && !error);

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
      <span className={`badge ${node.enabled && (online ? "green" : error ? "amber" : "")}`}>{node.enabled ? (online ? "在线" : error ? "不可用" : "连接中") : "未启用"}</span>
      <Button kind="quiet" onClick={edit} title="编辑节点" aria-label="编辑节点"><Pencil size={16} /></Button>
      <RemoveButton disabled={saving} remove={remove} />
    </div>
    <div className="source-body">
      <Toggle checked={node.enabled} onChange={toggle}>{node.enabled ? "节点已启用" : "启用节点"}</Toggle>
      {node.enabled && online && <>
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
        {modelKey && settings && <ModelOverrideEditor key={modelKey} modelKey={modelKey} value={overrides[modelKey]} save={saveOverride} expose />}
      </>}
      {node.enabled && (failure || error || value?.modelError) && <p className="inline-error">{failure || error || value?.modelError}</p>}
    </div>
  </article>;
}

export function SourceFields<T extends Source>({ value, change, children, enableToggle = true }: { value: T; change: (source: T) => void; children: ReactNode; enableToggle?: boolean }) {
  return <div className="form-grid">
    <label>名称<input required value={value.name} onChange={event => change({ ...value, name: event.target.value })} /></label>
    <label>Base URL<input required type="url" value={value.base_url} onChange={event => change({ ...value, base_url: event.target.value })} /></label>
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
