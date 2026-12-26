import type { ReactNode } from "react";

type Mark = [tone: "fg" | "accent" | "success" | "warning" | "danger", art: ReactNode];
const cut = "var(--surface-elevated)";
const line = { fill: "none", stroke: "currentColor", strokeWidth: 1.8, strokeLinecap: "round", strokeLinejoin: "round" } as const;

// Simplified marks of the services, drawn on 24 by 24. Git history doesn't say where the shapes came from. They are
// not the drawings of Simple Icons. The names and logos belong to their owners.
const marks = new Map<string, Mark>([
  ["github", ["fg", <path d="M12 1a11 11 0 0 0-3.48 21.44c.55.1.75-.24.75-.53v-2.05c-3.06.66-3.7-1.3-3.7-1.3-.5-1.27-1.22-1.6-1.22-1.6-1-.69.08-.67.08-.67 1.1.08 1.69 1.14 1.69 1.14.98 1.68 2.58 1.2 3.21.92.1-.71.39-1.2.7-1.47-2.44-.28-5.01-1.22-5.01-5.44 0-1.2.43-2.19 1.13-2.96-.11-.28-.49-1.4.11-2.92 0 0 .93-.3 3.03 1.13a10.5 10.5 0 0 1 5.52 0c2.1-1.43 3.02-1.13 3.02-1.13.61 1.52.23 2.64.12 2.92.7.77 1.13 1.76 1.13 2.96 0 4.23-2.58 5.15-5.03 5.43.4.34.75 1.01.75 2.04v3c0 .29.2.64.76.53A11 11 0 0 0 12 1Z"/>]],
  ["gitlab", ["danger", <>
    <path d="M1 13 4.6 2l2.7 8h9.4l2.7-8L23 13l-11 9Z"/>
    <path fill="var(--warning)" d="m1 13 6.3-3L12 22Zm22 0-6.3-3L12 22Z"/>
  </>]],
  ["cloudflare", ["warning", <>
    <path d="M1 18v-2a4 4 0 0 1 4.3-4 6.9 6.9 0 0 1 13.6-1L16 14l-10 .6 9 .6-1 2.8Z"/>
    <path opacity=".72" d="m15 18 1.4-3 5-.4-4.2-.5 2.1-2.3A5 5 0 0 1 23 18Z"/>
  </>]],
  ["linear", ["accent", <path d="M2.4 8.9 15.1 21.6A10 10 0 0 1 2.4 8.9ZM3 7.5l13.5 13.5 1.7-1.1L4.1 5.8Zm2.1-2.8 14.2 14.2A10 10 0 0 0 5.1 4.7Z"/>]],
  ["jira", ["accent", <>
    <path d="M20.5 3H11a4.5 4.5 0 0 0 4.5 4.5h1.5V9A4.5 4.5 0 0 0 21.5 13.5V4a1 1 0 0 0-1-1Z"/>
    <path opacity=".8" d="M15.8 7.8H6.3a4.5 4.5 0 0 0 4.5 4.5h1.5v1.5a4.5 4.5 0 0 0 4.5 4.5V8.8a1 1 0 0 0-1-1Z"/>
    <path opacity=".6" d="M11 12.5H2.5a4.5 4.5 0 0 0 4.5 4.5h1.5v1.5A4.5 4.5 0 0 0 13 23v-9.5a1 1 0 0 0-1-1Z"/>
  </>]],
  ["slack", ["success", <>
    <path d="M6 15a2 2 0 1 1-2-2h2v2Zm1 0a2 2 0 1 1 4 0v5a2 2 0 1 1-4 0v-5Z"/>
    <path fill="var(--accent)" d="M9 6a2 2 0 1 1 2-2v2H9Zm0 1a2 2 0 1 1 0 4H4a2 2 0 1 1 0-4h5Z"/>
    <path fill="var(--warning)" d="M18 9a2 2 0 1 1 2 2h-2V9Zm-1 0a2 2 0 1 1-4 0V4a2 2 0 1 1 4 0v5Z"/>
    <path fill="var(--danger)" d="M15 18a2 2 0 1 1-2 2v-2h2Zm0-1a2 2 0 1 1 0-4h5a2 2 0 1 1 0 4h-5Z"/>
  </>]],
  ["figma", ["accent", <>
    <path fill="var(--danger)" d="M8.5 2h3.5v6.5H8.5a3.25 3.25 0 0 1 0-6.5Z"/>
    <path fill="var(--warning)" d="M12 2h3.5a3.25 3.25 0 0 1 0 6.5H12V2Z"/>
    <circle cx="15.25" cy="11.75" r="3.25" fill="var(--accent)"/>
    <path d="M8.5 8.5H12V15H8.5a3.25 3.25 0 0 1 0-6.5Z"/>
    <path fill="var(--success)" d="M8.5 15H12v3.25a3.25 3.25 0 1 1-3.5-3.25Z"/>
  </>]],
  ["postgres", ["accent", <g {...line}>
    <ellipse cx="12" cy="5.5" rx="7.5" ry="3"/>
    <path d="M4.5 5.5v13c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3v-13"/>
    <path d="M4.5 12c0 1.66 3.36 3 7.5 3s7.5-1.34 7.5-3"/>
  </g>]],
  ["playwright", ["success", <g {...line}>
    <path d="M3 7c3-1.5 6-1.5 9 0v5.5a4.5 4.5 0 0 1-9 0V7Z"/>
    <path d="M12 10.5c3-1.5 6-1.5 9 0v5a4.5 4.5 0 0 1-9 0v-5Z"/>
    <circle cx="6" cy="10" r=".7" fill="currentColor"/><circle cx="9" cy="10" r=".7" fill="currentColor"/>
    <circle cx="15" cy="13.5" r=".7" fill="currentColor"/><circle cx="18" cy="13.5" r=".7" fill="currentColor"/>
  </g>]],
  ["context7", ["fg", <g {...line}>
    <path d="M4 5.5A2.5 2.5 0 0 1 6.5 3H20v17H6.5A2.5 2.5 0 0 0 4 22.5v-17Z"/>
    <path d="M9 8h6l-3.5 7"/>
  </g>]],
  ["fetch", ["accent", <g {...line}>
    <circle cx="12" cy="12" r="9"/>
    <path d="M3.5 9h17M3.5 15h17M12 3a13 13 0 0 1 0 18M12 3a13 13 0 0 0 0 18"/>
  </g>]],
  ["runpod", ["accent", <g {...line}>
    <path d="m12 2.5 8.5 4.9v9.2L12 21.5l-8.5-4.9V7.4L12 2.5Z"/>
    <path d="M12 12v9.5M12 12l8.5-4.6M12 12 3.5 7.4"/>
  </g>]],
  ["neon", ["success", <path {...line} d="M13 2 4.5 13.5H12L11 22l8.5-11.5H12L13 2Z"/>]],
  ["notion", ["fg", <>
    <path {...line} d="m2 3 15-1 5 4v15L6 22l-4-4Zm0 0 4 4 16-1M6 7v15"/>
    <path d="m8 9 4-.3 5 7V9.6l-1.3-.2V8.3l4-.3v1l-1 .4V19l-2 .2-6-8v7l1.5.2v1L8 20v-1l1-.5V10l-1-.1Z"/>
  </>]],
  ["stripe", ["accent", <path d="M18 3v4.6c-2.6-1.4-7-2-7-.1 0 2.2 8 1.2 8 8.1 0 4.3-3.3 6.4-7.7 6.4A16 16 0 0 1 5 20.6v-4.8c3 1.7 8.2 2.6 8.2.3C13.2 13.5 5 15 5 8c0-5.6 6.8-7.5 13-5Z"/>]],
  ["shopify", ["success", <>
    <path {...line} d="M7 9C7 1 14-2 14 7M10 8c0-6 6-7 6-2"/>
    <path d="m4 8 12-3 1 18-15-3Zm13-3 3 2 2 14-4 2Z"/>
    <path stroke={cut} strokeWidth="2" fill="none" d="M13 10c-4-1-6 2-3 4s0 5-4 3"/>
  </>]],
  ["sentry", ["fg", <path {...line} d="M2 20h5a5 5 0 0 0-2.5-4.3L2 20Zm5-8.6A10 10 0 0 1 12 20h4A14 14 0 0 0 9 8l3-5 10 17h-3"/>]],
  ["paper", ["fg", <path {...line} d="m2 9 10-7 10 7-10 7Zm0 6 10 7 10-7m-10 1V9h10"/>]],
  ["kling", ["success", <g {...line} strokeWidth="2.4">
    <ellipse cx="12" cy="12" rx="11" ry="5" transform="rotate(-38 12 12)"/>
    <path d="M5 14C4 4 11 1 16 6m3 4c1 10-6 13-11 8"/>
    <path fill="currentColor" stroke="none" d="m12 8 1 3 3 1-3 1-1 3-1-3-3-1 3-1Z"/>
  </g>]],
  ["canva", ["accent", <>
    <circle cx="12" cy="12" r="11"/>
    <path {...line} stroke={cut} strokeWidth="2.2" d="M14 10c5-6-2-7-6 0-5 10 4 13 10 4"/>
  </>]],
  ["elevenlabs", ["fg", <path d="M5 2h5v20H5zm9 0h5v20h-5z"/>]],
  ["higgsfield", ["fg", <path {...line} d="M2 9V5h5m10 0h5v4m0 6v4h-5M7 19H2v-4m2-3h3l3-5 4 10 3-5h3"/>]],
  ["fleet-harness", ["accent", <g>
    <path {...line} d="m12 4 9 14H3Zm0 0v8l9 6m-9-6-9 6"/>
    <circle cx="12" cy="4" r="2.8"/><circle cx="3" cy="18" r="2.8"/><circle cx="21" cy="18" r="2.8"/><circle cx="12" cy="12" r="2.5"/>
  </g>]],
  ["repowise", ["success", <g {...line}>
    <path d="m6 5-4 4 4 4m6-8 4 4-4 4m-2 3v3h6m3-3v-3"/>
    <circle cx="19" cy="19" r="3"/><circle cx="19" cy="11" r="1.5"/>
  </g>]],
  ["node-repl", ["success", <path {...line} d="m12 1 9.5 5.5v11L12 23l-9.5-5.5v-11ZM8 16V8l8 8V8"/>]],
  ["roblox-studio", ["fg", <path transform="rotate(14 12 12)" fillRule="evenodd" d="M3 3h18v18H3Zm6.5 6.5v5h5v-5Z"/>]],
  ["hugging-face", ["warning", <>
    <circle cx="12" cy="11" r="9"/>
    <g fill={cut}><circle cx="9" cy="9" r="1.2"/><circle cx="15" cy="9" r="1.2"/><path d="M8 12q4 2 8 0c-1 5-7 5-8 0"/></g>
    <path stroke={cut} strokeLinejoin="round" d="M10 21Q2 23 1 15l3 2-2-5 5 4-1-3q5 2 4 8Zm4 0q8 2 9-6l-3 2 2-5-5 4 1-3q-5 2-4 8Z"/>
  </>]],
  ["clickhouse", ["warning", <path d="M2 2h3v20H2zm5 0h3v20H7zm5 0h3v20h-3zm5 0h3v20h-3zm5 8h2v4h-2z"/>]],
  ["grafana", ["warning", <path d="M22 13c0-4-3-7-7-8l1-3-6 2L7 1 6 6 1 7l3 4-2 4 3 1c3 10 17 7 15-2-1-6-10-6-10 0 0 3 4 4 5 1-3 1-3-3 0-3 5 1 2 9-4 7C3 16 7 5 15 8q5 1 7 5Z"/>]],
  ["hostinger", ["accent", <path d="M2 2 7 5v5l8 4H7l-5-3Zm20 20-5-3v-5l-8-4h8l5 3ZM2 13l5 3v6l-5-3ZM22 11l-5-3V2l5 3Z"/>]],
  ["granola", ["success", <path {...line} d="M6 3h12q3 0 3 3v12q0 3-3 3H6V3ZM3 7h4m-4 5h4m-4 5h4m4-6v2m3-6v10m3-8v6"/>]],
  ["paddle", ["warning", <path d="M2 8q5-7 10-3t10-1v5q-5 5-10 1T2 13Zm0 8q5-7 10-3t10-1v5q-5 5-10 1T2 21Z"/>]],
  ["wix", ["fg", <path d="M1 5q4 0 5 4l2 6 2-7q2-4 4 0l2 7 2-6q1-4 5-4l-5 15h-4l-2-7-2 7H6Z"/>]],
]);

const aliases = new Map([["hf-mcp-server", "hugging-face"], ["grafana-cloud", "grafana"], ["kling-ai", "kling"], ["postgresql", "postgres"]]);
const plug: Mark = ["accent", <path {...line} d="M8 3v5m8-5v5M5 8h14v3a7 7 0 0 1-14 0Zm7 10v4"/>];

function lookup(value: string) {
  const key = value.trim().toLowerCase().replace(/[ _]+/g, "-");
  return marks.get(aliases.get(key) ?? key);
}

export function ConnectorIcon({ name, displayName, size = 36 }: { name: string; displayName: string; size?: number }) {
  const [tone, art] = lookup(name) ?? lookup(displayName) ?? plug;
  return (
    <span aria-hidden="true" className="grid shrink-0 place-items-center rounded-[10px]" style={{
      width: size, height: size, color: `var(--${tone})`,
      background: "linear-gradient(color-mix(in srgb, currentColor 14%, var(--surface-elevated)), color-mix(in srgb, currentColor 6%, var(--surface)))",
      boxShadow: "inset 0 0 0 1px color-mix(in srgb, currentColor 12%, var(--border))",
    }}>
      <svg viewBox="0 0 24 24" width={size * 2 / 3} height={size * 2 / 3} fill="currentColor">{art}</svg>
    </span>
  );
}
