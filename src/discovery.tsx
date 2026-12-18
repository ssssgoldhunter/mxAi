import { useEffect, useState, type FormEvent } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { Cpu, FolderOpen, FolderSearch, Plus, RefreshCw, Server, SlidersHorizontal, Trash2 } from "lucide-react";
import { commands, formatGb, toError, type Config, type DetectedService, type Model, type ModelDetails, type SettingsPatch, type Status } from "./api";
import { ModelOverrideEditor } from "./modelOverride";
import { Button, Loading, Modal } from "./ui";

type Saver = (patch: SettingsPatch) => Promise<boolean>;

export function DirectoryDialog({ config, save, close }: { config: Config; save: Saver; close: () => void }) {
  const [paths, setPaths] = useState(config.model_dirs);
  const [directory, setDirectory] = useState("");
  const [detected, setDetected] = useState<string[]>([]);
  const [notice, setNotice] = useState("");
  const [busy, setBusy] = useState(false);
  const [saving, setSaving] = useState(false);

  async function detect() {
    setBusy(true);
    setNotice("");
    try {
      const found = await commands.commonDirs();
      setDetected(found);
      if (!found.length) setNotice("未找到常见模型目录。");
    } catch (error) { setNotice(toError(error)); }
    finally { setBusy(false); }
  }
  function add(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const path = directory.trim().replace(/\/+$/, "") || "/";
    if (!directory.trim().startsWith("/")) { setNotice("请输入绝对路径。"); return; }
    setPaths(current => [...new Set([...current, path])]);
    setDirectory("");
    setNotice("");
  }
  async function chooseDirectory(): Promise<void> {
    setNotice("");
    try {
      const selected = await open({ directory: true, multiple: false });
      if (typeof selected === "string") {
        const path = selected.replace(/\/+$/, "") || "/";
        setPaths(current => [...new Set([...current, path])]);
      }
    } catch (error) { setNotice(toError(error)); }
  }
  async function persist() {
    setSaving(true);
    try { if (await save({ model_dirs: paths })) close(); }
    finally { setSaving(false); }
  }
  return <Modal title="扫描目录管理" close={close}>
    <div className="tool-line">
      <p>模型文件会按目录递归扫描。</p>
      <Button disabled={busy} onClick={() => void detect()}>{busy ? <Loading /> : <FolderSearch size={16} />}探测常见目录</Button>
    </div>
    <ul className="directory-list">
      {paths.map(path => <li key={path}><code title={path}>{path}</code><Button kind="quiet" aria-label={`移除 ${path}`} onClick={() => setPaths(current => current.filter(dir => dir !== path))}><Trash2 size={15} /></Button></li>)}
    </ul>
    <form className="tool-line" onSubmit={add}>
      <input aria-label="模型目录绝对路径" placeholder="/路径/到/模型目录" value={directory} onChange={event => setDirectory(event.target.value)} />
      <Button type="button" onClick={() => void chooseDirectory()} title="打开文件夹选择器"><FolderOpen size={15} />选择目录</Button>
      <Button type="submit" disabled={!directory.trim()}><Plus size={15} />添加目录</Button>
    </form>
    {detected.length > 0 && <div className="detected-paths">{detected.map(path => <label key={path}>
      <input type="checkbox" checked={paths.includes(path)} onChange={() => setPaths(current => current.includes(path) ? current.filter(dir => dir !== path) : [...current, path])} />
      <code>{path}</code>
    </label>)}</div>}
    {notice && <p className="muted-small">{notice}</p>}
    <div className="form-end"><Button onClick={close}>取消</Button><Button kind="primary" disabled={saving} onClick={() => void persist()}>{saving && <Loading />}保存并扫描</Button></div>
  </Modal>;
}

export function ServiceDialog({ config, save, register, close }: { config: Config; save: Saver; register: (port: number) => Promise<boolean>; close: () => void }) {
  const [services, setServices] = useState<DetectedService[]>([]);
  const [revision, setRevision] = useState(0);
  const [error, setError] = useState("");
  const [busyPort, setBusyPort] = useState<number>();
  const [loading, setLoading] = useState(true);
  useEffect(() => {
    let current = true;
    void commands.localServices().then(
      value => { if (current) { setServices(value); setError(""); } },
      err => { if (current) setError(toError(err)); },
    ).finally(() => { if (current) setLoading(false); });
    return () => { current = false; };
  }, [revision]);

  async function manage(port: number) {
    setBusyPort(port);
    try { await register(port); } finally { setBusyPort(undefined); }
  }
  return <Modal title="发现本机服务" close={close}>
    <div className="tool-line"><p>在线服务可直接纳管到本地代理。</p><Button disabled={loading} onClick={() => { setLoading(true); setRevision(value => value + 1); }}>{loading ? <Loading /> : <RefreshCw size={15} />}重新探测</Button></div>
    {error && <p className="inline-error" role="alert">{error}</p>}
    <div className="discovery-list">
      {services.map(service => {
        const managed = config.local_services.some(item => item.port === service.port);
        return <article key={service.port}>
          <div className="tool-line">
            <Server size={17} /><strong>{service.name} · {service.port}</strong>
            <span className={`badge ${service.online ? "green" : ""}`}>{service.online ? "在线" : "未检测到"}</span>
            {managed && <Button kind="quiet" onClick={() => void save({ remove_local_service: service.port })}>取消纳管</Button>}
            <Button kind={managed ? "secondary" : "primary"} disabled={!service.online || busyPort === service.port} onClick={() => void manage(service.port)}>
              {busyPort === service.port && <Loading />}{managed ? "同步模型" : "一键纳管"}
            </Button>
          </div>
          {service.models.length > 0 && <div className="provider-models">{service.models.map(model => <code key={model}>{model}</code>)}</div>}
        </article>;
      })}
    </div>
  </Modal>;
}

export function Inspector({ model, status, config, close, save }: { model: Model; status?: Status; config: Config; close: () => void; save: Saver }) {
  const [details, setDetails] = useState<ModelDetails>();
  const [error, setError] = useState("");
  const key = `local/${model.relative_path}`;
  const context = config.model_overrides[key]?.context_length;
  const presetContext = config.presets[model.relative_path]?.ctx_size;
  useEffect(() => {
    let current = true;
    void commands.inspectModel(model.absolute_path).then(
      value => { if (current) { setDetails(value); setError(""); } },
      err => { if (current) setError(toError(err)); },
    );
    return () => { current = false; };
  }, [model.absolute_path, context, presetContext]);

  const memory = status?.system_total_memory_mb ? status.system_total_memory_mb / 1000 : undefined;
  return <Modal title="模型详情" side close={close}>
    <div className="inspector-heading"><span className="feature-icon"><Cpu size={20} /></span><div><h3>{details?.model_name || model.alias}</h3><code>{details?.absolute_path || model.absolute_path}</code></div></div>
    {error && <p className="inline-error" role="alert">{error}</p>}
    {!error && !details && <p className="tool-line"><Loading />正在读取 GGUF 文件头…</p>}
    {details && <>
      <dl className="detail-grid">
        {([
          ["文件", details.file_name], ["GGUF 版本", details.gguf_version], ["架构", details.architecture],
          ["量化", details.quantization], ["原生上下文", details.context_length], ["嵌入长度", details.embedding_length],
          ["层数", details.block_count], ["词表大小", details.vocab_size],
          ["总大小", formatGb(details.size_gb)], ["分片", `${details.found_shards} / ${details.shard_count}`],
          ["读取文件头", `${details.elapsed_ms.toFixed(1)} ms`],
        ] as const).map(([label, value]) => <div key={label}><dt>{label}</dt><dd>{typeof value === "number" ? value.toLocaleString() : value || "—"}</dd></div>)}
      </dl>
      <section className="detail-section">
        <h3>内存估算 <strong>{formatGb(details.estimated_memory_gb)}</strong></h3>
        <p className="muted-small">当前上下文 {details.configured_context_length.toLocaleString()} · 文件 + {details.estimated_kv_gb == null ? "未知 KV Cache" : `KV Cache ${formatGb(details.estimated_kv_gb)}`}</p>
        {memory && <progress className="memory-estimate" aria-label="预计占用的统一内存" max={memory} value={Math.min(memory, details.estimated_memory_gb)} />}
      </section>
      <section className="detail-section">
        <h3>分片文件</h3>
        <ul className="directory-list">{details.shards.map(shard => <li key={shard.path}><code title={shard.path}>{shard.file_name}</code><span>{formatGb(shard.size_bytes / 1e9)}</span></li>)}</ul>
      </section>
    </>}
    <section className="detail-section">
      <h3><SlidersHorizontal size={16} />网关配置</h3>
      <ModelOverrideEditor modelKey={key} value={config.model_overrides[key]} save={save} expose />
    </section>
  </Modal>;
}
