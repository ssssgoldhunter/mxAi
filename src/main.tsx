/// <reference types="vite/client" />

import { lazy, Suspense, useCallback, useEffect, useRef, useState } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Activity, Download, Gauge, MemoryStick, MessagesSquare, PanelLeft, Plug, ScrollText, Search, Settings, Terminal, Trash2, TriangleAlert, X } from "lucide-react";
import { createRoot } from "react-dom/client";
import brand from "../src-tauri/icons/icon.png";
import { commands, formatGb, gatewayUrl, toError, usePolling, type Config, type InstanceAlert, type Model, type SettingsPatch, type Status, type WebSearchConfig } from "./api";
import { LocalPage } from "./local";
import { PortSettings } from "./settings";
import { LanPage } from "./sources";
import { CloudPage } from "./cloud";
import { UsagePage } from "./usage";
import { MagiNavigation, MemoryDigits, NervMark, type SourceTab, type Theme } from "./tactical";
import { Button, CopyButton, Empty, Head, Loading, Toggle } from "./ui";
import "./styles.css";
import "./tactical.css";

const tabs = [
  { id: "usage", name: "额度与流量监控", icon: Gauge },
  { id: "playground", name: "对话测试", icon: MessagesSquare },
  { id: "plugins", name: "技能与插件", icon: Plug },
  { id: "logs", name: "运行日志", icon: ScrollText },
  { id: "settings", name: "设置", icon: Settings },
] as const;
type Tab = SourceTab | (typeof tabs)[number]["id"];
const Playground = lazy(() => import("./playground"));
const PluginsPage = lazy(() => import("./plugins"));

const tabOrder: readonly Tab[] = ["local", "lan", "cloud", "usage", "playground", "plugins", "logs", "settings"];
const isMac = /Mac|Darwin/i.test(navigator.platform || navigator.userAgent);
const modKey = isMac ? "⌘" : "Ctrl+";

function App() {
  const [tab, setTab] = useState<Tab>("local");
  const [sidebarCollapsed, setSidebarCollapsed] = useState(false);
  const [playgroundOpened, setPlaygroundOpened] = useState(false);
  const [startupError, setStartupError] = useState("");
  const [config, setConfig] = useState<Config>();
  const searchChanged = useCallback((web_search: WebSearchConfig) => {
    setConfig(current => current && ({ ...current, web_search }));
  }, []);
  const [models, setModels] = useState<Model[]>([]);
  const [actions, setActions] = useState<Record<string, boolean>>({});
  const [memoryWarnings, setMemoryWarnings] = useState<Record<string, string | undefined>>({});
  const [purging, setPurging] = useState(false);
  const [alert, setAlert] = useState<InstanceAlert>();
  const [theme, setTheme] = useState<Theme>(() => {
    const saved = localStorage.getItem("mixai-theme");
    return saved === "eva-00" || saved === "nerv" ? "eva-00" : "eva-02";
  });
  useEffect(() => {
    if (isTauri() && isMac) document.documentElement.dataset.desktop = "tauri-mac";
  }, []);
  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    localStorage.setItem("mixai-theme", theme);
    if (isTauri()) {
      void getCurrentWindow().setTheme(theme === "eva-00" ? "light" : "dark").catch(error => console.warn("无法同步窗口外观", error));
    }
  }, [theme]);
  const openTab = useCallback((next: Tab) => {
    if (next === "playground") setPlaygroundOpened(true);
    setTab(next);
  }, []);
  useEffect(() => {
    function onKeyDown(event: KeyboardEvent) {
      if (!(event.metaKey || event.ctrlKey) || event.altKey) return;
      if (event.key === ",") {
        event.preventDefault();
        openTab("settings");
      } else if (event.key === "\\") {
        event.preventDefault();
        setSidebarCollapsed(current => !current);
      } else if (event.shiftKey && event.key.toLowerCase() === "t") {
        event.preventDefault();
        setTheme(current => current === "eva-00" ? "eva-02" : "eva-00");
      } else if (!event.shiftKey && event.key >= "1" && event.key <= "8") {
        const target = tabOrder[Number(event.key) - 1];
        if (target) {
          event.preventDefault();
          openTab(target);
        }
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [openTab]);
  const [feedback, setFeedback] = useState<{ text: string; error: boolean }>();
  const [statusRevision, setStatusRevision] = useState(0);
  const statusRead = useCallback(async () => {
    void statusRevision;
    return commands.status();
  }, [statusRevision]);
  const { value: status, error: statusError } = usePolling(statusRead, 2000);
  const notify = useCallback((text: string, error = false) => setFeedback({ text, error }), []);
  const refresh = useCallback(async () => {
    try { setModels(await commands.models()); } catch (error) { notify(toError(error), true); }
  }, [notify]);

  useEffect(() => {
    void commands.startupError().then(error => {
      if (error) {
        setStartupError(error);
      } else {
        void commands.config().then(setConfig, error => notify(toError(error), true));
        void refresh();
      }
    }, error => setStartupError(toError(error)));
  }, [refresh, notify]);

  useEffect(() => {
    if (!feedback || feedback.error) return;
    const timer = window.setTimeout(() => setFeedback(undefined), 2500);
    return () => clearTimeout(timer);
  }, [feedback]);

  useEffect(() => {
    if (!isTauri()) return;
    const subscription = listen<InstanceAlert>("local-model-alert", ({ payload }) => {
      setAlert(payload);
      setStatusRevision(previous => previous + 1);
    });
    void subscription.catch(error => notify(toError(error), true));
    return () => { void subscription.then(unlisten => unlisten(), () => {}); };
  }, [notify]);

  const save = useCallback(async (patch: SettingsPatch) => {
    try {
      setConfig(await commands.save(patch));
      setStatusRevision(previous => previous + 1);
      notify("已保存");
      if (patch.preset) {
        const [path] = patch.preset;
        setMemoryWarnings(current => ({ ...current, [path]: undefined }));
      }
      if (patch.preset || patch.model_dirs) await refresh();
      return true;
    } catch (error) {
      notify(toError(error), true);
      return false;
    }
  }, [notify, refresh]);

  async function register(port: number) {
    try {
      setConfig(await commands.registerService(port));
      notify("已同步本机服务模型");
      return true;
    } catch (error) {
      notify(toError(error), true);
      return false;
    }
  }

  async function runAction(path: string, operation: "load" | "unload" | "reload", force = false) {
    setActions(current => ({ ...current, [path]: true }));
    setMemoryWarnings(current => current[path] ? { ...current, [path]: undefined } : current);
    try {
      if (operation === "load") await commands.load(path, force);
      else await commands[operation](path);
      notify({ load: "实例已启动", unload: "实例已卸载", reload: "实例已重启" }[operation]);
    } catch (error) {
      const message = toError(error);
      if (typeof error === "object" && error !== null && "kind" in error && error.kind === "memory_limit") {
        setMemoryWarnings(current => ({ ...current, [path]: message }));
      } else {
        notify(message, true);
      }
    } finally {
      setActions(current => ({ ...current, [path]: false }));
      setStatusRevision(previous => previous + 1);
    }
  }

  async function purge() {
    setPurging(true);
    try { await commands.unloadAll(); notify("本机实例已全部卸载"); }
    catch (error) { notify(toError(error), true); }
    finally {
      setPurging(false);
      setStatusRevision(previous => previous + 1);
    }
  }

  if (startupError) return <main className="startup-error" role="alert">
    <img src={brand} alt="" /><h1>mixAi 启动未完成</h1><p>{startupError}</p>
  </main>;
  const activeUrl = config && gatewayUrl(config.running_ports.proxy_port);
  return <div className="workbench" data-sidebar-collapsed={sidebarCollapsed}>
    <StatusBar status={status} config={config} error={statusError}
      theme={theme} changeTheme={setTheme}
      sidebarCollapsed={sidebarCollapsed} toggleSidebar={() => setSidebarCollapsed(current => !current)}
      purging={purging} purge={() => void purge()} pending={actions} unload={path => void runAction(path, "unload")}
      changeLan={lan_access => void save({ lan_access })} />
    {alert && <div className="hazard-alert" role="alert"><TriangleAlert size={17} /><strong>ALERT: 模型异常终止</strong>
      <span>{alert.alias} · {alert.reason}</span>
      <button onClick={() => setAlert(undefined)} aria-label="关闭异常警报"><X size={16} /></button>
    </div>}
    <aside className="sidebar" aria-hidden={sidebarCollapsed || undefined}>
      <nav aria-label="工作台">
        <MagiNavigation current={tab} openSource={openTab} localModels={models.length}
          running={status?.instances.filter(instance => instance.state === "running").length ?? 0}
          lan={config?.remote_nodes.filter(node => node.enabled).length ?? 0}
          cloud={config?.cloud_providers.filter(provider => provider.enabled).length ?? 0} />
        <p className="nav-group-label" aria-hidden="true">工作台</p>
        {tabs.map(({ id, name, icon: Icon }, index) => <button key={id} className={`navigation ${tab === id ? "nav-active" : ""}`}
          aria-current={tab === id ? "page" : undefined} aria-label={name} title={`${name} (${modKey}${index + 4})`} onClick={() => openTab(id)}><Icon size={18} /><span>{name}</span></button>)}
      </nav>
      <div className="sidebar-footer">
        <div className="sidebar-footer-head"><NervMark /><span>CENTRAL DOGMA</span></div>
        <div><span className="gateway-dot" data-live={!!status && !statusError} /> <strong>本地代理</strong></div>
        <code title={activeUrl}>{activeUrl?.replace("http://", "") ?? "—"}</code>
      </div>
    </aside>
    <div className="workspace">
      <main className="workspace-main" data-page={tab}>
        {config && playgroundOpened && <div className="page" hidden={tab !== "playground"}>
          <Suspense fallback={<Loading />}>
            <Playground port={config.running_ports.proxy_port} active={tab === "playground"} webEnabled={config.web_search.enabled}
              search={config.web_search} searchChanged={searchChanged} />
          </Suspense>
        </div>}
        {tab !== "playground" && <div className="page">
          {tab === "logs" && <Logs />}
          {config && tab === "local" && <LocalPage theme={theme} config={config} status={status} models={models} save={save} refresh={() => void refresh()} load={(path, force) => runAction(path, "load", force)} unload={path => runAction(path, "unload")} reload={path => runAction(path, "reload")} pending={actions} memoryWarnings={memoryWarnings} register={register} />}
          {config && tab === "lan" && <LanPage nodes={config.remote_nodes} save={nodes => save({ remote_nodes: nodes })} overrides={config.model_overrides} saveOverride={save} />}
          {config && tab === "cloud" && <CloudPage config={config} save={save} />}
          {config && tab === "plugins" && <Suspense fallback={<Loading />}>
            <PluginsPage search={config.web_search} searchChanged={searchChanged} />
          </Suspense>}
          {config && tab === "usage" && <UsagePage providers={config.cloud_providers} />}
          {config && tab === "settings" && <PortSettings config={config} save={save} />}
        </div>}
        {!config && tab !== "logs" && <Empty icon={<Activity size={23} />} title="正在读取 mixAi 配置" detail={statusError || "请稍候。"} />}
      </main>
      {feedback && <div role={feedback.error ? "alert" : "status"} className={`feedback ${feedback.error ? "feedback-error" : ""}`}>
        <span>{feedback.text}</span><button aria-label="关闭通知" onClick={() => setFeedback(undefined)}>×</button>
      </div>}
    </div>
  </div>;
}

function StatusBar({ status, config, error, theme, changeTheme, sidebarCollapsed, toggleSidebar, pending, unload, purging, purge, changeLan }: {
  status?: Status; config?: Config; error: string;
  theme: Theme; changeTheme: (theme: Theme) => void;
  sidebarCollapsed: boolean; toggleSidebar: () => void;
  pending: Record<string, boolean>;
  unload: (path: string) => void; purging: boolean; purge: () => void; changeLan: (enabled: boolean) => void;
}) {
  const used = status?.system_active_memory_mb ?? 0;
  const total = (status?.system_total_memory_mb ?? 0) * 1_000_000 / 1_048_576;
  const limit = status?.memory_limit_mb ?? 0;
  const instances = status?.instances ?? [];
  const color = limit && used >= limit ? "critical" : limit && used >= limit * .8 ? "warning" : "normal";
  const levelLabel = color === "critical" ? "LIMIT" : color === "warning" ? "CAUTION" : "NORMAL";
  const live = !!status && !error;
  const percent = total ? Math.min(100, Math.round(used / total * 100)) : null;
  return <header className="tactical-hud" aria-label="全局战术遥测">
    <div className="mac-titlebar" data-tauri-drag-region>
      <span className="mac-titlebar-label" data-tauri-drag-region>{theme === "eva-00" ? "NERV // EVA-00 PROTOTYPE · mixAi" : "NERV // EVA-02 PRODUCTION · mixAi"}</span>
    </div>
    <div className="tactical-brand">
      <div className="tactical-identity">
        <Button kind="quiet" className="sidebar-toggle" aria-label={sidebarCollapsed ? "展开侧栏" : "折叠侧栏"}
          aria-pressed={sidebarCollapsed} title={`${sidebarCollapsed ? "展开侧栏" : "折叠侧栏"} (${modKey}\\)`} onClick={toggleSidebar}>
          <PanelLeft size={16} />
        </Button>
        <img src={brand} alt="" />
        <div className="tactical-title">
          <strong>mixAi</strong>
          <span className="nerv-sub" aria-hidden="true">NERV // GATEWAY</span>
        </div>
      </div>
      <div className="theme-selector" role="group" aria-label="界面主题">
        <Button aria-pressed={theme === "eva-00"} title={`切换 EVA-00 浅色主题 (${isMac ? "⌘⇧T" : "Ctrl+Shift+T"})`} onClick={() => changeTheme("eva-00")}><i className="unit-dot" data-unit="eva-00" aria-hidden="true" />EVA-00</Button>
        <Button aria-pressed={theme === "eva-02"} title={`切换 EVA-02 暗黑主题 (${isMac ? "⌘⇧T" : "Ctrl+Shift+T"})`} onClick={() => changeTheme("eva-02")}><i className="unit-dot" data-unit="eva-02" aria-hidden="true" />EVA-02</Button>
      </div>
    </div>
    <div className="hud-memory" data-level={color}>
      <div className="memory-heading">
        <MemoryStick size={13} />
        <span>系统统一内存</span>
        <em className="hud-sync-tag" aria-hidden="true">SYNC · {levelLabel}</em>
      </div>
      <div className="memory-gauge">
        <MemoryDigits percent={percent} />
        <div className="memory-track">
          <progress value={used} max={total || 1} aria-label="活跃物理内存" />
          {total > 0 && <i style={{ left: `${Math.min(100, limit / total * 100)}%` }} title={`安全红线 ${limit / 1024} GB`} />}
          <div className="memory-scale" aria-hidden="true"><span>0</span><span>25</span><span>50</span><span>75</span><span>100%</span></div>
        </div>
        <div className="memory-values">
          <strong>{total ? `${(used / 1024).toFixed(1)} / ${Math.round(total / 1024)} GB` : "—"}</strong>
          {!!limit && <small>红线 {limit / 1024} GB</small>}
        </div>
      </div>
    </div>
    <div className="hud-actions">
      <div className="hud-connection">
        <span className="gateway-address"><i className="gateway-dot" data-live={live} />{config ? `${config.running_ports.proxy_port}/v1` : "—"}</span>
        <span className="gateway-state" data-live={live}>{live ? "ONLINE" : "OFFLINE"}</span>
      </div>
      <div className="hud-controls">
        {config && <Toggle checked={config.lan_access} onChange={changeLan}>LAN {config.lan_access ? "0.0.0.0" : "127.0.0.1"}</Toggle>}
        <Button className="purge-button" kind="danger" onClick={purge} disabled={purging || !instances.length}>
          {purging ? "卸载中" : "PURGE ALL"}
        </Button>
      </div>
    </div>
    <div className="instance-telemetry">
      <span className="dock-label">本机实例</span>
      <div className="instance-matrix" aria-label="本机实例">
        {instances.length === 0 && <span className="standby"><i className="state-dot" />STANDBY</span>}
        {instances.map(model => <div className="instance-tag" data-state={model.state} key={model.model_id}>
          <span className={`state-dot ${model.state}`} /><strong>{model.alias}</strong>
          <span>:{model.port} · {model.state === "running" ? formatGb(model.rss_mb / 1024) : model.state === "starting" ? "启动中" : "卸载中"}</span>
          <button disabled={pending[model.model_id] || model.state === "stopping"} aria-label={`卸载 ${model.alias}`} onClick={() => unload(model.model_id)}><X size={14} /></button>
        </div>)}
      </div>
    </div>
  </header>;
}

function logLevel(line: string): "error" | "warn" | "info" {
  if (/\b(error|err|fatal|panic|oom|out of memory|failed|exception)\b/i.test(line)) return "error";
  if (/\b(warn|warning|deprecated|timeout|retry)\b/i.test(line)) return "warn";
  return "info";
}

function Logs() {
  const { value, error } = usePolling(commands.logs, 1000);
  const [hiddenLines, setHiddenLines] = useState<string[]>();
  const [clearError, setClearError] = useState("");
  const [query, setQuery] = useState("");
  const [alertsOnly, setAlertsOnly] = useState(false);
  const panel = useRef<HTMLDivElement>(null);
  const stick = useRef(true);
  const lines = value === hiddenLines ? [] : value ?? [];
  const keyword = query.trim().toLowerCase();
  const visibleLines = lines.filter(line => {
    if (alertsOnly && logLevel(line) === "info") return false;
    if (keyword && !line.toLowerCase().includes(keyword)) return false;
    return true;
  });
  useEffect(() => {
    if (panel.current && stick.current) panel.current.scrollTop = panel.current.scrollHeight;
  }, [visibleLines.length, value]);
  async function clear() {
    try { await commands.clearLogs(); setHiddenLines(value); setClearError(""); }
    catch (error) { setClearError(toError(error)); }
  }
  function exportLog() {
    if (!visibleLines.length) return;
    const blob = new Blob([visibleLines.join("\n") + "\n"], { type: "text/plain;charset=utf-8" });
    const url = URL.createObjectURL(blob);
    const link = document.createElement("a");
    const stamp = new Date().toISOString().replace(/[:T]/g, "-").slice(0, 16);
    link.href = url;
    link.download = `mixai-llama-${stamp}.log`;
    link.click();
    window.setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
  return <>
    <Head code="NERV // SYSTEM LOG" title="运行日志" subtitle="实时查看本机 llama-server 的最近 300 行输出。" actions={<div className="actions">
      <CopyButton text={visibleLines.join("\n")} />
      <Button disabled={!visibleLines.length} onClick={exportLog}><Download size={15} />导出 .log</Button>
      <Button disabled={!lines.length} onClick={() => void clear()}><Trash2 size={15} />清空视图</Button>
    </div>} />
    {(clearError || error) && <p className="inline-error">{clearError || error}</p>}
    <section className="log-panel">
      <header>
        <Terminal size={17} /><strong>llama-server</strong>
        <div className="log-toolbar">
          <label className="log-search">
            <Search size={13} aria-hidden="true" />
            <input type="search" value={query} placeholder="过滤关键字…" aria-label="过滤日志关键字"
              onChange={event => setQuery(event.target.value)} />
          </label>
          <Toggle checked={alertsOnly} onChange={setAlertsOnly}>仅错误/警告</Toggle>
        </div>
        <span>{keyword || alertsOnly ? `${visibleLines.length} / ${lines.length}` : `${lines.length} / 300`}</span>
      </header>
      {visibleLines.length ? <div ref={panel} className="log-stream" role="log" tabIndex={0} onScroll={event => {
        const element = event.currentTarget;
        stick.current = element.scrollHeight - element.scrollTop - element.clientHeight < 25;
      }}>
        {visibleLines.map((line, index) => <div key={index} className="log-line" data-level={logLevel(line)}>{line}</div>)}
      </div> : <Empty icon={<Terminal size={23} />} title={lines.length ? "无匹配日志" : "暂无日志"} detail={lines.length ? "尝试放宽搜索条件或关闭错误筛选。" : "本机模型启动后，运行输出会显示在这里。"} />}
    </section>
  </>;
}

createRoot(document.getElementById("root")!).render(<App />);
