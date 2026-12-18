import { memo, useCallback, useEffect, useState, type FormEvent } from "react";
import { BookOpen, Braces, FolderOpen, Globe, Plug, Plus, RefreshCw, Settings2 } from "lucide-react";
import {
  commands, engineReady, searchAttemptStates, sortedEngines, toError,
  type EngineTestReport, type McpServer, type McpServerConfig, type McpTool, type Skill, type WebSearchConfig,
} from "./api";
import { Button, Disclosure, Head, Loading, Modal, Toggle } from "./ui";
import { EngineConfigModal, TestReportView } from "./searchConfig";

const states = { disabled: "已停用", idle: "待连接", connecting: "连接中", connected: "已连接", error: "连接失败" };

function SearchSettings({ search, searchChanged }: { search: WebSearchConfig; searchChanged: (config: WebSearchConfig) => void }) {
  const [configOpen, setConfigOpen] = useState(false);
  const [query, setQuery] = useState("OpenAI 官方新闻");
  const [report, setReport] = useState<EngineTestReport>();
  const [busy, setBusy] = useState<"toggle" | "test">();
  const [error, setError] = useState("");
  const ready = sortedEngines(search.engines).filter(engineReady);
  async function toggle(enabled: boolean) {
    setBusy("toggle");
    setError("");
    try { searchChanged(await commands.saveWebSearch({ ...search, enabled })); }
    catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  async function test() {
    setBusy("test");
    setError("");
    setReport(undefined);
    try { setReport(await commands.testWebSearch(search, query)); }
    catch (cause) { setError(toError(cause)); }
    finally { setBusy(undefined); }
  }
  return <section className="source-form plugin-section">
    <div className="section-heading"><Globe size={17} /><h2>联网搜索</h2></div>
    <Toggle checked={search.enabled} onChange={enabled => void toggle(enabled)}>允许内置 Agent 联网搜索</Toggle>
    <div className="chain-preview">
      <span className="muted-small">生效降级链：</span>
      {ready.length
        ? ready.map((engine, index) => <span key={engine.id} className="chain-chip">{index + 1}. {engine.name}</span>)
        : <span className="chain-chip" data-empty>暂无可用引擎</span>}
    </div>
    <p className="muted-small">引擎启停、优先级、Key 与自定义 HTTP JSON 源都在「搜索引擎配置」里维护，保存后对话内立即生效。</p>
    <div className="actions">
      <Button onClick={() => setConfigOpen(true)}><Settings2 size={15} />搜索引擎配置</Button>
      <label className="muted-small">测试关键词<input value={query} onChange={event => setQuery(event.target.value)} /></label>
      <Button disabled={!search.enabled || !query.trim() || !!busy} onClick={() => void test()}>{busy === "test" && <Loading />}试跑降级链</Button>
    </div>
    {report && <TestReportView report={report} />}
    {error && <p className="inline-error" role="alert">{error}</p>}
    {configOpen && <EngineConfigModal search={search} searchChanged={searchChanged} close={() => setConfigOpen(false)} />}
  </section>;
}

function SkillEditor({ skill, initialSource, close, saved }: { skill: Skill; initialSource: string; close: () => void; saved: (skill: Skill) => void }) {
  const [source, setSource] = useState(initialSource);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  async function save(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    try { saved(await commands.saveSkill(skill.id, source)); close(); }
    catch (error) { setError(toError(error)); }
    finally { setBusy(false); }
  }
  return <Modal title={skill.name} close={close} side>
    <form className="plugin-form" onSubmit={event => void save(event)}>
      <label>SKILL.md 原文<textarea className="plugin-source" rows={19} value={source} onChange={event => setSource(event.target.value)} /></label>
      {error && <p role="alert" className="inline-error">{error}</p>}
      <div className="form-end"><Button kind="primary" type="submit" disabled={busy || source === initialSource}>保存 Skill</Button></div>
    </form>
  </Modal>;
}

const blank: McpServerConfig = {
  id: "", name: "", enabled: false, transport: "stdio", command: null, args: [], env: {}, url: null, headers: {},
};

function stringMap(source: string, label: string): Record<string, string> {
  const parsed: unknown = JSON.parse(source);
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed) || Object.values(parsed).some(value => typeof value !== "string")) {
    throw new Error(`${label} 必须是键和值均为字符串的 JSON 对象`);
  }
  return parsed as Record<string, string>;
}

function McpEditor({ server, saved, close }: { server: McpServerConfig; saved: (server: McpServer) => void; close: () => void }) {
  const [draft, setDraft] = useState(server);
  const [args, setArgs] = useState(JSON.stringify(server.args, null, 2));
  const [env, setEnv] = useState(JSON.stringify(server.env, null, 2));
  const [headers, setHeaders] = useState(JSON.stringify(server.headers, null, 2));
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function save(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    setError("");
    try {
      const config = { ...draft, id: draft.id.trim(), name: draft.name.trim() };
      if (config.transport === "stdio") {
        const list: unknown = JSON.parse(args);
        if (!Array.isArray(list) || list.some(arg => typeof arg !== "string")) throw new Error("启动参数必须是 JSON 字符串数组");
        config.args = list;
        config.env = stringMap(env, "环境变量");
      } else {
        config.headers = stringMap(headers, "请求头");
      }
      saved(await commands.upsertMcp(config));
      close();
    } catch (error) { setError(toError(error)); }
    finally { setBusy(false); }
  }
  return <Modal title={server.id ? "编辑 MCP Server" : "添加 MCP Server"} close={close}>
    <form className="plugin-form" onSubmit={event => void save(event)}>
      <div className="form-grid">
        <label>Server ID<input required readOnly={!!server.id} value={draft.id} onChange={event => setDraft({ ...draft, id: event.target.value })} /></label>
        <label>名称<input required value={draft.name} onChange={event => setDraft({ ...draft, name: event.target.value })} /></label>
        <label>传输<select value={draft.transport} onChange={event => setDraft({ ...draft, transport: event.target.value as McpServerConfig["transport"] })}>
          <option value="stdio">stdio</option><option value="http">Streamable HTTP</option>
        </select></label>
        {draft.transport === "stdio" ? <>
          <label>启动命令<input required placeholder="npx" value={draft.command ?? ""} onChange={event => setDraft({ ...draft, command: event.target.value })} /></label>
          <label className="wide">启动参数（JSON 数组）<textarea rows={4} value={args} onChange={event => setArgs(event.target.value)} /></label>
          <label className="wide">环境变量（JSON 对象）<textarea rows={4} value={env} onChange={event => setEnv(event.target.value)} /></label>
        </> : <>
          <label>MCP URL<input type="url" required placeholder="https://example.com/mcp" value={draft.url ?? ""} onChange={event => setDraft({ ...draft, url: event.target.value })} /></label>
          <label className="wide">HTTP 请求头（JSON 对象）<textarea rows={4} value={headers} onChange={event => setHeaders(event.target.value)} /></label>
        </>}
      </div>
      <Toggle disabled={busy} checked={draft.enabled} onChange={enabled => setDraft({ ...draft, enabled })}>保存后启用</Toggle>
      {error && <p role="alert" className="inline-error">{error}</p>}
      <div className="form-end"><Button kind="primary" type="submit" disabled={busy}>{busy && <Loading />}保存 Server</Button></div>
    </form>
  </Modal>;
}

function ImportMcp({ close, imported }: { close: () => void; imported: () => Promise<void> }) {
  const [contents, setContents] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  async function submit(event: FormEvent) {
    event.preventDefault();
    setBusy(true);
    try { await commands.importMcp(contents); await imported(); close(); }
    catch (error) { setError(toError(error)); }
    finally { setBusy(false); }
  }
  return <Modal title="导入 MCP 配置" close={close}>
    <form className="plugin-form" onSubmit={event => void submit(event)}>
      <label>Claude / Cursor JSON<textarea rows={9} value={contents} onChange={event => setContents(event.target.value)} placeholder='{"mcpServers":{"example":{"command":"npx","args":["-y","…"]}}}' /></label>
      <p className="muted-small">未注明启用状态的 Server 可在导入后手动启用。</p>
      {error && <p className="inline-error" role="alert">{error}</p>}
      <div className="form-end"><Button type="submit" kind="primary" disabled={busy || !contents.trim()}>导入</Button></div>
    </form>
  </Modal>;
}

function ToolSchema({ id, name }: { id: string; name: string }) {
  const [schema, setSchema] = useState<string>();
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    void commands.mcpSchema(id, name).then(value => {
      if (current) setSchema(JSON.stringify(value, null, 2));
    }, error => { if (current) setError(toError(error)); });
    return () => { current = false; };
  }, [id, name]);
  if (error) return <p className="inline-error">{error}</p>;
  return schema === undefined ? <Loading /> : <pre>{schema}</pre>;
}

function McpTools({ id, revision }: { id: string; revision: number }) {
  const [list, setList] = useState<McpTool[]>();
  const [query, setQuery] = useState("");
  const [error, setError] = useState("");
  useEffect(() => {
    let current = true;
    setError("");
    void commands.mcpTools(id).then(items => {
      if (current) setList(items);
    }, error => { if (current) setError(toError(error)); });
    return () => { current = false; };
  }, [id, revision]);
  if (error) return <p className="inline-error">{error}</p>;
  if (!list) return <Loading />;
  const filter = query.trim().toLowerCase();
  const items = list.filter(tool => tool.name.toLowerCase().includes(filter));
  return <>
    {list.length > 8 && <input type="search" aria-label="筛选工具" placeholder="筛选工具名称…" value={query} onChange={event => setQuery(event.target.value)} />}
    <div className="plugin-tool-list">
      {items.length === 0 && <p className="muted-small">没有匹配的工具。</p>}
      {items.map(tool => <Disclosure key={tool.name} label={<code>{tool.name}</code>} content={() => <>
        {tool.description && <p className="muted-small">{tool.description}</p>}
        <ToolSchema key={revision} id={id} name={tool.name} />
      </>} />)}
    </div>
  </>;
}

export default memo(function PluginsPage({ search, searchChanged }: { search: WebSearchConfig; searchChanged: (config: WebSearchConfig) => void }) {
  const [skills, setSkills] = useState<Skill[]>([]);
  const [servers, setServers] = useState<McpServer[]>([]);
  const [skillEdit, setSkillEdit] = useState<{ skill: Skill; source: string }>();
  const [mcpEdit, setMcpEdit] = useState<McpServerConfig>();
  const [importing, setImporting] = useState(false);
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [revision, setRevision] = useState(0);
  const refresh = useCallback(async () => {
    const results = await Promise.allSettled([commands.listSkills(), commands.listMcp()]);
    if (results[0].status === "fulfilled") setSkills(results[0].value);
    if (results[1].status === "fulfilled") setServers(results[1].value);
    const failures = results.filter(result => result.status === "rejected");
    setError(failures.map(result => toError(result.reason)).join(" · "));
    setRevision(previous => previous + 1);
  }, []);
  useEffect(() => { void refresh(); }, [refresh]);
  const replaceServer = (server: McpServer) => {
    setServers(current => current.some(item => item.id === server.id)
      ? current.map(item => item.id === server.id ? server : item) : [...current, server]);
    setRevision(previous => previous + 1);
  };
  async function perform(id: string, task: () => Promise<unknown>) {
    setBusy(id);
    setError("");
    try { await task(); }
    catch (error) { setError(toError(error)); }
    finally { setBusy(""); }
  }
  return <>
    <Head code="NERV // AGENT PLUGINS" title="技能与插件" subtitle="配置 Agent 可用的联网搜索、Skills 和 MCP Server。" actions={<Button disabled={!!busy} onClick={() => void perform("refresh", refresh)}><RefreshCw size={16} />刷新</Button>} />
    <div className="page-content">
      {error && <p className="inline-error" role="alert">{error}</p>}
      <div className="plugin-grid">
        <SearchSettings search={search} searchChanged={searchChanged} />
        <section className="source-form plugin-section">
          <div className="section-heading plugin-heading"><BookOpen size={17} /><h2>Skills</h2>
            <Button disabled={!!busy} onClick={() => void perform("folder", commands.openSkillsDir)}><FolderOpen size={15} />打开 Skills 文件夹</Button>
          </div>
          {!skills.length && <p className="muted-small">把 SKILL.md 放进 Skills 文件夹的子目录，再刷新列表。</p>}
          {skills.map(skill => <div className="plugin-row" key={skill.id}>
            <div><strong>{skill.name}</strong><p>{skill.description || skill.id}</p></div>
            {skill.always_on ? <small>常驻</small> :
              <Toggle checked={skill.active} disabled={!!busy || !skill.valid} onChange={active => void perform(skill.id, async () => {
                await commands.toggleSkill(skill.id, active);
                setSkills(current => current.map(item => item.id === skill.id ? { ...item, active } : item));
              })}>激活</Toggle>}
            <Button disabled={!!busy} onClick={() => void perform(skill.id, async () => {
              setSkillEdit({ skill, source: await commands.skillSource(skill.id) });
            })}>查看 / 编辑</Button>
          </div>)}
        </section>
      </div>
      <section className="source-form plugin-section">
        <div className="section-heading plugin-heading"><Plug size={17} /><h2>MCP Server</h2>
          <Button onClick={() => setImporting(true)}><Braces size={15} />粘贴 JSON 导入</Button>
          <Button onClick={() => setMcpEdit(blank)}><Plus size={15} />添加 Server</Button>
        </div>
        {!servers.length && <p className="muted-small">添加 stdio 或 Streamable HTTP Server。</p>}
        {servers.map(server => <div className="plugin-server" key={server.id}>
          <div className="plugin-row">
            <div><strong><i className={`state-dot ${server.status === "connected" ? "running" : server.status === "connecting" ? "starting" : "stopped"}`} /> {server.name}</strong>
              <p>{server.transport} · {busy === server.id ? "处理中" : states[server.status]} · {server.tool_count} 个工具</p></div>
            <Toggle checked={server.enabled} disabled={!!busy} onChange={enabled => void perform(server.id, async () => {
              replaceServer(await commands.toggleMcp(server.id, enabled));
            })}>启用</Toggle>
            <Button disabled={!server.enabled || !!busy} onClick={() => void perform(server.id, async () => {
              replaceServer(await commands.refreshMcp(server.id));
            })}><RefreshCw size={14} />刷新工具</Button>
            <Button disabled={!!busy} onClick={() => void perform(server.id, async () => {
              setMcpEdit(await commands.mcpConfig(server.id));
            })}>编辑</Button>
            <Button kind="danger" disabled={!!busy} onClick={() => void perform(server.id, async () => {
              await commands.deleteMcp(server.id);
              setServers(current => current.filter(item => item.id !== server.id));
            })}>移除</Button>
          </div>
          {server.error && <p className="inline-error">{server.error}</p>}
          {server.tool_count > 0 && <Disclosure className="plugin-tools" label={`已挂载工具 · ${server.tool_count}`}
            content={() => <McpTools id={server.id} revision={revision} />} />}
        </div>)}
      </section>
    </div>
    {skillEdit && <SkillEditor skill={skillEdit.skill} initialSource={skillEdit.source} close={() => setSkillEdit(undefined)}
      saved={skill => setSkills(current => current.map(item => item.id === skill.id ? skill : item))} />}
    {mcpEdit && <McpEditor server={mcpEdit} close={() => setMcpEdit(undefined)} saved={replaceServer} />}
    {importing && <ImportMcp close={() => setImporting(false)} imported={refresh} />}
  </>;
});
