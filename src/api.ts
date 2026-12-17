import { invoke as tauriInvoke, isTauri } from "@tauri-apps/api/core";
import { useEffect, useState } from "react";

/**
 * 在 `pnpm dev` 且不在 Tauri 运行时（即浏览器直接打开）时，用预览数据替换 invoke，
 * 让 UI 能以真实数据结构渲染出来做视觉检查。生产构建与桌面包都走原生 invoke。
 */
const invoke: typeof tauriInvoke = async (command, args) => {
  if (import.meta.env.DEV && !isTauri()) {
    const { createPreviewInvoke } = await import("./dev/preview-mock");
    return createPreviewInvoke()(command as string, args as Record<string, unknown>) as Promise<never>;
  }
  return tauriInvoke(command, args);
};

export type EngineState = "stopped" | "starting" | "running";

export interface InstanceStatus {
  model_id: string;
  alias: string;
  port: number;
  pid: number;
  state: "starting" | "running" | "stopping";
  rss_mb: number;
  idle_ttl_seconds: number;
  idle_remaining_seconds: number | null;
  enable_thinking: boolean;
  context_length: number;
  active_requests: number;
}
export interface InstanceAlert { model_id: string; alias: string; reason: string }

export interface Status {
  state: EngineState;
  active_model: string;
  active_alias: string;
  pid: number | null;
  rss_mb: number;
  system_total_memory_mb: number;
  system_used_memory_mb: number;
  system_active_memory_mb: number;
  memory_limit_mb: number;
  instances: InstanceStatus[];
  system_cpu_usage_percent: number;
  idle_ttl_seconds: number;
  idle_remaining_seconds: number | null;
  active_requests: number;
}

export interface Model {
  relative_path: string;
  absolute_path: string;
  found_shards: number;
  alias: string;
  size_bytes: number;
  size_gb: number;
  shard_count: number;
}

export interface Preset {
  alias: string;
  ngl: number;
  ctx_size: number;
  parallel: number;
  flash_attn: boolean | null;
  ctk: string;
  ctv: string;
  jinja: boolean;
  context_length?: number | null;
  max_tokens?: number | null;
  cache_type_k?: string | null;
  cache_type_v?: string | null;
  enable_thinking?: boolean;
  vision?: boolean;
  mmproj_path?: string | null;
  idle_ttl_seconds?: number | null;
  mlock?: boolean;
  auto_restart?: boolean;
}

export interface Source {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  enabled: boolean;
}

export interface RemoteNode extends Source { admin_token: string; no_auto_v1: boolean }
export type Protocol = "openai" | "anthropic";
export interface CloudProvider extends Source {
  models: string[];
  protocol: Protocol;
  preset_id: string | null;
  quota_endpoint: string | null;
}

export type UsageRange = "today" | "7d" | "30d";
export interface QuotaWindow { remaining_percent: number; reset_at: string | null }
export interface CodingPlanQuota {
  five_hours: QuotaWindow | null;
  weekly: QuotaWindow | null;
  updated_at: string | null;
  message: string | null;
}

export interface ProviderQuotaSnapshot {
  provider_id: string;
  status: "ok" | "unsupported" | "error";
  balance_display: string | null;
  balance_kind: "available" | "limit" | null;
  currency: string | null;
  is_available: boolean | null;
  balance_infos: { currency: string; total_balance: string; granted_balance: string | null; topped_up_balance: string | null }[];
  rpm_limit: number | null;
  rpm_remaining: number | null;
  tpm_limit: number | null;
  tpm_remaining: number | null;
  rpm_reset_at: string | null;
  tpm_reset_at: string | null;
  reset_at: string | null;
  rate_updated_at: string | null;
  rate_model: string | null;
  updated_at: string | null;
  message: string | null;
  coding_plan: CodingPlanQuota | null;
  summary_badge: string;
  health_level: "ok" | "warn" | "low";
}

export interface ProviderUsage {
  provider_id: string;
  requests: number | null;
  total_tokens: number | null;
  models: { model: string; total_tokens: number }[];
  error: string | null;
}

export interface UsageSummary { range: UsageRange; providers: ProviderUsage[] }

export interface CloudPreset {
  id: string;
  name: string;
  base_url: string;
  protocol: Protocol;
  recommended_models: string[];
}

export interface ModelRefresh { models: string[]; recommended: string[]; error: string | null }
export interface LocalService { port: number; name: string; models: string[] }
export interface DetectedService extends LocalService { online: boolean }

export interface ModelOverride {
  alias: string;
  context_length: number | null;
  max_tokens: number | null;
  enable_thinking: boolean | null;
  vision: boolean;
  cache_type_k?: string | null;
  cache_type_v?: string | null;
  flash_attn?: boolean | null;
  mmproj_path?: string | null;
  enabled: boolean;
}

export const defaultOverride: ModelOverride = { alias: "", context_length: null, max_tokens: null, enable_thinking: null, vision: false, enabled: true };

export interface ModelDetails extends Model {
  file_name: string;
  shards: { file_name: string; path: string; size_bytes: number }[];
  gguf_version: number;
  architecture: string | null;
  model_name: string | null;
  quantization: string | null;
  context_length: number | null;
  embedding_length: number | null;
  block_count: number | null;
  vocab_size: number | null;
  configured_context_length: number;
  estimated_kv_gb: number | null;
  estimated_memory_gb: number;
  elapsed_ms: number;
}

export interface Ports {
  proxy_port: number;
  llama_port: number;
}

export interface Config extends Ports {
  web_search: WebSearchConfig;
  running_ports: Ports;
  lan_access: boolean;
  lan_api_key: string | null;
  active_model: string;
  idle_ttl_seconds: number;
  auto_load_on_startup: boolean;
  presets: Record<string, Preset>;
  remote_nodes: RemoteNode[];
  cloud_providers: CloudProvider[];
  local_services: LocalService[];
  model_dirs: string[];
  model_overrides: Record<string, ModelOverride>;
}

export type SearchEngineType = "http_json" | "builtin_bing_cn" | "builtin_ddg";
export type ProxyMode = "system" | "direct";
export interface HttpRequestTemplate {
  method: "GET" | "POST";
  url: string;
  query_params: Record<string, unknown>;
  headers: Record<string, string>;
  body: unknown;
}
export interface ResponseMap {
  items: string;
  title: string;
  url: string;
  snippet: string;
  fallback_snippet: string;
  published_at: string;
}
export interface SearchEngineEntry {
  id: string;
  name: string;
  type: SearchEngineType;
  builtin: boolean;
  enabled: boolean;
  priority: number;
  proxy_mode: ProxyMode;
  timeout_ms: number;
  api_key: string;
  requires_key: boolean;
  request: HttpRequestTemplate;
  response_map: ResponseMap;
}
export interface WebSearchConfig {
  schema_version: number;
  enabled: boolean;
  proxy_url: string;
  timeout_ms: number;
  jina_reader_enabled: boolean;
  jina_reader_prefix: string;
  engines: SearchEngineEntry[];
}
export interface SearchResult { title: string; url: string; snippet: string; published_at?: string }
export type SearchAttemptStatus = "ok" | "timeout" | "network" | "auth" | "rate_limited" | "empty" | "skipped";
export interface SearchAttempt { engine_id: string; engine_name: string; status: SearchAttemptStatus; message: string; elapsed_ms: number }
export interface EngineTestReport {
  engine_id: string;
  engine_name: string;
  degraded: boolean;
  elapsed_ms: number;
  results: SearchResult[];
  attempts: SearchAttempt[];
  raw_preview: string;
}
export const engineTypeNames: Record<SearchEngineType, string> = {
  http_json: "HTTP JSON", builtin_bing_cn: "内置必应", builtin_ddg: "内置 DuckDuckGo",
};
export const proxyModeNames: Record<ProxyMode, string> = { system: "系统代理", direct: "直连" };
export const searchAttemptStates: Record<SearchAttemptStatus, string> = {
  ok: "成功", timeout: "超时", network: "网络错误", auth: "未配置/鉴权失败", rate_limited: "频率限制", empty: "空结果", skipped: "已跳过",
};
export const engineReady = (engine: SearchEngineEntry) =>
  engine.enabled
  && (!engine.requires_key || engine.api_key.trim() !== "")
  && (engine.type !== "http_json" || engine.request.url.trim() !== "");
export const sortedEngines = (engines: SearchEngineEntry[]) =>
  [...engines].sort((a, b) => a.priority - b.priority || a.id.localeCompare(b.id));
export interface Skill { id: string; name: string; description: string; always_on: boolean; active: boolean; valid: boolean }
export interface McpServerConfig {
  id: string; name: string; enabled: boolean; transport: "stdio" | "http";
  command: string | null; args: string[]; env: Record<string, string>;
  url: string | null; headers: Record<string, string>;
}
export interface McpServer extends Pick<McpServerConfig, "id" | "name" | "enabled" | "transport"> {
  status: "disabled" | "idle" | "connecting" | "connected" | "error";
  tool_count: number;
  error: string | null;
}
export interface McpTool { name: string; description: string | null }
export interface AgentStep {
  run_id: string; step: number; call_id: string; tool: string; arguments: unknown;
  status: "calling_tool" | "tool_result" | "cancelled"; elapsed_ms: number | null; result: unknown;
}

export type SettingsPatch = Partial<Pick<Config, "active_model" | "auto_load_on_startup" |
  "idle_ttl_seconds" | "remote_nodes" | "cloud_providers" | "proxy_port" | "llama_port" | "model_dirs" | "lan_access" | "lan_api_key">> & {
  preset?: [string, Preset];
  remove_preset?: string;
  local_runtime?: [string, { idle_ttl_seconds?: number; enable_thinking?: boolean }];
  model_override?: [string, ModelOverride];
  remove_local_service?: number;
};

export interface CatalogModel {
  id: string;
  name: string;
  owned_by: "local" | "lan" | "cloud";
  source_name: string;
  context_length?: number | null;
  vision: boolean;
}

export const commands = {
  startupError: () => invoke<string | null>("get_startup_error"),
  status: () => invoke<Status>("get_status"),
  models: () => invoke<Model[]>("list_models"),
  config: () => invoke<Config>("get_config"),
  save: (update: SettingsPatch) => invoke<Config>("update_settings", { update }),
  preview: (modelRelPath: string, preset: Preset) => invoke<string>("preview_model_command", { modelRelPath, preset }),
  load: (modelId: string, force = false) => invoke<void>("start_local_model", { modelId, force }),
  unload: (modelId: string) => invoke<void>("unload_local_model", { modelId }),
  reload: (modelId: string) => invoke<void>("reload_local_model", { modelId }),
  reveal: (filePath: string) => invoke<void>("reveal_model", { filePath }),
  unloadAll: () => invoke<void>("unload_all_local_models"),
  logs: () => invoke<string[]>("get_logs"),
  clearLogs: () => invoke<void>("clear_logs"),
  remoteStatus: (id: string) => invoke<RemoteStatus>("get_remote_status", { id }),
  remoteModels: (id: string) => invoke<RemoteModel[] | { data: RemoteModel[] }>("get_remote_models", { id }),
  lanProbe: (id: string, force = false) => invoke<LanProbe>("get_lan_probe", { id, force }),
  testLanNode: (node: RemoteNode) => invoke<LanProbe>("test_lan_node", { node }),
  measureLanChat: (node: RemoteNode, model: string) => invoke<ChatSpeed>("measure_lan_chat", { node, model }),
  remoteLoad: (id: string, modelRelPath: string) => invoke<void>("remote_load_model", { id, modelRelPath }),
  remoteUnload: (id: string) => invoke<void>("remote_unload_model", { id }),
  commonDirs: () => invoke<string[]>("detect_common_model_dirs"),
  inspectModel: (path: string) => invoke<ModelDetails>("inspect_gguf_model", { path }),
  localServices: () => invoke<DetectedService[]>("discover_local_services"),
  registerService: (port: number) => invoke<Config>("register_local_service", { port }),
  cloudPresets: () => invoke<CloudPreset[]>("get_cloud_presets"),
  refreshProvider: (providerId: string) => invoke<ModelRefresh>("fetch_provider_models", { providerId }),
  quotaSnapshots: () => invoke<ProviderQuotaSnapshot[]>("get_provider_quota_snapshots"),
  queryQuota: (providerId: string) => invoke<ProviderQuotaSnapshot>("query_provider_quota", { providerId }),
  queryAllQuotas: () => invoke<ProviderQuotaSnapshot[]>("query_all_provider_quotas"),
  usage: (range: UsageRange) => invoke<UsageSummary>("get_usage_summary", { range }),
  testCloud: (provider: CloudProvider) => invoke<string[]>("test_cloud_provider", { provider }),
  saveWebSearch: (config: WebSearchConfig) => invoke<WebSearchConfig>("save_web_search", { config }),
  testWebSearch: (config: WebSearchConfig, query: string, engine?: SearchEngineEntry | null) =>
    invoke<EngineTestReport>("test_web_search", { config, query, engine: engine ?? null }),
  builtinSearchEngines: () => invoke<SearchEngineEntry[]>("builtin_search_engines"),
  openExternalUrl: (url: string) => invoke<void>("open_external_url", { url }),
  listSkills: () => invoke<Skill[]>("list_skills"),
  skillSource: (id: string) => invoke<string>("get_skill_source", { id }),
  saveSkill: (id: string, source: string) => invoke<Skill>("save_skill", { id, source }),
  toggleSkill: (id: string, active: boolean) => invoke<void>("toggle_skill", { id, active }),
  openSkillsDir: () => invoke<void>("open_skills_dir"),
  listMcp: () => invoke<McpServer[]>("list_mcp_servers"),
  chooseWorkspace: () => invoke<string | null>("choose_workspace"),
  authorizeWorkspaceRun: () => invoke<string>("authorize_workspace_run"),
  revokeWorkspace: () => invoke<void>("revoke_workspace"),
  resolveWorkspaceConfirmation: (id: string, allow: boolean) => invoke<void>("resolve_workspace_confirmation", { id, allow }),
  mcpConfig: (id: string) => invoke<McpServerConfig>("get_mcp_server_config", { id }),
  mcpTools: (id: string) => invoke<McpTool[]>("list_mcp_tool_names", { id }),
  mcpSchema: (id: string, name: string) => invoke<unknown>("get_mcp_tool_schema", { id, name }),
  upsertMcp: (config: McpServerConfig) => invoke<McpServer>("upsert_mcp_server", { config }),
  deleteMcp: (id: string) => invoke<void>("delete_mcp_server", { id }),
  importMcp: (contents: string) => invoke<number>("import_mcp_json", { contents }),
  toggleMcp: (id: string, enabled: boolean) => invoke<McpServer>("toggle_mcp_server", { id, enabled }),
  refreshMcp: (id: string) => invoke<McpServer>("refresh_mcp_tools", { id }),
};

export type RemoteModel = Partial<Model> & { id?: string };
export type RemoteStatus = Partial<Status> & { cpu_usage_percent?: number; cpu_percent?: number; loaded_model?: string };

interface LanEndpointCheck {
  path: string;
  status_code: number | null;
  error: string | null;
}

export interface LanProbe {
  status: "online" | "loading" | "offline";
  node_kind: "managed" | "llama_server" | "ollama" | "openai";
  rtt_ms: number | null;
  openai_base_url: string;
  health: LanEndpointCheck;
  model_list: LanEndpointCheck;
  slots_check: LanEndpointCheck;
  models: { id: string; context_length: number | null }[];
  slots: {
    total_slots: number;
    busy_slots: number;
    slot_ctx: number | null;
    active_tasks: { id: number | null; n_past: number | null; n_predict: number | null }[];
  } | null;
  ollama_models: { id: string; size_vram: number | null; context_length: number | null }[];
  managed_status: RemoteStatus | null;
  managed_models: RemoteModel[];
}

export interface ChatSpeed {
  ttft_ms: number | null;
  tokens_per_second: number | null;
  chunks_per_second: number | null;
}

export const labels: Record<EngineState, string> = { stopped: "休眠", starting: "加载中", running: "运行中" };
export const fileName = (path: string) => path.split("/").at(-1) ?? path;
export const formatGb = (amount: number) => `${amount.toFixed(amount >= 10 ? 1 : 2)} GB`;
export const toError = (error: unknown) =>
  typeof error === "object" && error !== null && "message" in error && typeof error.message === "string"
    ? error.message : String(error);
export const gatewayUrl = (port: number) => `http://127.0.0.1:${port}/v1`;

export async function catalog(port: number, signal?: AbortSignal): Promise<CatalogModel[]> {
  const response = await fetch(`${gatewayUrl(port)}/models`, { signal });
  if (!response.ok) throw new Error(`模型列表返回 HTTP ${response.status}`);
  const data: { data: CatalogModel[] } = await response.json();
  return data.data;
}

export function usePolling<T>(read: () => Promise<T>, interval: number) {
  const [value, setValue] = useState<T>();
  const [error, setError] = useState("");
  useEffect(() => {
    let cancelled = false;
    let pending = false;
    let timer: number | undefined;
    async function poll() {
      if (cancelled || pending || document.hidden) return;
      pending = true;
      try {
        const data = await read();
        if (!cancelled) { setValue(data); setError(""); }
      } catch (err) {
        if (!cancelled) setError(toError(err));
      } finally {
        pending = false;
        if (!cancelled && !document.hidden) timer = window.setTimeout(poll, interval);
      }
    }
    function visibilityChanged() {
      clearTimeout(timer);
      void poll();
    }
    document.addEventListener("visibilitychange", visibilityChanged);
    void poll();
    return () => {
      cancelled = true;
      clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibilityChanged);
    };
  }, [read, interval]);
  return { value, error };
}
