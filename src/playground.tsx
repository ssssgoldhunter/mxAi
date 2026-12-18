import { memo, useEffect, useLayoutEffect, useRef, useState, type FormEvent } from "react";
import { isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { BookOpen, ChevronRight, FolderOpen, Globe, ImagePlus, MessagesSquare, Plug, RefreshCw, Send, Settings2, Square, Trash2, X } from "lucide-react";
import { catalog, commands, gatewayUrl, toError, type AgentStep, type CatalogModel, type WebSearchConfig } from "./api";
import { Markdown } from "./markdown";
import { Button, CopyButton, Disclosure, Empty, Head, Loading, Modal } from "./ui";
import { EngineConfigModal } from "./searchConfig";

type ImageAttachment = { file: File; url: string };
type ReplyMetrics = { ttftMs?: number; elapsedMs: number; tokens: number; estimated: boolean; tokPerSec?: number };
type Message = {
  role: "user" | "assistant";
  content: string;
  reasoning?: string;
  images?: ImageAttachment[];
  steps?: AgentStep[];
  webRequested?: boolean;
  metrics?: ReplyMetrics;
};
type AgentOptions = { web: boolean; mcp: boolean; skills: boolean; run_id: string; workspace_ticket?: string };
type WorkspaceConfirmation = { id: string; detail: string };
type WebSource = { title: string; url: string; host: string };
const STREAM_RENDER_INTERVAL_MS = 50;
const SESSION_STORAGE_KEY = "mixai-playground-session-v1";
const MAX_PERSISTED_MESSAGES = 40;

function estimateTokens(text: string): number {
  if (!text) return 0;
  let cjk = 0;
  for (const ch of text) {
    if (ch.charCodeAt(0) > 0x2e7f) cjk++;
  }
  const other = text.length - cjk;
  return Math.max(1, Math.round(cjk * 1.25 + other / 3.8));
}

function loadSession(): { model: string; messages: Message[] } {
  try {
    const raw = localStorage.getItem(SESSION_STORAGE_KEY);
    if (!raw) return { model: "", messages: [] };
    const parsed = JSON.parse(raw) as { model?: unknown; messages?: unknown };
    const model = typeof parsed.model === "string" ? parsed.model : "";
    const messages = Array.isArray(parsed.messages)
      ? parsed.messages
          .filter((item): item is Message =>
            typeof item === "object" && item !== null
            && ("role" in item && (item.role === "user" || item.role === "assistant"))
            && ("content" in item && typeof item.content === "string"),
          )
          .slice(-MAX_PERSISTED_MESSAGES)
      : [];
    return { model, messages };
  } catch {
    return { model: "", messages: [] };
  }
}

function saveSession(model: string, messages: Message[]) {
  try {
    if (!messages.length) {
      localStorage.removeItem(SESSION_STORAGE_KEY);
      return;
    }
    const slim = messages.slice(-MAX_PERSISTED_MESSAGES).map(({ role, content, reasoning, webRequested, metrics }) => ({
      role, content, reasoning, webRequested, metrics,
    }));
    const payload = JSON.stringify({ model, messages: slim });
    if (payload.length <= 240_000) localStorage.setItem(SESSION_STORAGE_KEY, payload);
  } catch { /* quota exceeded or private mode */ }
}

function dataUrl(file: File) {
  return new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(new Error("读取图片失败"));
    reader.readAsDataURL(file);
  });
}

async function chatBody(model: string, history: Message[], vision: boolean, agent?: AgentOptions) {
  const messages = await Promise.all(history.map(async ({ role, content, images }) => ({
    role,
    content: vision && images?.length ? [
      ...(content ? [{ type: "text", text: content }] : []),
      ...await Promise.all(images.map(async ({ file }) => ({
        type: "image_url", image_url: { url: await dataUrl(file) },
      }))),
    ] : content,
  })));
  return JSON.stringify({ model, messages, stream: true, mixai_agent: agent });
}

type Delta = { content?: string; reasoning_content?: string; reasoning?: string; thinking?: string };
type StreamUsage = { completion_tokens?: number };

async function readEvents(response: Response, update: (delta: Delta) => void, onUsage?: (usage: StreamUsage) => void) {
  if (!response.body) throw new Error("上游没有返回响应流");
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  function consume(event: string) {
    const data = event.split(/\r?\n/).filter(line => line.startsWith("data:"))
      .map(line => line.slice(5).replace(/^ /, "")).join("\n");
    if (!data) return false;
    if (data === "[DONE]") return true;
    const packet: { choices?: { delta?: Delta }[]; usage?: StreamUsage; error?: { message?: string } } = JSON.parse(data);
    if (packet.error) throw new Error(packet.error.message ?? "上游返回错误");
    if (packet.usage) onUsage?.(packet.usage);
    const delta = packet.choices?.[0]?.delta;
    if (delta) update(delta);
    return false;
  }
  try {
    while (true) {
      const { value, done } = await reader.read();
      buffer += decoder.decode(value, { stream: !done });
      let delimiter: RegExpMatchArray | null;
      while ((delimiter = buffer.match(/\r?\n\r?\n/)) && delimiter.index !== undefined) {
        const event = buffer.slice(0, delimiter.index);
        buffer = buffer.slice(delimiter.index + delimiter[0].length);
        if (consume(event)) return;
      }
      if (done) { consume(buffer); return; }
    }
  } finally {
    void reader.cancel().catch(() => {});
    reader.releaseLock();
  }
}

function hostnameOf(url: string) {
  try { return new URL(url).hostname; } catch { return url; }
}

function isWebUrl(url: unknown): url is string {
  return typeof url === "string" && /^https?:\/\//i.test(url);
}

/** 从 web_search / fetch_webpage 的工具结果中提取去重后的参考来源（最多 12 条，仅 http/https）。 */
function collectSources(steps: AgentStep[] | undefined): WebSource[] {
  const seen = new Set<string>();
  const sources: WebSource[] = [];
  for (const step of steps ?? []) {
    if (step.status !== "tool_result" || !step.result || typeof step.result !== "object") continue;
    const result = step.result as Record<string, unknown>;
    if ("error" in result) continue;
    const items = step.tool === "web_search" && Array.isArray(result.results) ? result.results : [result];
    for (const item of items) {
      const raw = (item ?? {}) as Record<string, unknown>;
      const url = raw.url;
      if (!isWebUrl(url) || seen.has(url)) continue;
      seen.add(url);
      const host = hostnameOf(url);
      const title = typeof raw.title === "string" && raw.title.trim() ? raw.title : host;
      sources.push({ title, url, host });
      if (sources.length >= 12) return sources;
    }
  }
  return sources;
}

/** 流式过程中的实时状态条文案；流结束后返回 null 自动收起。 */
function liveStatus(steps: AgentStep[] | undefined, streaming: boolean): string | null {
  if (!streaming || !steps?.length) return null;
  for (let index = steps.length - 1; index >= 0; index--) {
    const step = steps[index];
    if (step.status === "calling_tool") {
      const args = (step.arguments ?? {}) as Record<string, unknown>;
      if (step.tool === "web_search") return `正在搜索：${typeof args.query === "string" ? args.query : ""}…`;
      if (step.tool === "fetch_webpage") return `正在读取网页：${isWebUrl(args.url) ? hostnameOf(args.url) : ""}…`;
      return `正在调用 ${step.tool}…`;
    }
    if (step.status === "tool_result" && step.tool === "web_search") {
      const result = step.result as Record<string, unknown> | null;
      if (result && !("error" in result)) {
        const count = Array.isArray(result.results) ? result.results.length : 0;
        if (result.degraded) return `搜索降级切换至 ${result.engine_name ?? ""} · ${count} 条 · ${step.elapsed_ms ?? 0} ms`;
        if (result.cached) return `搜索命中缓存（${result.engine_name ?? ""}） · ${count} 条`;
        if (result.engine_name) return `搜索完成：${result.engine_name} · ${count} 条 · ${step.elapsed_ms ?? 0} ms`;
      }
    }
  }
  return null;
}

const ChatMessage = memo(function ChatMessage({ message, streaming }: { message: Message; streaming: boolean }) {
  const status = liveStatus(message.steps, streaming);
  const sources = collectSources(message.steps);
  return <article className={`message ${message.role}`}>
    <span className="speaker">{message.role === "user" ? "你" : "模型"}</span>
    {status && <div className="agent-status" role="status"><Loading />{status}</div>}
    {!!message.steps?.length && <div className="agent-trace" aria-label="Agent 执行轨迹">
      <div className="trace-heading"><Plug size={13} /> 工具调用 <strong>{message.steps.length}</strong></div>
      {message.steps.map(step => {
        const failed = !!step.result && typeof step.result === "object"
          && ("error" in step.result || ("isError" in step.result && step.result.isError === true));
        const state = step.status === "calling_tool" ? "执行中" : step.status === "cancelled" ? "已停止" : failed ? "失败" : "完成";
        return <Disclosure key={`${step.step}:${step.call_id}`} label={<span className="trace-summary">
          <code>{step.tool}</code><span data-error={failed}>{state}{step.elapsed_ms != null && ` · ${step.elapsed_ms} ms`}</span>
        </span>} content={() => <>
          <small>入参</small><pre>{JSON.stringify(step.arguments, null, 2)}</pre>
          {step.result != null && <><small>返回结果</small><pre>{JSON.stringify(step.result, null, 2)}</pre></>}
        </>} />;
      })}
    </div>}
    {message.webRequested && !message.steps?.length && !streaming && <div className="agent-trace">
      <p className="muted-small">已开启联网搜索，但本轮模型未调用搜索工具（可能直接回答或未返回工具调用），结果未经过联网核实。</p>
    </div>}
    {message.reasoning && <Disclosure className="reasoning" label={<><ChevronRight size={15} />思考过程{streaming && !message.content && " · 生成中"}</>}
      content={() => <p>{message.reasoning}</p>} />}
    {!!message.images?.length && <div className="message-images">{message.images.map(image =>
      <img key={image.url} alt={image.file.name || "粘贴的图片"} src={image.url} loading="lazy" decoding="async" />)}</div>}
    {message.content && (message.role === "assistant"
      ? <Markdown text={message.content} />
      : <p className="message-content">{message.content}</p>)}
    {!!sources.length && <div className="source-cards" aria-label="参考来源">
      <div className="trace-heading"><Globe size={13} /> 参考来源 <strong>{sources.length}</strong></div>
      <div className="source-links">{sources.map(source =>
        <a key={source.url} href={source.url} title={source.url}
          onClick={event => { event.preventDefault(); void commands.openExternalUrl(source.url).catch(() => {}); }}>
          <strong>{source.title}</strong><small>{source.host}</small>
        </a>)}</div>
    </div>}
    {!message.content && !message.reasoning && streaming && <span className="thinking"><Loading />等待模型输出…</span>}
    {message.role === "assistant" && !streaming && (message.metrics || message.content) && <footer className="message-footer">
      {message.metrics && <span className="message-metrics" title={message.metrics.estimated ? "Token 数为本地估算（上游流未返回 usage）" : "Token 数来自上游 usage"}>
        {message.metrics.ttftMs != null && <>TTFT <strong>{(message.metrics.ttftMs / 1000).toFixed(2)}s</strong> · </>}
        {message.metrics.tokPerSec != null && <><strong>{message.metrics.tokPerSec.toFixed(1)}</strong> tok/s · </>}
        <span>{message.metrics.estimated ? "~" : ""}{message.metrics.tokens} tok · {(message.metrics.elapsedMs / 1000).toFixed(1)}s</span>
      </span>}
      {message.content && <CopyButton text={message.content} label="复制" />}
    </footer>}
  </article>;
});

export default memo(function Playground({ port, active, webEnabled, search, searchChanged }: {
  port: number;
  active: boolean;
  webEnabled: boolean;
  search: WebSearchConfig;
  searchChanged: (config: WebSearchConfig) => void;
}) {
  const initialSession = useRef<ReturnType<typeof loadSession> | null>(null);
  if (!initialSession.current) initialSession.current = loadSession();
  const [models, setModels] = useState<CatalogModel[]>([]);
  const [selected, setSelected] = useState(initialSession.current.model);
  const [messages, setMessages] = useState<Message[]>(initialSession.current.messages);
  const [prompt, setPrompt] = useState("");
  const [images, setImages] = useState<ImageAttachment[]>([]);
  const fileInput = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [catalogError, setCatalogError] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const [web, setWeb] = useState(false);
  const [searchConfig, setSearchConfig] = useState(false);
  const [mcp, setMcp] = useState(false);
  const [skills, setSkills] = useState<boolean>();
  const [workspace, setWorkspace] = useState<string>();
  const [choosingWorkspace, setChoosingWorkspace] = useState(false);
  const [confirmation, setConfirmation] = useState<WorkspaceConfirmation>();
  const [mcpCount, setMcpCount] = useState(0);
  const [skillCount, setSkillCount] = useState(0);
  const [visible, setVisible] = useState(() => !document.hidden);
  const abort = useRef<AbortController | null>(null);
  const runId = useRef("");
  const imageUrls = useRef(new Set<string>());
  const last = useRef<HTMLDivElement>(null);
  const conversation = useRef<HTMLDivElement>(null);
  const textarea = useRef<HTMLTextAreaElement>(null);
  const scrollTop = useRef(0);
  // 用户上滑阅读历史时暂停自动滚动，回到底部附近才恢复跟流。
  const stickToBottom = useRef(true);
  const composing = useRef(false);
  const show = active && visible;
  const eligibleModels = workspace ? models.filter(model => model.owned_by === "local") : models;
  const model = eligibleModels.some(model => model.id === selected) ? selected : eligibleModels[0]?.id ?? "";
  const vision = eligibleModels.find(item => item.id === model)?.vision ?? false;
  const attached = vision ? images : [];

  useEffect(() => {
    if (!active) return;
    const controller = new AbortController();
    void catalog(port, controller.signal).then(
      result => { if (!controller.signal.aborted) { setModels(result); setCatalogError(""); } },
      err => { if (!controller.signal.aborted) setCatalogError(toError(err)); },
    );
    return () => controller.abort();
  }, [port, active, refresh]);

  useEffect(() => {
    if (!active) return;
    let cancelled = false;
    void commands.listSkills().then(items => {
      if (!cancelled) setSkillCount(items.filter(item => item.active || item.always_on).length);
    }, () => {});
    void commands.listMcp().then(servers => {
      if (!cancelled) setMcpCount(servers.filter(server => server.enabled).reduce((n, server) => n + server.tool_count, 0));
    }, () => {});
    return () => { cancelled = true; };
  }, [active]);

  useEffect(() => {
    const urls = imageUrls.current;
    return () => {
      abort.current?.abort();
      urls.forEach(url => URL.revokeObjectURL(url));
      urls.clear();
    };
  }, []);
  useEffect(() => {
    const visibilityChanged = () => setVisible(!document.hidden);
    document.addEventListener("visibilitychange", visibilityChanged);
    visibilityChanged();
    return () => document.removeEventListener("visibilitychange", visibilityChanged);
  }, []);
  useLayoutEffect(() => {
    if (show && conversation.current) conversation.current.scrollTop = scrollTop.current;
  }, [show]);
  useEffect(() => {
    if (!streaming) saveSession(model, messages);
  }, [model, messages, streaming]);

  useEffect(() => {
    // 仅当用户停留在底部附近时才跟随流式输出滚动，避免阅读/选择上文时被强行拽回底部。
    if (show && streaming && stickToBottom.current) last.current?.scrollIntoView({ block: "nearest" });
  }, [messages, show, streaming]);

  function releaseImage(url: string) {
    URL.revokeObjectURL(url);
    imageUrls.current.delete(url);
  }

  /** 把焦点和光标放回输入框。流式状态切换会卸载「停止/发送」按钮，焦点会掉到 body 导致打字无效。 */
  function focusComposer() {
    const node = textarea.current;
    if (!node) return;
    node.focus();
    const end = node.value.length;
    node.setSelectionRange(end, end);
  }

  function addImages(files: File[]) {
    if (!vision || streaming || !files.length) return;
    setError("");
    try {
      if (files.some(file => !/^image\/(jpeg|png|webp|gif)$/.test(file.type) || file.size > 8 * 1024 * 1024)) {
        throw new Error("请选择 8 MB 以内的 JPEG、PNG、WebP 或 GIF。");
      }
      if (files.length + images.length > 4) throw new Error("每条消息最多支持 4 张图片。");
      const next = files.map(file => {
        const url = URL.createObjectURL(file);
        imageUrls.current.add(url);
        return { file, url };
      });
      setImages([...images, ...next]);
    } catch (error) { setError(toError(error)); }
  }

  async function selectWorkspace() {
    setChoosingWorkspace(true);
    setError("");
    try {
      const path = await commands.chooseWorkspace();
      if (path) setWorkspace(path);
    } catch (error) { setError(toError(error)); }
    finally { setChoosingWorkspace(false); }
  }

  async function closeWorkspace() {
    try { await commands.revokeWorkspace(); setWorkspace(undefined); }
    catch (error) { setError(toError(error)); }
  }

  async function resolveConfirmation(allow: boolean) {
    if (!confirmation) return;
    setConfirmation(undefined);
    try { await commands.resolveWorkspaceConfirmation(confirmation.id, allow); }
    catch (error) { setError(toError(error)); }
  }

  async function send(event: FormEvent) {
    event.preventDefault();
    const content = prompt.trim();
    if ((!content && !attached.length) || !model || abort.current || choosingWorkspace) return;
    // 立即把焦点收回输入框：发送按钮随 streaming 切换会被卸载，焦点若留在按钮上会掉到 body。
    focusComposer();
    stickToBottom.current = true;
    const controller = new AbortController();
    abort.current = controller;
    setStreaming(true);
    setPrompt("");
    if (!vision) images.forEach(image => releaseImage(image.url));
    setImages([]);
    setError("");
    const userMessage: Message = { role: "user", content, images: attached };
    const history = [...messages.filter(message => message.content || (vision && message.images?.length)), userMessage];
    const useSkills = !workspace && (skills ?? skillCount > 0);
    const useWeb = !workspace && webEnabled && web;
    const useMcp = !workspace && mcp;
    const agent: AgentOptions | undefined = workspace || useWeb || useMcp || useSkills ? {
      web: useWeb, mcp: useMcp, skills: useSkills,
      run_id: crypto.randomUUID?.() ?? `run-${Date.now()}-${Math.random()}`,
    } : undefined;
    setMessages([...messages, userMessage, { role: "assistant", content: "", reasoning: "", webRequested: !!agent?.web }]);
    runId.current = agent?.run_id ?? "";
    let unlisten: (() => void) | undefined;
    let unlistenConfirmation: (() => void) | undefined;
    let contentDelta = "";
    let reasoningDelta = "";
    let totalContent = "";
    let totalReasoning = "";
    let reportedCompletionTokens: number | undefined;
    const startedAt = performance.now();
    let firstTokenAt: number | undefined;
    let timer: number | undefined;
    function flush() {
      clearTimeout(timer);
      timer = undefined;
      if (!contentDelta && !reasoningDelta) return;
      const output = contentDelta;
      const reasoning = reasoningDelta;
      contentDelta = "";
      reasoningDelta = "";
      setMessages(current => {
        const tail = current.at(-1)!;
        return [...current.slice(0, -1), {
          ...tail, content: tail.content + output, reasoning: (tail.reasoning ?? "") + reasoning,
        }];
      });
    }
    try {
      if (agent && isTauri()) {
        unlisten = await listen<AgentStep>("agent://step", ({ payload }) => {
          if (payload.run_id !== runId.current || controller.signal.aborted) return;
          setMessages(current => {
            const tail = current.at(-1)!;
            const steps = [...tail.steps ?? []];
            const index = steps.findIndex(step => step.step === payload.step && step.call_id === payload.call_id);
            if (index === -1) steps.push(payload);
            else steps[index] = payload;
            return [...current.slice(0, -1), { ...tail, steps }];
          });
        });
        if (workspace) {
          unlistenConfirmation = await listen<WorkspaceConfirmation>("desktop://confirm", ({ payload }) => {
            if (!controller.signal.aborted) setConfirmation(payload);
          });
          agent.workspace_ticket = await commands.authorizeWorkspaceRun();
        }
      }
      const response = await fetch(`${gatewayUrl(port)}/chat/completions`, {
        method: "POST",
        headers: { "Content-Type": "application/json", ...(agent ? { "x-mixai-agent": "true" } : {}) },
        signal: controller.signal, body: await chatBody(model, history, vision, agent),
      });
      if (!response.ok) {
        const body = await response.text();
        let detail = body;
        try { detail = JSON.parse(body).error?.message ?? body; } catch { /* plain text upstream response */ }
        throw new Error(detail || `请求失败 · HTTP ${response.status}`);
      }
      await readEvents(response, delta => {
        const textChunk = delta.content ?? "";
        const reasonChunk = delta.reasoning_content ?? delta.reasoning ?? delta.thinking ?? "";
        if ((textChunk || reasonChunk) && firstTokenAt === undefined) firstTokenAt = performance.now();
        contentDelta += textChunk;
        reasoningDelta += reasonChunk;
        totalContent += textChunk;
        totalReasoning += reasonChunk;
        if (timer === undefined) timer = window.setTimeout(flush, STREAM_RENDER_INTERVAL_MS);
      }, usage => {
        if (typeof usage.completion_tokens === "number" && usage.completion_tokens > 0) {
          reportedCompletionTokens = usage.completion_tokens;
        }
      });
    } catch (error) {
      if (!controller.signal.aborted) setError(toError(error));
    } finally {
      flush();
      const elapsedMs = Math.max(1, performance.now() - startedAt);
      const ttftMs = firstTokenAt != null ? Math.max(0, firstTokenAt - startedAt) : undefined;
      const estimated = reportedCompletionTokens == null;
      const tokens = reportedCompletionTokens ?? estimateTokens(totalContent + totalReasoning);
      const genMs = ttftMs != null && elapsedMs - ttftMs > 50 ? elapsedMs - ttftMs : elapsedMs;
      if (totalContent || totalReasoning) {
        const metrics: ReplyMetrics = {
          ttftMs,
          elapsedMs,
          tokens,
          estimated,
          tokPerSec: tokens > 0 ? tokens / (genMs / 1000) : undefined,
        };
        setMessages(current => {
          const tail = current.at(-1);
          if (!tail || tail.role !== "assistant") return current;
          return [...current.slice(0, -1), { ...tail, metrics }];
        });
      }
      unlisten?.();
      unlistenConfirmation?.();
      setConfirmation(undefined);
      runId.current = "";
      if (controller.signal.aborted) setMessages(current => {
        const tail = current.at(-1);
        if (!tail?.steps) return current;
        const steps = tail.steps.map(step => step.status === "calling_tool" ? { ...step, status: "cancelled" as const } : step);
        return [...current.slice(0, -1), { ...tail, steps }];
      });
      abort.current = null;
      setStreaming(false);
      // 回答结束后若焦点已被 UI 变化挤掉（停在 body 上），把光标还给输入框；用户主动移走的焦点不抢。
      if (document.activeElement === document.body || document.activeElement == null) focusComposer();
      if (agent?.mcp) void commands.listMcp().then(servers => setMcpCount(servers.filter(server => server.enabled)
        .reduce((n, server) => n + server.tool_count, 0)), () => {});
    }
  }

  if (!show) return null;

  return <>
    <Head code="NERV // DIALOGUE CONSOLE" title="对话测试" subtitle="通过 mixAi 网关验证任意已纳管模型的流式回复。" actions={<Button disabled={streaming || !messages.length} onClick={() => {
      imageUrls.current.forEach(releaseImage);
      setMessages([]);
      setImages([]);
      setError("");
      localStorage.removeItem(SESSION_STORAGE_KEY);
      stickToBottom.current = true;
    }}><Trash2 size={15} />新对话</Button>} />
    <section className="chat-panel">
      <div className="chat-selector">
        <label>模型<select value={model} disabled={streaming} onChange={event => setSelected(event.target.value)}>
          {!models.length && <option value="">暂无可用模型</option>}
          {(["local", "lan", "cloud"] as const).map((source, index) => {
            const group = eligibleModels.filter(model => model.owned_by === source);
            return group.length ? <optgroup key={source} label={["本机", "局域网", "云端"][index]}>
              {group.map(model => <option key={model.id} value={model.id}>{model.name}{source === "local" ? "" : ` · ${model.source_name}`}</option>)}
            </optgroup> : null;
          })}
        </select></label>
        <Button onClick={() => setRefresh(value => value + 1)} aria-label="刷新模型" title="刷新模型"><RefreshCw size={16} /></Button>
        <Button disabled={streaming || choosingWorkspace || (!workspace && !!messages.length)}
          title={messages.length && !workspace ? "请先开启新对话" : "选择允许操作的本机目录"}
          onClick={() => void selectWorkspace()}><FolderOpen size={15} />{workspace ? "更换目录" : "本机操作"}</Button>
      </div>
      {workspace && <div className="workspace-grant">
        <code title={workspace}>{workspace}</code>
        <span>{model ? "仅本机 GGUF" : "请先添加本机 GGUF 模型"}</span>
        <Button kind="quiet" disabled={streaming || choosingWorkspace || !!messages.length}
          title={messages.length ? "请先开启新对话" : "撤销工作目录授权"} aria-label="撤销工作目录授权" onClick={() => void closeWorkspace()}><X size={15} /></Button>
      </div>}
      {catalogError && <p className="inline-error chat-error">{catalogError}</p>}
      <div ref={conversation} className="conversation" role="log" aria-label="对话记录" tabIndex={0}
        onScroll={event => {
          const node = event.currentTarget;
          scrollTop.current = node.scrollTop;
          stickToBottom.current = node.scrollHeight - node.scrollTop - node.clientHeight < 80;
        }}>
        {!messages.length && <Empty icon={<MessagesSquare size={25} />} title="发起一次测试对话" detail="选择模型并发送消息，回复会逐段显示在这里。" />}
        {messages.map((message, index) => <ChatMessage key={index} message={message} streaming={streaming && index === messages.length - 1} />)}
        <div ref={last} />
      </div>
      {error && <p className="inline-error chat-error" role="alert">{error}</p>}
      <form className="composer" onSubmit={event => void send(event)} onPaste={event => {
        const files = Array.from(event.clipboardData.files).filter(file => file.type.startsWith("image/"));
        if (vision && files.length) { event.preventDefault(); addImages(files); }
      }}>
        {vision && <input hidden ref={fileInput} type="file" accept="image/jpeg,image/png,image/webp,image/gif" multiple onChange={event => {
          addImages(Array.from(event.target.files ?? [])); event.target.value = "";
        }} />}
        {!!attached.length && <div className="message-images attachment-preview">{attached.map(image => <div key={image.url}>
          <img src={image.url} alt={image.file.name || "粘贴的图片"} decoding="async" />
          <button type="button" aria-label={`移除 ${image.file.name || "粘贴的图片"}`} onClick={() => {
            releaseImage(image.url);
            setImages(current => current.filter(item => item.url !== image.url));
          }}><X size={13} /></button>
        </div>)}</div>}
        <textarea ref={textarea} aria-label="消息" rows={2} placeholder="输入测试消息…" value={prompt} onChange={event => setPrompt(event.target.value)}
          onCompositionStart={() => { composing.current = true; }}
          onCompositionEnd={() => { composing.current = false; }}
          onKeyDown={event => {
            // WKWebView 下确认候选词的 Enter 在 compositionend 之后触发（isComposing 已为 false），
            // 需同时排除 keyCode 229 才不会误发消息；Shift+Enter 换行。
            if (event.key === "Enter" && !event.shiftKey && !composing.current
              && !event.nativeEvent.isComposing && event.keyCode !== 229) {
              event.preventDefault();
              event.currentTarget.form?.requestSubmit();
            }
          }} />
        <div className="composer-actions">{vision && <Button disabled={streaming} onClick={() => fileInput.current?.click()}><ImagePlus size={15} />上传 / 粘贴图片</Button>}
          {workspace ? <span>写入、移动、删除和打开应用前需确认</span> : <div className="agent-capsules" aria-label="对话工具">
            <Button disabled={streaming || !webEnabled} aria-pressed={webEnabled && web} onClick={() => setWeb(!web)}><Globe size={13} />联网搜索</Button>
            <Button disabled={streaming} title="配置搜索引擎（启停 / 优先级 / Key / 自定义源）" onClick={() => setSearchConfig(true)}><Settings2 size={13} />搜索配置</Button>
            <Button disabled={streaming} aria-pressed={mcp} onClick={() => setMcp(!mcp)}><Plug size={13} />MCP 工具 ({mcpCount})</Button>
            <Button disabled={streaming} aria-pressed={skills ?? skillCount > 0} onClick={() => setSkills(!(skills ?? skillCount > 0))}><BookOpen size={13} />已激活 Skills ({skillCount})</Button>
          </div>}
          {streaming ? <Button onClick={() => abort.current?.abort()}><Square size={15} />停止</Button>
            : <Button kind="primary" type="submit" disabled={(!prompt.trim() && !attached.length) || !model || choosingWorkspace}><Send size={15} />发送</Button>}</div>
      </form>
    </section>
    {confirmation && <Modal title="确认本机操作" close={() => void resolveConfirmation(false)}>
      <p className="command">{confirmation.detail}</p>
      <div className="form-end">
        <Button autoFocus onClick={() => void resolveConfirmation(false)}>取消</Button>
        <Button kind="primary" onClick={() => void resolveConfirmation(true)}>允许</Button>
      </div>
    </Modal>}
    {searchConfig && <EngineConfigModal search={search} searchChanged={searchChanged} close={() => setSearchConfig(false)} />}
  </>;
});
