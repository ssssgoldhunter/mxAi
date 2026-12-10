import { useRef, useState } from "react";
import { defaultOverride, type ModelOverride, type SettingsPatch } from "./api";
import { Toggle } from "./ui";

type Saver = (patch: SettingsPatch) => Promise<boolean>;
const fields = [
  { key: "context_length", label: "上下文长度" },
  { key: "max_tokens", label: "最大输出 Max Tokens" },
] as const;

export function ModelOverrideEditor({ modelKey, value, save, expose = false }: { modelKey: string; value?: ModelOverride; save: Saver; expose?: boolean }) {
  const [draft, setDraft] = useState(value ?? defaultOverride);
  const [error, setError] = useState("");
  const committed = useRef(value ?? defaultOverride);
  const saves = useRef(Promise.resolve(true));

  function change(next: ModelOverride) { setDraft(next); setError(""); }
  function commit<K extends keyof ModelOverride>(key: K, next: ModelOverride[K]) {
    saves.current = saves.current.then(async () => {
      const previous = committed.current;
      if (next === previous[key]) return true;
      const update = { ...previous, [key]: next };
      if (await save({ model_override: [modelKey, update] })) {
        committed.current = update;
        return true;
      }
      return false;
    });
  }
  return <div className="model-override">
    <div className="form-grid override-grid">
      <label>短别名<input value={draft.alias} placeholder="使用原模型名"
        onChange={event => change({ ...draft, alias: event.target.value })}
        onBlur={() => {
          const alias = draft.alias.trim();
          if (/[\s/,]/.test(alias)) setError("短别名不能包含空白、斜杠或逗号。");
          else { change({ ...draft, alias }); commit("alias", alias); }
        }} /></label>
      {fields.map(({ key, label }) => <label key={key}>{label}
        <input type="number" min={1} max={4294967295} step={1} placeholder={key === "context_length" ? "32768" : "4096"} value={draft[key] ?? ""}
          onChange={event => change({ ...draft, [key]: event.target.value === "" ? null : Number(event.target.value) })}
          onBlur={event => {
            if (!event.target.validity.valid) { setError("长度必须是大于 0 的整数。"); return; }
            commit(key, draft[key]);
          }} /></label>)}
      <label>思考模式<select value={draft.enable_thinking == null ? "default" : String(draft.enable_thinking)}
        onChange={event => {
          const enabled = event.target.value === "default" ? null : event.target.value === "true";
          change({ ...draft, enable_thinking: enabled });
          commit("enable_thinking", enabled);
        }}><option value="default">模型默认</option><option value="true">开启</option><option value="false">关闭</option></select></label>
    </div>
    <Toggle checked={draft.vision} onChange={vision => { change({ ...draft, vision }); commit("vision", vision); }}>支持识图 (Vision)</Toggle>
    {expose && <Toggle checked={draft.enabled} onChange={enabled => { change({ ...draft, enabled }); commit("enabled", enabled); }}>在网关启用</Toggle>}
    {error && <p className="inline-error" role="alert">{error}</p>}
  </div>;
}
