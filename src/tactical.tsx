import { Cloud, Cpu, Network } from "lucide-react";

export type Theme = "eva-00" | "eva-02";
export type SourceTab = "local" | "lan" | "cloud";

const segmentMasks = [
  "1111110", "0110000", "1101101", "1111001", "0110011",
  "1011011", "1011111", "1110000", "1111111", "1111011",
];

export function MemoryDigits({ percent }: { percent: number | null }) {
  return <span className="memory-digits" role="img" aria-label={percent === null ? "内存占用暂不可用" : `内存占用 ${percent}%`}>
    {percent === null ? <span className="memory-dashes" aria-hidden="true">––</span> :
      [...String(percent).padStart(2, "0")].map((digit, index) => <span className="memory-digit" key={index} aria-hidden="true">
        {[...segmentMasks[Number(digit)]].map((segment, position) => <i key={position} data-lit={segment === "1"} />)}
      </span>)}
    <b aria-hidden="true">%</b>
  </span>;
}

export function NervMark() {
  return <svg className="nerv-mark" width="14" height="14" viewBox="0 0 16 16" fill="none" aria-hidden="true">
    <path d="M2.5 3.2L8 13.4L13.5 3.2H10.2L8 7.6L5.8 3.2H2.5Z" stroke="currentColor" strokeWidth="1.35" strokeLinejoin="round" />
    <path d="M5.2 2.2H10.8" stroke="currentColor" strokeWidth="1.2" strokeLinecap="round" opacity="0.65" />
  </svg>;
}

export function MagiNavigation({ current, localModels, running, lan, cloud, openSource }: {
  current: string; localModels: number; running: number; lan: number; cloud: number;
  openSource: (source: SourceTab) => void;
}) {
  const nodes = [
    { id: "local", code: "MELCHIOR-1", name: "本机模型", label: "本机", value: localModels, detail: `GGUF 模型，${running} 个运行实例`, active: running > 0, icon: Cpu },
    { id: "lan", code: "BALTHASAR", name: "局域网节点", label: "局域网", value: lan, detail: "已启用节点", active: lan > 0, icon: Network },
    { id: "cloud", code: "CASPER", name: "云端 API", label: "云端", value: cloud, detail: "已启用服务", active: cloud > 0, icon: Cloud },
  ] as const;
  const anyActive = nodes.some(node => node.active);
  return <section className="magi-panel" aria-labelledby="magi-heading" data-synced={anyActive}>
    <div className="magi-head">
      <h2 id="magi-heading">MAGI <span>三贤者</span></h2>
      <span className="magi-status-dots" aria-hidden="true">
        {nodes.map(node => <i key={node.id} data-active={node.active} />)}
      </span>
    </div>
    <div className="magi-overview">
      <svg className="magi-links" viewBox="0 0 160 104" preserveAspectRatio="none" aria-hidden="true">
        <line x1="80" y1="24" x2="38" y2="76" />
        <line x1="80" y1="24" x2="122" y2="76" />
        <line x1="38" y1="76" x2="122" y2="76" />
        <circle className="magi-nexus" cx="80" cy="56" r="2.6" />
      </svg>
      {nodes.map(({ id, code, name, label, value, detail, active, icon: Icon }) => {
        const accessibleLabel = `${name}（${code}），${value} 个${detail}`;
        return <button key={id} type="button" className={`magi-node magi-${id}`} onClick={() => openSource(id)}
          aria-current={current === id ? "page" : undefined} aria-label={accessibleLabel} title={accessibleLabel} data-active={active}>
          <span className="magi-node-head" aria-hidden="true">
            <Icon size={13} />
          </span>
          <span className="magi-node-label">{label}</span>
          <em className="magi-code" aria-hidden="true">{code}</em>
          <strong>{value}</strong>
        </button>;
      })}
    </div>
  </section>;
}
