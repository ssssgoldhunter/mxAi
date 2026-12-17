/**
 * 仅在 `pnpm dev` 下生效的界面预览数据。
 *
 * 目的：在浏览器里打开前端时（非 Tauri 运行时）没有 Rust 后端，
 * `invoke` 会全部失败，页面只能停在“正在读取 mixAi 配置”的空态，
 * 无法对真实的 UI 做视觉基线或回归比对。
 *
 * 这里只影响开发服务器：`import.meta.env.DEV` 为假时（生产构建）
 * 整个模块不会被挂载，`invoke` 行为完全不变。
 */

import type {
  Config, Status, Model, Preset, SearchEngineEntry, SearchResult,
  ProviderQuotaSnapshot, Skill, McpServer, ModelDetails, LanProbe,
  DetectedService, UsageSummary, EngineTestReport, McpTool, CloudPreset,
} from "../api";

const searchEngine = (over: Partial<SearchEngineEntry> & Pick<SearchEngineEntry, "id" | "name" | "type">): SearchEngineEntry => ({
  builtin: true,
  enabled: true,
  priority: 1,
  proxy_mode: "system",
  timeout_ms: 8000,
  api_key: "",
  requires_key: false,
  request: { method: "GET", url: "", query_params: {}, headers: {}, body: null },
  response_map: { items: "", title: "", url: "", snippet: "", fallback_snippet: "snippet", published_at: "" },
  ...over,
});

const preset = (alias: string, over: Partial<Preset> = {}): Preset => ({
  alias,
  ngl: 99,
  ctx_size: 32768,
  parallel: 2,
  flash_attn: true,
  ctk: "q8_0",
  ctv: "q8_0",
  jinja: true,
  context_length: 32768,
  max_tokens: 8192,
  cache_type_k: null,
  cache_type_v: null,
  ...over,
});

const MODELS: Model[] = [
  { relative_path: "Qwen3-30B-A3B-Q4_K_M.gguf", absolute_path: "/Users/limeng/models/Qwen3-30B-A3B-Q4_K_M.gguf", found_shards: 1, alias: "Qwen3-30B-A3B", size_bytes: 18_400_000_000, size_gb: 17.14, shard_count: 1 },
  { relative_path: "gemma-3-27b-it-Q6_K.gguf", absolute_path: "/Users/limeng/models/gemma-3-27b-it-Q6_K.gguf", found_shards: 1, alias: "gemma-3-27b", size_bytes: 22_100_000_000, size_gb: 20.58, shard_count: 1 },
  { relative_path: "qwen2.5-coder-14b-q4_k_m-00001-of-00002.gguf", absolute_path: "/Users/limeng/models/qwen2.5-coder-14b/qwen2.5-coder-14b-q4_k_m-00001-of-00002.gguf", found_shards: 2, alias: "qwen2.5-coder-14b", size_bytes: 8_900_000_000, size_gb: 8.29, shard_count: 2 },
  { relative_path: "DeepSeek-R1-Distill-Qwen-7B-Q8_0.gguf", absolute_path: "/Users/limeng/models/DeepSeek-R1-Distill-Qwen-7B-Q8_0.gguf", found_shards: 1, alias: "DeepSeek-R1-7B", size_bytes: 7_600_000_000, size_gb: 7.08, shard_count: 1 },
];

const CONFIG: Config = {
  proxy_port: 18080,
  llama_port: 18081,
  running_ports: { proxy_port: 18080, llama_port: 18081 },
  lan_access: true,
  lan_api_key: "preview-token",
  active_model: "Qwen3-30B-A3B-Q4_K_M.gguf",
  idle_ttl_seconds: 600,
  auto_load_on_startup: true,
  presets: {
    "Qwen3-30B-A3B-Q4_K_M.gguf": preset("Qwen3-30B-A3B"),
    "gemma-3-27b-it-Q6_K.gguf": preset("gemma-3-27b"),
    "qwen2.5-coder-14b-q4_k_m-00001-of-00002.gguf": preset("qwen2.5-coder-14b", { parallel: 1, ctx_size: 16384 }),
  },
  remote_nodes: [
    { id: "studio-mac", name: "Studio Mac", base_url: "http://192.168.1.24:18080", api_key: "", enabled: true, admin_token: "preview", no_auto_v1: false },
    { id: "lab-box", name: "实验室节点", base_url: "http://10.0.0.7:18080", api_key: "", enabled: false, admin_token: "preview", no_auto_v1: false },
  ],
  cloud_providers: [
    { id: "deepseek", name: "DeepSeek", base_url: "https://api.deepseek.com", api_key: "sk-preview", enabled: true, models: ["deepseek-chat", "deepseek-reasoner"], protocol: "openai", preset_id: null, quota_endpoint: "https://api.deepseek.com/user/balance" },
    { id: "anthropic", name: "Anthropic", base_url: "https://api.anthropic.com", api_key: "sk-preview", enabled: false, models: ["claude-sonnet-4.5"], protocol: "anthropic", preset_id: null, quota_endpoint: null },
  ],
  local_services: [{ port: 11434, name: "Ollama", models: ["llama3.2:3b", "qwen2.5:7b"] }],
  model_dirs: ["/Users/limeng/models", "/Users/limeng/models/qwen2.5-coder-14b"],
  model_overrides: {},
  web_search: {
    schema_version: 2,
    enabled: true,
    proxy_url: "",
    timeout_ms: 8000,
    jina_reader_enabled: true,
    jina_reader_prefix: "https://r.jina.ai/",
    engines: [
      searchEngine({ id: "builtin_bing_cn", name: "内置必应", type: "builtin_bing_cn", priority: 1 }),
      searchEngine({ id: "builtin_ddg", name: "内置 DuckDuckGo", type: "builtin_ddg", priority: 2 }),
      searchEngine({ id: "exa", name: "Exa", type: "http_json", builtin: false, requires_key: true, priority: 3, request: { method: "POST", url: "https://api.exa.ai/search", query_params: {}, headers: {}, body: null } }),
    ],
  },
};

const STATUS: Status = {
  state: "running",
  active_model: "Qwen3-30B-A3B-Q4_K_M.gguf",
  active_alias: "Qwen3-30B-A3B",
  pid: 8214,
  rss_mb: 20480,
  system_total_memory_mb: 65536,
  system_used_memory_mb: 41300,
  system_active_memory_mb: 39800,
  memory_limit_mb: 49152,
  instances: [
    { model_id: "Qwen3-30B-A3B-Q4_K_M.gguf", alias: "Qwen3-30B-A3B", port: 18081, pid: 8214, state: "running", rss_mb: 20480, idle_ttl_seconds: 600, idle_remaining_seconds: 412, enable_thinking: true, context_length: 32768, active_requests: 1 },
    { model_id: "DeepSeek-R1-Distill-Qwen-7B-Q8_0.gguf", alias: "DeepSeek-R1-7B", port: 18082, pid: 8266, state: "starting", rss_mb: 0, idle_ttl_seconds: 600, idle_remaining_seconds: null, enable_thinking: false, context_length: 16384, active_requests: 0 },
  ],
  system_cpu_usage_percent: 34,
  idle_ttl_seconds: 600,
  idle_remaining_seconds: 412,
  active_requests: 1,
};

const SKILLS: Skill[] = [
  { id: "apple-design", name: "apple-design", description: "按 Apple HIG 审查界面", always_on: false, active: true, valid: true },
  { id: "office", name: "office", description: "读写 Office 文档", always_on: false, active: true, valid: true },
  { id: "broken-skill", name: "broken-skill", description: "缺少 SKILL.md 头信息", always_on: false, active: false, valid: false },
];

const MCP: McpServer[] = [
  { id: "fetch", name: "fetch", enabled: true, transport: "stdio", status: "connected", tool_count: 1, error: null },
  { id: "web-search", name: "web-search", enabled: true, transport: "stdio", status: "connected", tool_count: 3, error: null },
  { id: "wincu", name: "wincu", enabled: true, transport: "stdio", status: "connecting", tool_count: 0, error: null },
];

const QUOTA: ProviderQuotaSnapshot = {
  provider_id: "deepseek",
  status: "ok",
  balance_display: "¥128.40",
  balance_kind: "available",
  currency: "CNY",
  is_available: true,
  balance_infos: [{ currency: "CNY", total_balance: "128.40", granted_balance: "0.00", topped_up_balance: "128.40" }],
  rpm_limit: null,
  rpm_remaining: null,
  tpm_limit: null,
  tpm_remaining: null,
  rpm_reset_at: null,
  tpm_reset_at: null,
  reset_at: null,
  rate_updated_at: "17:02",
  rate_model: "deepseek-chat",
  updated_at: "17:02",
  message: null,
  coding_plan: { five_hours: { remaining_percent: 62, reset_at: "18:40" }, weekly: { remaining_percent: 28, reset_at: "周一 09:00" }, updated_at: "17:02", message: null },
  summary_badge: "¥128.40",
  health_level: "ok",
};

/** 搜索演示结果，用于“技能与插件”页的引擎测试区展示。 */
const SEARCH_RESULTS: SearchResult[] = [
  { title: "Human Interface Guidelines", url: "https://developer.apple.com/design/human-interface-guidelines/", snippet: "Apple 官方设计规范总览。", published_at: "" },
  { title: "Liquid Glass", url: "https://developer.apple.com/documentation/technologyoverviews/liquid-glass", snippet: "新的功能性玻璃材质，用于控件与导航层。", published_at: "" },
];

const DETAILS: ModelDetails = {
  ...MODELS[0],
  file_name: "Qwen3-30B-A3B-Q4_K_M.gguf",
  shards: [{ file_name: "Qwen3-30B-A3B-Q4_K_M.gguf", path: MODELS[0].absolute_path, size_bytes: 18_400_000_000 }],
  gguf_version: 3,
  architecture: "qwen3moe",
  model_name: "Qwen3-30B-A3B",
  quantization: "Q4_K_M",
  context_length: 32768,
  embedding_length: 2048,
  block_count: 48,
  vocab_size: 151936,
  configured_context_length: 32768,
  estimated_kv_gb: 4.2,
  estimated_memory_gb: 21.4,
  elapsed_ms: 12,
};

const LAN_PROBE: LanProbe = {
  status: "online",
  node_kind: "llama_server",
  rtt_ms: 12,
  openai_base_url: "http://192.168.1.24:18080/v1",
  health: { path: "/health", status_code: 200, error: null },
  model_list: { path: "/v1/models", status_code: 200, error: null },
  slots_check: { path: "/slots", status_code: 200, error: null },
  models: [{ id: "Qwen3-30B-A3B", context_length: 32768 }],
  slots: { total_slots: 2, busy_slots: 1, slot_ctx: 32768, active_tasks: [{ id: 0, n_past: 4096, n_predict: 8192 }] },
  ollama_models: [],
  managed_status: null,
  managed_models: [],
};

const SERVICES: DetectedService[] = [{ port: 11434, name: "Ollama", models: ["llama3.2:3b", "qwen2.5:7b"], online: true }];

const USAGE: UsageSummary = {
  range: "today",
  providers: [
    { provider_id: "deepseek", requests: 128, total_tokens: 1_842_000, models: [{ model: "deepseek-chat", total_tokens: 1_400_000 }, { model: "deepseek-reasoner", total_tokens: 442_000 }], error: null },
    { provider_id: "anthropic", requests: 0, total_tokens: 0, models: [], error: null },
  ],
};

const SEARCH_REPORT: EngineTestReport = {
  engine_id: "builtin_bing_cn",
  engine_name: "内置必应",
  degraded: false,
  elapsed_ms: 812,
  results: [
    { title: "Human Interface Guidelines", url: "https://developer.apple.com/design/human-interface-guidelines/", snippet: "Apple 官方设计规范总览。", published_at: "" },
    { title: "Liquid Glass", url: "https://developer.apple.com/documentation/technologyoverviews/liquid-glass", snippet: "新的功能性玻璃材质，用于控件与导航层。", published_at: "" },
  ],
  attempts: [{ engine_id: "builtin_bing_cn", engine_name: "内置必应", status: "ok", message: "", elapsed_ms: 812 }],
  raw_preview: '{"web":{"results":[]}}',
};

/**
 * 返回一个与 `@tauri-apps/api/core` 的 `invoke` 同签名的预览实现。
 * 未列出的命令统一返回 undefined，避免预览时界面因缺数据抛错。
 */
export function createPreviewInvoke(): (command: string, args?: Record<string, unknown>) => Promise<unknown> {
  const handlers: Record<string, () => unknown> = {
    get_startup_error: () => null,
    get_status: () => STATUS,
    get_config: () => CONFIG,
    update_settings: () => CONFIG,
    list_models: () => MODELS,
    inspect_gguf_model: () => DETAILS,
    preview_model_command: () => "llama-server -m /Users/limeng/models/Qwen3-30B-A3B-Q4_K_M.gguf --port 18081 -ngl 99 -c 32768",
    get_logs: () => [
      "llama-server: loading model from /Users/limeng/models/Qwen3-30B-A3B-Q4_K_M.gguf",
      "llama-server: model loaded, n_ctx = 32768",
      "mixai: gateway listening on 127.0.0.1:18080",
    ],
    list_skills: () => SKILLS,
    toggle_skill: () => SKILLS,
    save_skill: () => SKILLS,
    get_skill_source: () => "# apple-design\n\n按 Apple HIG 审查界面。",
    list_mcp_servers: () => MCP,
    list_mcp_tool_names: () => [{ name: "fetch", description: "抓取网页" }] as McpTool[],
    refresh_mcp_tools: () => MCP,
    toggle_mcp_server: () => MCP,
    upsert_mcp_server: () => MCP,
    delete_mcp_server: () => MCP,
    import_mcp_json: () => MCP,
    query_quota: () => QUOTA,
    query_all_quotas: () => [QUOTA],
    quota_snapshots: () => [QUOTA],
    get_usage_summary: () => USAGE,
    test_web_search: () => SEARCH_REPORT,
    builtin_search_engines: () => CONFIG.web_search.engines,
    save_web_search: () => CONFIG.web_search,
    detect_common_model_dirs: () => ["/Users/limeng/models"],
    discover_local_services: () => SERVICES,
    get_lan_probe: () => LAN_PROBE,
    get_cloud_presets: () => [
      { id: "deepseek", name: "DeepSeek", base_url: "https://api.deepseek.com", protocol: "openai", recommended_models: ["deepseek-chat", "deepseek-reasoner"] },
      { id: "anthropic", name: "Anthropic", base_url: "https://api.anthropic.com", protocol: "anthropic", recommended_models: ["claude-sonnet-4.5"] },
      { id: "zhipu", name: "智谱 GLM", base_url: "https://open.bigmodel.cn/api/paas/v4", protocol: "openai", recommended_models: ["glm-4.5"] },
    ] as CloudPreset[],
  };
  return async (command) => {
    const handler = handlers[command];
    if (handler) return handler();
    // 未覆盖的命令返回空数组而不是 undefined：调用方普遍按列表使用，
    // undefined 会让 setState 写入非法值并在渲染时抛错（曾导致“技能与插件”整页崩溃）。
    if (command.startsWith("list_") || ARRAY_COMMANDS.has(command)) return [];
    return undefined;
  };
}

/** 返回数组但命令名不以 list_ 开头的命令。 */
const ARRAY_COMMANDS = new Set([
  "builtin_search_engines",
  "query_all_quotas",
  "quota_snapshots",
  "detect_common_model_dirs",
  "discover_local_services",
  "get_logs",
]);

export const PREVIEW_MODELS = MODELS;
export const PREVIEW_CONFIG = CONFIG;
export const PREVIEW_STATUS = STATUS;
