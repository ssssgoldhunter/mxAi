import { ArrowUpRight, Cloud, Cpu, Network } from "lucide-react";

export type Theme = "eva" | "nerv";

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

export function MagiOverview({ running, lan, cloud, openSource }: {
  running: number; lan: number; cloud: number; openSource: (source: "lan" | "cloud") => void;
}) {
  return <div className="magi-overview" aria-label="MAGI 来源概览">
    <div className="magi-links" aria-hidden="true"><i /><i /><i /></div>
    <div className="magi-node magi-local" data-active={running > 0}>
      <Cpu size={15} /><span>本机实例</span><strong>{running}</strong>
    </div>
    <button type="button" className="magi-node magi-lan" onClick={() => openSource("lan")} data-active={lan > 0}>
      <Network size={15} /><span>已启用节点</span><strong>{lan}</strong><ArrowUpRight className="magi-arrow" size={11} />
    </button>
    <button type="button" className="magi-node magi-cloud" onClick={() => openSource("cloud")} data-active={cloud > 0}>
      <Cloud size={15} /><span>已启用云端</span><strong>{cloud}</strong><ArrowUpRight className="magi-arrow" size={11} />
    </button>
  </div>;
}
