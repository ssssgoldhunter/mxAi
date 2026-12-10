import { useEffect, useRef, useState, type FormEvent } from "react";
import { ChevronRight, ImagePlus, MessagesSquare, RefreshCw, Send, Square, Trash2, X } from "lucide-react";
import { catalog, gatewayUrl, toError, type CatalogModel } from "./api";
import { Button, Empty, Head, Loading } from "./ui";

type ImageAttachment = { url: string; name: string };
type Message = { role: "user" | "assistant"; content: string; reasoning?: string; images?: ImageAttachment[] };

function encodeImage(file: File) {
  return new Promise<ImageAttachment>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve({ url: String(reader.result), name: file.name || "粘贴的图片" });
    reader.onerror = () => reject(new Error("读取图片失败"));
    reader.readAsDataURL(file);
  });
}
type Delta = { content?: string; reasoning_content?: string; reasoning?: string; thinking?: string };

async function readEvents(response: Response, update: (delta: Delta) => void) {
  if (!response.body) throw new Error("上游没有返回响应流");
  const reader = response.body.getReader();
  const decoder = new TextDecoder();
  let buffer = "";
  function consume(event: string) {
    const data = event.split(/\r?\n/).filter(line => line.startsWith("data:"))
      .map(line => line.slice(5).replace(/^ /, "")).join("\n");
    if (!data) return false;
    if (data === "[DONE]") return true;
    const packet: { choices?: { delta?: Delta }[]; error?: { message?: string } } = JSON.parse(data);
    if (packet.error) throw new Error(packet.error.message ?? "上游返回错误");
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

export function Playground({ port, active }: { port: number; active: boolean }) {
  const [models, setModels] = useState<CatalogModel[]>([]);
  const [selected, setSelected] = useState("");
  const [messages, setMessages] = useState<Message[]>([]);
  const [prompt, setPrompt] = useState("");
  const [images, setImages] = useState<ImageAttachment[]>([]);
  const fileInput = useRef<HTMLInputElement>(null);
  const [error, setError] = useState("");
  const [catalogError, setCatalogError] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [refresh, setRefresh] = useState(0);
  const abort = useRef<AbortController | null>(null);
  const last = useRef<HTMLDivElement>(null);
  const model = models.some(model => model.id === selected) ? selected : models[0]?.id ?? "";
  const vision = models.find(item => item.id === model)?.vision ?? false;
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

  useEffect(() => () => abort.current?.abort(), []);
  useEffect(() => { if (active && streaming) last.current?.scrollIntoView({ block: "nearest" }); }, [messages, active, streaming]);

  async function addImages(files: File[]) {
    if (!vision || streaming || !files.length) return;
    setError("");
    try {
      if (files.some(file => !/^image\/(jpeg|png|webp|gif)$/.test(file.type) || file.size > 8 * 1024 * 1024)) {
        throw new Error("请选择 8 MB 以内的 JPEG、PNG、WebP 或 GIF。");
      }
      if (files.length + images.length > 4) throw new Error("每条消息最多支持 4 张图片。");
      const next = await Promise.all(files.map(encodeImage));
      setImages(current => [...current, ...next].slice(0, 4));
    } catch (error) { setError(toError(error)); }
  }

  async function send(event: FormEvent) {
    event.preventDefault();
    const content = prompt.trim();
    if ((!content && !attached.length) || !model || abort.current) return;
    const controller = new AbortController();
    abort.current = controller;
    setStreaming(true);
    setPrompt("");
    setImages([]);
    setError("");
    const userMessage: Message = { role: "user", content, images: attached };
    const history = [...messages.filter(message => message.content || (vision && message.images?.length)), userMessage];
    const formatted = history.map(({ role, content, images }) => ({
      role,
      content: vision && images?.length ? [
        ...(content ? [{ type: "text", text: content }] : []),
        ...images.map(image => ({ type: "image_url", image_url: { url: image.url } })),
      ] : content,
    }));
    setMessages([...messages, userMessage, { role: "assistant", content: "", reasoning: "" }]);
    try {
      const response = await fetch(`${gatewayUrl(port)}/chat/completions`, {
        method: "POST", headers: { "Content-Type": "application/json" }, signal: controller.signal,
        body: JSON.stringify({ model, messages: formatted, stream: true }),
      });
      if (!response.ok) {
        const body = await response.text();
        let detail = body;
        try { detail = JSON.parse(body).error?.message ?? body; } catch { /* plain text upstream response */ }
        throw new Error(detail || `请求失败 · HTTP ${response.status}`);
      }
      await readEvents(response, delta => {
        setMessages(current => {
          const tail = current.at(-1)!;
          return [...current.slice(0, -1), {
            role: "assistant",
            content: tail.content + (delta.content ?? ""),
            reasoning: (tail.reasoning ?? "") + (delta.reasoning_content ?? delta.reasoning ?? delta.thinking ?? ""),
          }];
        });
      });
    } catch (error) {
      if (!controller.signal.aborted) setError(toError(error));
    } finally {
      abort.current = null;
      setStreaming(false);
    }
  }

  return <>
    <Head title="对话测试" subtitle="通过 mixAi 网关验证任意已纳管模型的流式回复。" actions={<Button disabled={streaming || !messages.length} onClick={() => { setMessages([]); setImages([]); setError(""); }}><Trash2 size={15} />新对话</Button>} />
    <section className="chat-panel">
      <div className="chat-selector">
        <label>模型<select value={model} disabled={streaming} onChange={event => setSelected(event.target.value)}>
          {!models.length && <option value="">暂无可用模型</option>}
          {(["local", "lan", "cloud"] as const).map((source, index) => {
            const group = models.filter(model => model.owned_by === source);
            return group.length ? <optgroup key={source} label={["本机", "局域网", "云端"][index]}>
              {group.map(model => <option key={model.id} value={model.id}>{model.name}{source === "local" ? "" : ` · ${model.source_name}`}</option>)}
            </optgroup> : null;
          })}
        </select></label>
        <Button onClick={() => setRefresh(value => value + 1)} aria-label="刷新模型" title="刷新模型"><RefreshCw size={16} /></Button>
      </div>
      {catalogError && <p className="inline-error chat-error">{catalogError}</p>}
      <div className="conversation" role="log" aria-label="对话记录">
        {!messages.length && <Empty icon={<MessagesSquare size={25} />} title="发起一次测试对话" detail="选择模型并发送消息，回复会逐段显示在这里。" />}
        {messages.map((message, index) => <article className={`message ${message.role}`} key={index}>
          <span className="speaker">{message.role === "user" ? "你" : "模型"}</span>
          {message.reasoning && <details className="reasoning"><summary><ChevronRight size={15} />思考过程{streaming && index === messages.length - 1 && !message.content && " · 生成中"}</summary><p>{message.reasoning}</p></details>}
          {!!message.images?.length && <div className="message-images">{message.images.map((image, i) => <img key={i} alt={image.name} src={image.url} />)}</div>}
          {message.content && <p className="message-content">{message.content}</p>}
          {!message.content && !message.reasoning && streaming && index === messages.length - 1 && <span className="thinking"><Loading />等待模型输出…</span>}
        </article>)}
        <div ref={last} />
      </div>
      {error && <p className="inline-error chat-error" role="alert">{error}</p>}
      <form className="composer" onSubmit={event => void send(event)} onPaste={event => {
        const files = Array.from(event.clipboardData.files).filter(file => file.type.startsWith("image/"));
        if (vision && files.length) { event.preventDefault(); void addImages(files); }
      }}>
        {vision && <input hidden ref={fileInput} type="file" accept="image/jpeg,image/png,image/webp,image/gif" multiple onChange={event => {
          void addImages(Array.from(event.target.files ?? [])); event.target.value = "";
        }} />}
        {!!attached.length && <div className="message-images attachment-preview">{attached.map((image, i) => <div key={i}>
          <img src={image.url} alt={image.name} />
          <button type="button" aria-label={`移除 ${image.name}`} onClick={() => setImages(current => current.filter((_, index) => index !== i))}><X size={13} /></button>
        </div>)}</div>}
        <textarea aria-label="消息" rows={2} placeholder="输入测试消息…" value={prompt} onChange={event => setPrompt(event.target.value)} onKeyDown={event => {
          if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing) { event.preventDefault(); event.currentTarget.form?.requestSubmit(); }
        }} />
        <div className="composer-actions">{vision && <Button disabled={streaming} onClick={() => fileInput.current?.click()}><ImagePlus size={15} />上传 / 粘贴图片</Button>}<small>Enter 发送 · Shift + Enter 换行</small>
          {streaming ? <Button onClick={() => abort.current?.abort()}><Square size={15} />停止</Button>
            : <Button kind="primary" type="submit" disabled={(!prompt.trim() && !attached.length) || !model}><Send size={15} />发送</Button>}</div>
      </form>
    </section>
  </>;
}
