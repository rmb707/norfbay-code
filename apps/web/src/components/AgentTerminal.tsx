import { useEffect, useRef } from "react";
import { Terminal } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import "@xterm/xterm/css/xterm.css";
import { openSocket } from "../key";
import { connectPage, xtermTheme } from "./TerminalPane";

/** The terminal in which an agent asks how to sign in. It keeps showing the last words when the program is over. */
export default function AgentTerminal({ id }: { id: string }) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = host.current;
    if (!el) return;
    const term = new Terminal({
      cursorBlink: true,
      fontSize: 12,
      lineHeight: 1.35,
      fontFamily: '"SF Mono", "JetBrains Mono", ui-monospace, Menlo, monospace',
      theme: xtermTheme(),
      minimumContrastRatio: 4.5,
    });
    const fit = new FitAddon();
    term.loadAddon(fit);
    term.open(el);
    fit.fit();
    connectPage(term, el);

    const socket = openSocket(`/api/coding-agents/${encodeURIComponent(id)}/terminal/ws?cols=${term.cols}&rows=${term.rows}`);
    socket.binaryType = "arraybuffer";
    const send = (message: object) => socket.readyState === WebSocket.OPEN && socket.send(JSON.stringify(message));
    socket.onopen = () => term.focus();
    socket.onmessage = ({ data }: MessageEvent<string | ArrayBuffer>) => {
      if (typeof data === "string") {
        if (JSON.parse(data).type === "screen") term.reset();
        else term.write("\x1b[?25l");
        return;
      }
      term.write(new Uint8Array(data), () => send({ type: "drawn", bytes: data.byteLength }));
    };
    term.onData((data) => send({ type: "input", data }));
    term.onResize(({ cols, rows }) => send({ type: "resize", cols, rows }));
    const resized = new ResizeObserver(() => fit.fit());
    resized.observe(el);
    return () => {
      resized.disconnect();
      socket.close();
      term.dispose();
    };
  }, [id]);
  return <div ref={host} data-agent-terminal={id} aria-label="Sign in here" className="h-56 overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--code-bg)] p-2.5" />;
}
