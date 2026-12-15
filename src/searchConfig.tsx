import { useState, type FormEvent } from "react";
import { ArrowDown, ArrowUp, ClipboardPaste, Download, FlaskConical, Pencil, Play, Plus, RotateCcw, Trash2 } from "lucide-react";
import {
  commands, engineReady, engineTypeNames, proxyModeNames, searchAttemptStates, sortedEngines, toError,
  type EngineTestReport, type ProxyMode, type SearchEngineEntry, type SearchEngineType, type WebSearchConfig,
} from "./api";
import { Button, CopyButton, Disclosure, Loading, Modal, Toggle } from "./ui";

const ENGINE_ID_PATTERN = /^[A-Za-z0-9_-]+$/;

export function blankEngine(): SearchEngineEntry {
  return {
    id: "", name: "", type: "http_json", builtin: false, enabled: true, priority: 99,
    proxy_mode: "system", timeout_ms: 0, api_key: "", requires_key: false,
    request: { method: "POST", url: "", query_params: {}, headers: { "Content-Type": "application/json" }, body: { query: "{{query}}" } },
    response_map: { items: "", title: "title", url: "url", snippet: "snippet", fallback_snippet: "", published_at: "" },
  };
}

/** 宽松归一化导入的引擎对象：补齐缺失字段，容忍部分字段缺失。 */
export function normalizeEngine(raw: unknown, fallbackPriority: number): SearchEngineEntry {
  if (!raw || typeof raw !== "object") throw new Error("引擎配置必须是 JSON 对象");
  const source = raw as Record<string, unknown>;
  const id = typeof source.id === "string" ? source.id.trim() : "";
  const name = typeof source.name === "string" && source.name.trim() ? source.name.trim() : id;
  if (!ENGINE_ID_PATTERN.test(id)) throw new Error(`引擎 ID 无效：${id || "（空）"}（仅限字母数字 - _）`);
  const type = (["http_json", "builtin_bing_cn", "builtin_ddg"] as const).includes(source.type as SearchEngineType)
    ? source.type as SearchEngineType : "http_json";
  const proxy = source.proxy_mode === "direct" ? "direct" : "system";
  const request = (source.request ?? {}) as Record<string, unknown>;
  const base = blankEngine();
  const headers: Record<string, string> = {};
  if (request.headers && typeof request.headers === "object") {
    for (const [key, value] of Object.entries(request.headers as Record<string, unknown>)) {
      if (typeof value === "string") headers[key] = value;
    }
  }
  const query_params: Record<string, unknown> = {};
  if (request.query_params && typeof request.query_params === "object") {
    for (const [key, value] of Object.entries(request.query_params as Record<string, unknown>)) {
      query_params[key] = value;
    }
  }
  const map = (source.response_map ?? {}) as Record<string, unknown>;
  const text = (key: string, fallback: string) => typeof map[key] === "string" ? map[key] as string : fallback;
  return {
    id, name, type, builtin: source.builtin === true,
    enabled: source.enabled !== false,
    priority: typeof source.priority === "number" && source.priority > 0 ? Math.round(source.priority) : fallbackPriority,
    proxy_mode: proxy as ProxyMode,
    timeout_ms: typeof source.timeout_ms === "number" ? Math.round(source.timeout_ms) : 0,
    api_key: typeof source.api_key === "string" ? source.api_key : "",
    requires_key: source.requires_key === true,
    request: {
      method: request.method === "GET" ? "GET" : "POST",
      url: typeof request.url === "string" ? request.url : "",
      query_params, headers,
      body: request.body ?? { query: "{{query}}" },
    },
    response_map: {
      items: text("items", ""), title: text("title", "title"), url: text("url", "url"),
      snippet: text("snippet", "snippet"), fallback_snippet: text("fallback_snippet", ""),
      published_at: text("published_at", ""),
    },
  };
}

/** 与 EVA-Pet 互通的导出格式：统一 schema 顶层字段 + engines[]；默认脱敏隐藏 api_key。 */
export function exportConfigText(config: WebSearchConfig, keepKeys: boolean): string {
  return JSON.stringify({
    schema_version: config.schema_version || 1,
    enabled: config.enabled,
    proxy_url: config.proxy_url,
    timeout_ms: config.timeout_ms,
    jina_reader_enabled: config.jina_reader_enabled,
    jina_reader_prefix: config.jina_reader_prefix,
    engines: sortedEngines(config.engines).map(engine => keepKeys ? engine : { ...engine, api_key: "" }),
  }, null, 2);
}

/** 解析粘贴内容：支持完整配置（engines 数组 + 全局字段）、引擎数组或单个引擎对象。 */
export function parseImport(text: string): { engines: SearchEngineEntry[]; global: Partial<WebSearchConfig> | null } {
  const parsed: unknown = JSON.parse(text);
  if (Array.isArray(parsed)) {
    return { engines: parsed.map((item, index) => normalizeEngine(item, index + 1)), global: null };
  }
  if (parsed && typeof parsed === "object" && Array.isArray((parsed as Record<string, unknown>).engines)) {
    const config = parsed as Record<string, unknown>;
    const engines = (config.engines as unknown[]).map((item, index) => normalizeEngine(item, index + 1));
    const global = ["enabled", "proxy_url", "timeout_ms", "jina_reader_enabled", "jina_reader_prefix"]
      .reduce((acc, key) => {
        if (config[key] !== undefined) (acc as Record<string, unknown>)[key] = config[key];
        return acc;
      }, {} as Partial<WebSearchConfig>);
    return { engines, global: Object.keys(global).length ? global : null };
  }
  return { engines: [normalizeEngine(parsed, 1)], global: null };
}

export function TestReportView({ report, showRaw = false }: { report: EngineTestReport; showRaw?: boolean }) {
  return <div className="engine-test-report">
    <p className="plugin-report">
      命中 <strong>{report.engine_name}</strong>{report.degraded && "（已降级）"} · {report.results.length} 条 · {report.elapsed_ms} ms
    </p>
    {report.attempts.length > 1 && <ul className="plugin-attempts">{report.attempts.map(attempt =>
      <li key={attempt.engine_id} data-status={attempt.status}>
        <code>{attempt.engine_name}</code>{searchAttemptStates[attempt.status]} · {attempt.message} · {attempt.elapsed_ms} ms
      </li>)}</ul>}
    {report.results.length ? <ul className="plugin-results">{report.results.slice(0, 3).map(result =>
      <li key={result.url}><strong>{result.title || result.url}</strong><small>{result.url}</small><p>{result.snippet}</p></li>)}</ul>
      : <p className="muted-small">未返回搜索结果。</p>}
    {showRaw && !!report.raw_preview && <Disclosure className="engine-raw" label="原始响应（已脱敏，≤4KB）"
      content={() => <pre>{report.raw_preview}</pre>} />}
  </div>;
}

function jsonField(label: string, value: unknown, onChange: (text: string) => void) {
  return <label className="wide">{label}（JSON）<textarea rows={4} value={JSON.stringify(value, null, 2)}
    onChange={event => onChange(event.target.value)} /></label>;
}

/** 单引擎编辑弹窗：支持任意 http_json 请求模板 / 响应映射，并可在线试跑（含脱敏原始响应）。 */
function EngineEditor({ engine, globalDraft, isNew, saved, close }: {
  engine: SearchEngineEntry;
  globalDraft: WebSearchConfig;
  isNew: boolean;
  saved: (engine: SearchEngineEntry) => void;
  close: () => void;
}) {
  const [draft, setDraft] = useState(engine);
  const [queryParams, setQueryParams] = useState(JSON.stringify(engine.request.query_params, null, 2));
  const [headers, setHeaders] = useState(JSON.stringify(engine.request.headers, null, 2));
  const [body, setBody] = useState(JSON.stringify(engine.request.body, null, 2));
  const [query, setQuery] = useState("OpenAI 官方新闻");
  const [report, setReport] = useState<EngineTestReport>();
  const [busy, setBusy] = useState<"save" | "test">();
  const [error, setError] = useState("");
  const keyMissing = draft.requires_key && !draft.api_key.trim();
  async function submit(event: FormEvent) {
    event.preventDefault();
    setError("");
    let next = { ...draft, id: draft.id.trim(), name: draft.name.trim() || draft.id.trim() };
    try {
      if (!ENGINE_ID_PATTERN.test(next.id)) throw new Error("引擎 ID 只能包含字母、数字、连字符和下划线");
      const params: unknown = JSON.parse(queryParams || "{}");
      const headerMap: unknown = JSON.parse(headers || "{}");
      const bodyValue: unknown = next.request.method === "GET" ? (body.trim() ? JSON.parse(body) : null) : JSON.parse(body || "null");
      if (!params || typeof params !== "object" || Array.isArray(params)) throw new Error("query_params 必须是 JSON 对象");
      if (!headerMap || typeof headerMap !== "object" || Array.isArray(headerMap)
        || Object.values(headerMap).some(value => typeof value !== "string")) throw new Error("headers 必须是键值均为字符串的 JSON 对象");
      next = { ...next, request: { ...next.request, query_params: params as Record<string, unknown>, headers: headerMap as Record<string, string>, body: bodyValue } };
      setBusy("save");
      saved(next);
      close();
    } catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  async function test() {
    setBusy("test");
    setError("");
    setReport(undefined);
    try { setReport(await commands.testWebSearch(globalDraft, query, draft)); }
    catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  return <Modal title={isNew ? "添加搜索引擎" : `编辑引擎 · ${engine.name}`} close={close}>
    <form className="plugin-form" onSubmit={event => void submit(event)}>
      <div className="form-grid">
        <label>引擎 ID<input required readOnly={!isNew && draft.builtin} placeholder="my_engine" value={draft.id}
          onChange={event => setDraft({ ...draft, id: event.target.value })} /></label>
        <label>名称<input required value={draft.name} onChange={event => setDraft({ ...draft, name: event.target.value })} /></label>
        <label>类型<select value={draft.type} disabled={!isNew && draft.builtin}
          onChange={event => setDraft({ ...draft, type: event.target.value as SearchEngineType })}>
          {(Object.keys(engineTypeNames) as SearchEngineType[]).map(type =>
            <option key={type} value={type} disabled={type !== "http_json" && !(draft.builtin && draft.type === type)}>{engineTypeNames[type]}</option>)}
        </select></label>
        <label>代理模式<select value={draft.proxy_mode}
          onChange={event => setDraft({ ...draft, proxy_mode: event.target.value as ProxyMode })}>
          {(Object.keys(proxyModeNames) as ProxyMode[]).map(mode => <option key={mode} value={mode}>{proxyModeNames[mode]}</option>)}
        </select></label>
        <label>超时（毫秒，0 跟随全局）<input type="number" min={0} max={60000} step={500} value={draft.timeout_ms}
          onChange={event => setDraft({ ...draft, timeout_ms: Number(event.target.value) || 0 })} /></label>
        <label>请求方法（http_json）<select value={draft.request.method}
          onChange={event => setDraft({ ...draft, request: { ...draft.request, method: event.target.value as "GET" | "POST" } })}>
          <option value="GET">GET</option><option value="POST">POST</option>
        </select></label>
        <label className="wide">请求 URL（http_json，支持内网地址）<input type="url" placeholder="https://api.example.com/search"
          value={draft.request.url} onChange={event => setDraft({ ...draft, request: { ...draft.request, url: event.target.value } })} /></label>
        {jsonField("query_params", draft.request.query_params, () => setQueryParams)}
        {draft.request.method === "POST" && jsonField("headers", draft.request.headers, setHeaders)}
        {draft.request.method === "POST" && jsonField("body（可用 {{query}} / {{limit}} / {{api_key}}，{{limit}} 独立赋值时保留整数）", draft.request.body, setBody)}
        <label className="wide">响应映射 · 结果数组路径（items）<input value={draft.response_map.items} placeholder="data.webPages.value"
          onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, items: event.target.value } })} /></label>
        <label>title 路径<input value={draft.response_map.title} onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, title: event.target.value } })} /></label>
        <label>url 路径<input value={draft.response_map.url} onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, url: event.target.value } })} /></label>
        <label>snippet 路径<input value={draft.response_map.snippet} onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, snippet: event.target.value } })} /></label>
        <label>fallback_snippet 路径<input value={draft.response_map.fallback_snippet} onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, fallback_snippet: event.target.value } })} /></label>
        <label>published_at 路径<input value={draft.response_map.published_at} onChange={event => setDraft({ ...draft, response_map: { ...draft.response_map, published_at: event.target.value } })} /></label>
      </div>
      <div className="engine-toggles">
        <Toggle checked={draft.enabled} onChange={enabled => setDraft({ ...draft, enabled })}>启用该引擎</Toggle>
        <Toggle checked={draft.requires_key} onChange={requires_key => setDraft({ ...draft, requires_key })}>需要 API Key</Toggle>
      </div>
      {draft.requires_key && <label>API Key<input type="password" autoComplete="off" value={draft.api_key}
        onChange={event => setDraft({ ...draft, api_key: event.target.value })} /></label>}
      <div className="engine-inline-test">
        <input aria-label="试跑关键词" value={query} onChange={event => setQuery(event.target.value)} />
        <Button disabled={!query.trim() || !!busy || !engineReady({ ...draft, enabled: true })} onClick={() => void test()}>
          {busy === "test" && <Loading />}<FlaskConical size={14} />试跑此引擎
        </Button>
      </div>
      {report && <TestReportView report={report} showRaw />}
      {keyMissing && <p className="inline-error" role="alert">该引擎已声明需要 API Key：未填写 Key 时运行中会被自动跳过</p>}
      {error && <p className="inline-error" role="alert">{error}</p>}
      <div className="form-end"><Button kind="primary" type="submit" disabled={!!busy}>{busy === "save" && <Loading />}保存引擎</Button></div>
    </form>
  </Modal>;
}

function ImportEngines({ applied, close }: { applied: (text: string) => void; close: () => void }) {
  const [text, setText] = useState("");
  const [error, setError] = useState("");
  function submit(event: FormEvent) {
    event.preventDefault();
    setError("");
    try {
      if (!text.trim()) throw new Error("请粘贴引擎或配置 JSON");
      parseImport(text);
      applied(text);
      close();
    } catch (cause) { setError(toError(cause)); }
  }
  return <Modal title="粘贴 JSON 导入引擎" close={close}>
    <form className="plugin-form" onSubmit={event => void submit(event)}>
      <label>引擎 / 引擎数组 / 完整配置<textarea rows={12} value={text} onChange={event => setText(event.target.value)}
        placeholder='{"id":"langsearch","name":"LangSearch","type":"http_json",…}' /></label>
      <p className="muted-small">相同 ID 的引擎会被覆盖；完整配置会同时应用全局代理与 Jina 设置。默认导入的 Key 为空时请自行补填。</p>
      {error && <p className="inline-error" role="alert">{error}</p>}
      <div className="form-end"><Button kind="primary" type="submit" disabled={!text.trim()}>解析并导入</Button></div>
    </form>
  </Modal>;
}

/** 搜索引擎配置弹窗：plugins 设置页与对话测试页共用的唯一配置入口。 */
export function EngineConfigModal({ search, searchChanged, close }: {
  search: WebSearchConfig;
  searchChanged: (config: WebSearchConfig) => void;
  close: () => void;
}) {
  const [draft, setDraft] = useState<WebSearchConfig>(search);
  const [editing, setEditing] = useState<{ engine: SearchEngineEntry; isNew: boolean }>();
  const [importing, setImporting] = useState(false);
  const [query, setQuery] = useState("OpenAI 官方新闻");
  const [report, setReport] = useState<EngineTestReport>();
  const [keepKeys, setKeepKeys] = useState(false);
  const [busy, setBusy] = useState<"save" | "test" | "builtin">();
  const [error, setError] = useState("");
  const engines = sortedEngines(draft.engines);
  const ready = engines.filter(engineReady);
  const maxPriority = engines.reduce((max, engine) => Math.max(max, engine.priority), 0);
  function mutate(update: (current: WebSearchConfig) => WebSearchConfig) {
    setDraft(current => update(current));
    setReport(undefined);
  }
  function move(engine: SearchEngineEntry, offset: -1 | 1) {
    mutate(current => {
      const list = sortedEngines(current.engines);
      const index = list.findIndex(item => item.id === engine.id);
      const target = list[index + offset];
      if (!target) return current;
      const priorities = new Map(list.map(item => [item.id, item.priority]));
      priorities.set(engine.id, target.priority);
      priorities.set(target.id, engine.priority);
      return { ...current, engines: current.engines.map(item => ({ ...item, priority: priorities.get(item.id) ?? item.priority })) };
    });
  }
  function remove(engine: SearchEngineEntry) {
    mutate(current => ({ ...current, engines: current.engines.filter(item => item.id !== engine.id) }));
  }
  function toggleEnabled(engine: SearchEngineEntry, enabled: boolean) {
    mutate(current => ({ ...current, engines: current.engines.map(item => item.id === engine.id ? { ...item, enabled } : item) }));
  }
  function saveEngine(engine: SearchEngineEntry) {
    mutate(current => {
      const exists = current.engines.some(item => item.id === engine.id);
      return {
        ...current,
        engines: exists
          ? current.engines.map(item => item.id === engine.id ? engine : item)
          : [...current.engines, engine],
      };
    });
  }
  async function restoreBuiltins() {
    setBusy("builtin");
    setError("");
    try {
      const presets = await commands.builtinSearchEngines();
      mutate(current => {
        const missing = presets.filter(preset => !current.engines.some(engine => engine.id === preset.id));
        return missing.length ? { ...current, engines: [...current.engines, ...missing] } : current;
      });
    } catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  function applyImport(text: string) {
    mutate(current => {
      const { engines: imported, global } = parseImport(text);
      const merged = [...current.engines];
      for (const engine of imported) {
        const index = merged.findIndex(item => item.id === engine.id);
        if (index === -1) merged.push(engine);
        else merged[index] = engine;
      }
      return global ? { ...current, ...global, engines: merged } : { ...current, engines: merged };
    });
  }
  async function saveAll(event: FormEvent) {
    event.preventDefault();
    setBusy("save");
    setError("");
    try {
      searchChanged(await commands.saveWebSearch(draft));
      close();
    } catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  async function testChain() {
    setBusy("test");
    setError("");
    setReport(undefined);
    try { setReport(await commands.testWebSearch(draft, query)); }
    catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  return <>
    <Modal title="搜索引擎配置" close={close} side>
      <form className="plugin-form" onSubmit={event => void saveAll(event)}>
        <Toggle checked={draft.enabled} onChange={enabled => mutate(current => ({ ...current, enabled }))}>允许内置 Agent 联网搜索</Toggle>
        <div className="chain-preview">
          <span className="muted-small">当前生效降级链：</span>
          {ready.length
            ? ready.map((engine, index) => <span key={engine.id} className="chain-chip">{index + 1}. {engine.name}</span>)
            : <span className="chain-chip" data-empty>暂无可用引擎</span>}
        </div>
        <div className="form-grid">
          <label>全局代理地址（可选，system 模式优先使用）<input type="url" placeholder="http://127.0.0.1:7890" value={draft.proxy_url}
            onChange={event => mutate(current => ({ ...current, proxy_url: event.target.value }))} /></label>
          <label>默认单引擎超时（毫秒）<input type="number" min={1000} max={60000} step={500} value={draft.timeout_ms}
            onChange={event => mutate(current => ({ ...current, timeout_ms: Number(event.target.value) || 10000 }))} /></label>
        </div>
        <Toggle checked={draft.jina_reader_enabled} onChange={enabled => mutate(current => ({ ...current, jina_reader_enabled: enabled }))}>
          网页正文优先用 Jina Reader 抓取（5 秒超时，失败自动回落本地抓取）
        </Toggle>
        {draft.jina_reader_enabled && <label>Jina Reader 前缀<input value={draft.jina_reader_prefix}
          onChange={event => mutate(current => ({ ...current, jina_reader_prefix: event.target.value }))} /></label>}

        <div className="section-heading engine-heading"><h3>引擎列表</h3>
          <Button disabled={!!busy} onClick={() => setEditing({ engine: { ...blankEngine(), priority: maxPriority + 1 }, isNew: true })}><Plus size={14} />添加引擎</Button>
          <Button disabled={!!busy} onClick={() => void restoreBuiltins()}><RotateCcw size={14} />恢复内置预设</Button>
          <Button disabled={!!busy} onClick={() => setImporting(true)}><ClipboardPaste size={14} />粘贴导入</Button>
        </div>
        <div className="engine-list">
          {engines.map(engine => <div className="engine-row" key={engine.id} data-ready={engineReady(engine)}>
            <Toggle checked={engine.enabled} onChange={enabled => toggleEnabled(engine, enabled)}><span aria-label="启用该引擎" /></Toggle>
            <div className="engine-meta">
              <strong>{engine.name}</strong>
              <small><code>{engine.id}</code> · {engineTypeNames[engine.type]} · {proxyModeNames[engine.proxy_mode]}
                {engine.requires_key ? (engine.api_key ? " · 已配置 Key" : " · 缺少 Key") : " · 免 Key"}
                {!engineReady(engine) && engine.enabled && " · 前置未满足"}</small>
            </div>
            <div className="engine-actions">
              <Button kind="quiet" aria-label={`上移 ${engine.name}`} title="上移" disabled={engines[0]?.id === engine.id} onClick={() => move(engine, -1)}><ArrowUp size={14} /></Button>
              <Button kind="quiet" aria-label={`下移 ${engine.name}`} title="下移" disabled={engines.at(-1)?.id === engine.id} onClick={() => move(engine, 1)}><ArrowDown size={14} /></Button>
              <Button kind="quiet" aria-label={`编辑 ${engine.name}`} title="编辑" onClick={() => setEditing({ engine: { ...engine }, isNew: false })}><Pencil size={14} /></Button>
              <Button kind="quiet" aria-label={`克隆 ${engine.name}`} title="克隆" onClick={() => setEditing({
                engine: { ...engine, id: `${engine.id}_copy`, name: `${engine.name} 副本`, builtin: false, priority: maxPriority + 1 }, isNew: true,
              })}><Plus size={14} /></Button>
              <Button kind="quiet" aria-label={`删除 ${engine.name}`} title="删除" onClick={() => remove(engine)}><Trash2 size={14} /></Button>
            </div>
          </div>)}
          {!engines.length && <p className="muted-small">暂无引擎，可添加自定义引擎或恢复内置预设。</p>}
        </div>

        <Disclosure className="engine-io" label="导入 / 导出配置" content={() => <>
          <div className="engine-toggles">
            <Toggle checked={keepKeys} onChange={setKeepKeys}>导出内容包含 API Key（默认脱敏隐藏）</Toggle>
          </div>
          <div className="form-end">
            <CopyButton text={exportConfigText(draft, keepKeys)} label={keepKeys ? "复制全部配置（含 Key）" : "复制全部配置（脱敏）"} />
            <Button onClick={() => setImporting(true)}><ClipboardPaste size={15} />粘贴 JSON 导入</Button>
          </div>
          <pre className="engine-export">{exportConfigText(draft, keepKeys)}</pre>
          <p className="muted-small"><Download size={12} /> 与 EVA-Pet 使用同一份 JSON 结构，可直接互导。</p>
        </>} />

        <div className="engine-inline-test">
          <input aria-label="整链试跑关键词" value={query} onChange={event => setQuery(event.target.value)} />
          <Button disabled={!query.trim() || !!busy || !draft.enabled} onClick={() => void testChain()}>
            {busy === "test" && <Loading />}<Play size={14} />试跑整条降级链
          </Button>
        </div>
        {report && <TestReportView report={report} />}
        {error && <p className="inline-error" role="alert">{error}</p>}
        <div className="form-end">
          <Button kind="primary" type="submit" disabled={!!busy}>{busy === "save" && <Loading />}保存并生效</Button>
        </div>
      </form>
    </Modal>
    {editing && <EngineEditor engine={editing.engine} globalDraft={draft} isNew={editing.isNew}
      saved={saveEngine} close={() => setEditing(undefined)} />}
    {importing && <ImportEngines applied={applyImport} close={() => setImporting(false)} />}
  </>;
}
