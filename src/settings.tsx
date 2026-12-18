import { useState, type FormEvent } from "react";
import { type Config, type SettingsPatch } from "./api";
import { Button, Head, Loading, Toggle } from "./ui";

const fields = [
  { key: "proxy_port", label: "代理端口" },
  { key: "llama_port", label: "推理引擎端口" },
] as const;

export function PortSettings({ config, save }: { config: Config; save: (ports: SettingsPatch) => Promise<boolean> }) {
  const [draft, setDraft] = useState({
    proxy_port: String(config.proxy_port),
    llama_port: String(config.llama_port),
  });
  const [lanKey, setLanKey] = useState(config.lan_api_key ?? "");
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const pendingRestart = fields.some(({ key }) => config[key] !== config.running_ports[key]);

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const ports = {
      proxy_port: Number(draft.proxy_port),
      llama_port: Number(draft.llama_port),
    };
    if (ports.proxy_port === ports.llama_port) {
      setError("代理端口和推理引擎端口必须不同。");
      return;
    }
    setSaving(true);
    setError("");
    try {
      if (await save(ports)) {
        setDraft({ proxy_port: String(ports.proxy_port), llama_port: String(ports.llama_port) });
      }
    } finally {
      setSaving(false);
    }
  }

  return <>
    <Head code="NERV // SYSTEM CONFIG" title="设置" subtitle="修改端口后重启 mixAi 生效。" />
    <div className="page-content settings-grid">
      <form className="source-form" onSubmit={event => void submit(event)}>
        <h2>本地服务端口</h2>
        <div className="form-grid">
          {fields.map(({ key, label }) => <label key={key}>{label}
            <input
              type="number" name={key} min={1} max={65535} step={1} required
              value={draft[key]} disabled={saving} onChange={event => {
                setError("");
                setDraft(current => ({ ...current, [key]: event.target.value }));
              }}
            />
            <span>当前生效端口 {config.running_ports[key]}</span>
          </label>)}
        </div>
        {error && <p className="inline-error" role="alert">{error}</p>}
        {pendingRestart && <p className="inline-ok" role="status">端口已保存，重启后生效。</p>}
        <div className="form-end">
          <Button kind="primary" type="submit" disabled={saving || fields.every(({ key }) => Number(draft[key]) === config[key])}>
            {saving && <Loading />}保存端口
          </Button>
        </div>
      </form>
      <form className="source-form" onSubmit={event => { event.preventDefault(); void save({ lan_api_key: lanKey.trim() }); }}>
        <h2>局域网共享</h2>
        <Toggle checked={config.lan_access} onChange={lan_access => void save({ lan_access })}>监听 0.0.0.0:{config.running_ports.proxy_port}</Toggle>
        <div className="form-grid"><label>局域网访问密钥
          <input type="password" value={lanKey} placeholder="可选" autoComplete="off" onChange={event => setLanKey(event.target.value)} />
        </label></div>
        <p className="muted-small">开启后局域网设备可调用网关。填写密钥可限制访问，远程管理需要密钥。</p>
        <div className="form-end"><Button kind="primary" type="submit" disabled={lanKey.trim() === (config.lan_api_key ?? "")}>保存访问密钥</Button></div>
      </form>
    </div>
  </>;
}
