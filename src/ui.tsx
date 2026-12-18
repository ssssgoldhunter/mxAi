import { useEffect, useRef, useState, type ButtonHTMLAttributes, type ReactNode } from "react";
import { Check, Copy, LoaderCircle, X } from "lucide-react";
import { toError } from "./api";

export function Button({ className = "", kind = "secondary", ...props }: ButtonHTMLAttributes<HTMLButtonElement> & { kind?: "primary" | "secondary" | "quiet" | "danger" }) {
  return <button type="button" className={`button ${kind} ${className}`} {...props} />;
}

export function Head({ title, subtitle, actions, code }: { title: string; subtitle: string; actions?: ReactNode; code?: string }) {
  return <header className="page-heading"><div>{code && <span className="page-eyebrow">{code}</span>}<h1>{title}</h1><p>{subtitle}</p></div>{actions}</header>;
}

export function Empty({ icon, title, detail }: { icon: ReactNode; title: string; detail: string }) {
  return <div className="empty"><span>{icon}</span><strong>{title}</strong><p>{detail}</p></div>;
}

export function Toggle({ checked, onChange, children, disabled }: { checked: boolean; onChange: (on: boolean) => void; children: ReactNode; disabled?: boolean }) {
  return <label className="toggle"><input type="checkbox" role="switch" disabled={disabled} checked={checked} onChange={event => onChange(event.target.checked)} /><span>{children}</span></label>;
}

export function Loading() { return <LoaderCircle size={16} className="spin" />; }

export function Disclosure({ label, className, content }: { label: ReactNode; className?: string; content: () => ReactNode }) {
  const [open, setOpen] = useState(false);
  return <details className={className} onToggle={event => setOpen(event.currentTarget.open)}>
    <summary>{label}</summary>
    {open && content()}
  </details>;
}

export function CopyButton({ text, label = "复制" }: { text: string; label?: string }) {
  const [status, setStatus] = useState("");
  async function copy() {
    try {
      if (navigator.clipboard) await navigator.clipboard.writeText(text);
      else {
        const field = document.createElement("textarea");
        field.value = text;
        field.style.position = "fixed";
        field.style.opacity = "0";
        document.body.append(field);
        field.select();
        const copied = document.execCommand("copy");
        field.remove();
        if (!copied) throw new Error("系统剪贴板不可用");
      }
      setStatus("已复制");
    } catch (error) {
      setStatus(toError(error));
    }
    window.setTimeout(() => setStatus(""), 1800);
  }
  return <Button onClick={() => void copy()} disabled={!text} title={status || label}>
    {status === "已复制" ? <Check size={15} /> : <Copy size={15} />}{status || label}
  </Button>;
}

export function Modal({ title, close, side = false, children }: { title: string; close: () => void; side?: boolean; children: ReactNode }) {
  const element = useRef<HTMLDialogElement>(null);
  useEffect(() => {
    const dialog = element.current;
    dialog?.showModal();
    return () => dialog?.close();
  }, []);
  return <dialog ref={element} className={`modal ${side ? "inspector" : ""}`} aria-label={title}
    onClick={event => { if (event.target === element.current) close(); }}
    onCancel={event => { event.preventDefault(); close(); }}>
    <header className="modal-head"><h2>{title}</h2><Button kind="quiet" aria-label="关闭" onClick={close}><X size={17} /></Button></header>
    <div className="modal-body">{children}</div>
  </dialog>;
}
