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

export function MagiNavigation({ current, localModels, running, lan, cloud, openSource }: {
  current: string; localModels: number; running: number; lan: number; cloud: number;
  openSource: (source: SourceTab) => void;
}) {
  const nodes = [
    { id: "local", name: "本机模型", label: "本机", value: localModels, detail: `GGUF 模型，${running} 个运行实例`, active: running > 0, icon: Cpu },
    { id: "lan", name: "局域网节点", label: "局域网", value: lan, detail: "已启用节点", active: lan > 0, icon: Network },
    { id: "cloud", name: "云端 API", label: "云端", value: cloud, detail: "已启用服务", active: cloud > 0, icon: Cloud },
  ] as const;
  return <section className="magi-panel" aria-labelledby="magi-heading">
    <h2 id="magi-heading">MAGI <span>三贤者</span></h2>
    <div className="magi-overview">
      <div className="magi-links" aria-hidden="true"><i /><i /><i /></div>
      {nodes.map(({ id, name, label, value, detail, active, icon: Icon }) => {
        const accessibleLabel = `${name}，${value} 个${detail}`;
        return <button key={id} type="button" className={`magi-node magi-${id}`} onClick={() => openSource(id)}
          aria-current={current === id ? "page" : undefined} aria-label={accessibleLabel} title={accessibleLabel} data-active={active}>
          <Icon size={13} aria-hidden="true" /><span>{label}</span><strong>{value}</strong>
        </button>;
      })}
    </div>
  </section>;
}
