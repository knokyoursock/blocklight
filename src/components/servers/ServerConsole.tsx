import { useEffect, useRef, useState } from "react";
import { Button } from "../shared/Primitives";

export function ServerConsole({
  lines,
  canSend,
  onSend,
}: {
  lines: string[];
  canSend: boolean;
  onSend: (command: string) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const stickToBottom = useRef(true);
  const [command, setCommand] = useState("");

  useEffect(() => {
    const el = ref.current;
    if (el && stickToBottom.current) el.scrollTop = el.scrollHeight;
  }, [lines.length]);

  function submit() {
    if (!canSend || !command.trim()) return;
    onSend(command);
    setCommand("");
  }

  return (
    <div style={{ marginTop: 12 }}>
      <div
        ref={ref}
        onScroll={() => {
          const el = ref.current;
          if (el) stickToBottom.current = el.scrollHeight - el.scrollTop - el.clientHeight < 24;
        }}
        style={{
          height: 280,
          overflowY: "auto",
          background: "#0e0f12",
          border: "1px solid var(--line-soft)",
          borderRadius: 8,
          padding: 10,
          fontSize: 12,
          lineHeight: 1.5,
          color: "#c7cad1",
          whiteSpace: "pre-wrap",
          wordBreak: "break-all",
          fontFamily: "ui-monospace, SFMono-Regular, Menlo, Consolas, monospace",
        }}
      >
        {lines.length === 0 ? (
          <span style={{ color: "var(--ink-faint)" }}>No output yet…</span>
        ) : (
          lines.map((line, i) => <div key={i}>{line}</div>)
        )}
      </div>
      <div style={{ display: "flex", gap: 8, marginTop: 8 }}>
        <input
          className="text-input"
          placeholder={canSend ? "Type a command, e.g. op Steve" : "Start the server to use the console"}
          value={command}
          disabled={!canSend}
          spellCheck={false}
          autoCapitalize="off"
          autoCorrect="off"
          onChange={(e) => setCommand(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") submit();
          }}
        />
        <Button size="sm" variant="secondary" onClick={submit} disabled={!canSend || !command.trim()}>
          Send
        </Button>
      </div>
    </div>
  );
}
