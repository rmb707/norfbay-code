import { memo, useCallback, useEffect, useRef, useState, type FormEvent } from "react";
import { Check, ChevronDown, ExternalLink, KeyRound, Plus, RefreshCw, Search, Sparkles, Trash2 } from "lucide-react";
import { ConnectorCatalog } from "./ConnectorCatalog";
import { ConnectorIcon } from "./ConnectorIcons";
import { CopyButton } from "./CopyButton";
import { IntegrationsSettings, UNIFIED_MCP_IDS } from "./IntegrationsSettings";
import { Switch } from "./Switch";
import { Tooltip } from "./Tooltip";
import { api, errorText } from "../api";
import { integrations, type DetectedIntegration } from "../integrations";
import type { CatalogServer, McpConnectorCard as Card, McpProbeResult } from "../types";

const categories = ["All", "Built-in", "Local", "Design", "Developer", "Work", "Custom"];
const button = "inline-flex shrink-0 items-center justify-center gap-1.5 rounded-lg px-2.5 h-8 text-xs font-medium motion-safe:transition-transform motion-safe:active:scale-[0.98] disabled:opacity-50";
const secondary = button + " border border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]";
const primary = button + " bg-[var(--accent)] text-[var(--accent-fg)] hover:opacity-90";
const field = "min-w-0 h-8 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-xs text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)]";
const pill = (active: boolean) => button + (active
  ? " bg-[var(--accent-soft)] text-[var(--accent)]"
  : " text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]");
const badge = "rounded-md bg-[var(--surface-active)] px-1.5 py-0.5 text-[11px]";

function standardLabel(std?: string) {
  switch (std) {
    case "oauth2_dcr":
    case "oauth2_cimd":
      return "Signs in";
    case "api_key":
      return "API key";
    default:
      return null;
  }
}

/** What is worth knowing at a glance. A connector that is off, or was never tried, only says what it does. */
function status(c: Card) {
  if (!c.enabled || c.status === "disabled") return null;
  if (c.status === "connected") return ["success", `Connected · ${c.cached_tool_count} ${c.cached_tool_count === 1 ? "tool" : "tools"}`];
  if (c.status === "needs_auth") return ["warning", "Needs sign-in"];
  if (c.status === "unavailable") return ["danger", "Doesn’t work"];
  return null;
}

function Inventory({ tools }: { tools: string[] }) {
  const [query, setQuery] = useState("");
  const matches = tools.filter(tool => tool.toLowerCase().includes(query.trim().toLowerCase()));
  return (
    <div className="space-y-2">
      <div className="flex items-center justify-between gap-2">
        <span className="font-medium">Tools · {tools.length}</span>
        <input type="search" aria-label="Filter tools" placeholder="Filter tools" className={field}
          value={query} onChange={e => setQuery(e.target.value)} />
      </div>
      <div className="flex max-h-36 flex-wrap gap-1.5 overflow-y-auto">
        {matches.map(tool => <code key={tool} className={badge + " break-all select-text"}>{tool}</code>)}
        {!matches.length && "No matching tools"}
      </div>
    </div>
  );
}

/** Splits a command line into words. Quotes keep words together, as in a terminal. */
function splitArgs(line: string): string[] {
  return Array.from(line.matchAll(/(?:[^\s"']+|"[^"]*"|'[^']*')+/g), ([word]) => word.replace(/"([^"]*)"|'([^']*)'/g, "$1$2"));
}

/** Reads lines like `API_KEY=abc`, also as they are copied from a shell or an .env file. Null when one isn't like that. */
function readEnv(text: string): Record<string, string> | null {
  const pairs = text.split("\n").map(line => line.trim()).filter(Boolean)
    .map(line => line.match(/^(?:export\s+)?([A-Za-z_][A-Za-z0-9_]*)\s*=\s*(["']?)(.*)\2$/));
  return pairs.every(pair => pair !== null) ? Object.fromEntries(pairs.map(([, name, , value]) => [name, value])) : null;
}

type SaveBody = Parameters<typeof api.mcpSave>[0];
type AuthBody = Parameters<typeof api.mcpAuth>[1];

function Creator({ cards, busy, save, close }: {
  cards: Card[];
  busy: boolean;
  save: (body: SaveBody) => void;
  close: () => void;
}) {
  const [remote, setRemote] = useState(false);
  const [error, setError] = useState("");
  const formRef = useRef<HTMLFormElement>(null);
  useEffect(() => {
    requestAnimationFrame(() => formRef.current?.scrollIntoView({ behavior: "instant", block: "center" }));
  }, []);
  function submit(e: FormEvent<HTMLFormElement>) {
    e.preventDefault();
    const data = new FormData(e.currentTarget);
    const get = (key: string) => String(data.get(key) ?? "").trim();
    const name = get("name");
    if (!name) return setError("Enter a connector name.");
    if (cards.some(c => c.name.toLowerCase() === name.toLowerCase())) return setError("That name is already in use.");
    if (remote) {
      const url = get("url");
      try {
        const endpoint = new URL(url);
        if (!["http:", "https:"].includes(endpoint.protocol) || endpoint.username || endpoint.password) throw new Error();
      } catch {
        return setError("Enter the full address, starting with https://, without a user name or password in it.");
      }
      save({ name, transport: "http", url, bearer_token: get("token") || undefined, enabled: true });
    } else {
      const command = get("command");
      if (!command) return setError("Enter a command.");
      const env = readEnv(get("env"));
      if (!env) return setError("Write each key as NAME=value, one per line.");
      save({ name, transport: "stdio", command, args: splitArgs(get("args")), env, enabled: true });
    }
  }
  return (
    <form ref={formRef} onSubmit={submit} onChange={() => setError("")} onKeyDown={e => {
      if (e.key === "Escape" && !busy) { e.stopPropagation(); close(); }
    }} className="rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-3">
      <fieldset disabled={busy} className="grid min-w-0 grid-cols-1 gap-2.5 md:grid-cols-2">
        <legend className="mb-2.5 text-[13px] font-medium">Add custom connector</legend>
        <input autoFocus aria-label="Name" name="name" placeholder="Name" className={field} />
        <div className="flex gap-1" role="group" aria-label="Where it runs">
          {["On this computer", "On the web"].map((label, i) => (
            <button key={label} type="button" aria-pressed={remote === !!i} className={pill(remote === !!i)}
              onClick={() => { setRemote(!!i); setError(""); }}>{label}</button>
          ))}
        </div>
        {remote ? <>
          <input key="url" aria-label="Address" name="url" placeholder="Address, like https://mcp.example.com/mcp" className={field} />
          <input key="token" aria-label="API key, if it needs one" name="token" type="password"
            autoComplete="new-password" placeholder="API key, if it needs one" className={field} />
        </> : <>
          <input key="command" aria-label="Command" name="command" placeholder="Command, like npx" className={field} />
          <input key="args" aria-label="Arguments" name="args" placeholder="Arguments, like -y @acme/mcp-server" className={field} />
          <textarea key="env" aria-label="Keys it needs, one per line" name="env" rows={2} autoComplete="off" spellCheck={false}
            placeholder="Keys it needs, one per line, like API_KEY=abc123" className={field + " h-auto resize-y py-2 md:col-span-2"} />
        </>}
        <div className="flex flex-wrap items-center justify-end gap-2 md:col-span-2">
          {error && <span role="alert" className="mr-auto text-[var(--danger)]">{error}</span>}
          <button type="button" className={secondary} onClick={close}>Cancel</button>
          <button className={primary}>Save</button>
        </div>
      </fieldset>
    </form>
  );
}

/** `link` is the sign-in page, for when NB Code couldn’t open it itself. */
type Notice = { text: string; link?: string | null };

function Details({ c, inProject, awaitingTest, authNotice, busy, test, auth, remove }: {
  c: Card;
  /** Whether the open project uses it. */
  inProject?: { on: boolean; set: (on: boolean) => void };
  awaitingTest: boolean;
  authNotice?: Notice;
  busy: boolean;
  test: () => void;
  auth: (body: AuthBody) => void;
  remove: () => void;
}) {
  const [confirm, setConfirm] = useState(false);
  const [token, setToken] = useState("");
  const http = c.transport === "http";
  const address = http ? c.url : [c.command, ...c.args].join(" ");
  const std = c.auth_standard;
  const stdTag = standardLabel(std);
  // One that needs no key can still have one: somebody saved it.
  const takesKey = http ? std !== "open_mcp" || c.keychain_connected : c.name.toLowerCase().includes("elevenlabs");
  return (
    <div className="nb-reveal space-y-3 border-t border-[var(--border)] bg-[var(--bg)]/40 p-3 text-[var(--fg-muted)]">
      <div className="flex flex-wrap items-center gap-1.5">
        {stdTag && <span className={badge + " text-[var(--accent)]"}>{stdTag}</span>}
        <span className={badge}>{http ? "On the web" : "On this computer"}</span>
        {c.sources.map(source => <span key={source} className={badge}>{source}</span>)}
        {address && <div className="flex min-w-0 flex-[1_1_14rem] items-center gap-1">
          <code className="min-w-0 flex-1 truncate select-all" title={address}>{address}</code>
          <CopyButton className={button} label="Copy connection details" iconOnly text={address} />
        </div>}
      </div>
      {c.auth_note && (
        <p className="text-[11px] leading-relaxed text-[var(--fg-muted)]">{c.auth_note}</p>
      )}
      {c.problem && c.enabled && (
        <p role="status" className="select-text whitespace-pre-wrap break-words text-[11.5px] leading-relaxed text-[var(--danger)]">{c.problem}</p>
      )}
      {authNotice && (
        <div role="status" className="rounded-lg border border-[var(--accent)]/25 bg-[var(--accent-soft)] px-3 py-2 text-[11.5px] leading-relaxed text-[var(--fg)]">
          {authNotice.text}
          {authNotice.link && <> <a href={authNotice.link} target="_blank" rel="noreferrer" className="font-medium text-[var(--accent)] underline">Open the sign-in page</a></>}
        </div>
      )}
      <fieldset disabled={busy} className="space-y-2.5">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          {awaitingTest ? (
            <div className="flex w-full flex-wrap items-center gap-2 rounded-lg bg-[var(--accent-soft)] p-2 pl-3 text-[var(--fg)]">
              <span role="status" className="flex-[1_1_14rem]">Approve access in the browser on the computer running NB Code. It then connects by itself.</span>
              <button className={primary} onClick={test}>Verify now</button>
            </div>
          ) : <button className={std === "open_mcp" ? primary : secondary} onClick={test}>{std === "open_mcp" ? "Connect" : "Test"}</button>}
          {http && std === "oauth2_dcr" && (
            <button className={primary} onClick={() => auth({ open_browser: true })}>
              <ExternalLink size={14} />Sign in
            </button>
          )}
          {http && std === "oauth2_cimd" && (
            <>
              {c.name.toLowerCase().includes("elevenlabs") && (
                <button className={primary} onClick={() => auth({ use_official_stdio: true })}>
                  Run it on this computer instead
                </button>
              )}
              {c.key_portal_url && (
                <a
                  href={c.key_portal_url}
                  target="_blank"
                  rel="noreferrer"
                  className={secondary}
                >
                  <ExternalLink size={14} />Get API key
                </a>
              )}
            </>
          )}
          {http && std === "api_key" && c.key_portal_url && (
            <a
              href={c.key_portal_url}
              target="_blank"
              rel="noreferrer"
              className={secondary}
            >
              <ExternalLink size={14} />Get official token
            </a>
          )}
          {takesKey && c.keychain_connected && (
            <>
              <span className={badge + " inline-flex items-center gap-1 text-[var(--success)]"}><KeyRound size={12} />Key saved</span>
              <button className={secondary} onClick={() => auth({ clear: true })}>Clear</button>
            </>
          )}
          <button className={button + " ml-auto text-[var(--danger)] hover:bg-[var(--surface-hover)]"}
            onBlur={() => setConfirm(false)} onClick={() => {
              if (confirm) remove();
              setConfirm(!confirm);
            }}><Trash2 size={14} />{confirm ? "Confirm?" : "Delete"}</button>
        </div>
        {takesKey && (
          <form className="flex min-w-0 w-full gap-2" onSubmit={e => {
            e.preventDefault();
            if (token.trim()) { auth({ bearer_token: token.trim() }); setToken(""); }
          }}>
            <input className={field + " flex-1"} aria-label="API key or token" type="password"
              autoComplete="new-password" placeholder={c.keychain_connected ? "New API key or token" : "API key or token"}
              value={token} onChange={e => setToken(e.target.value)} />
            <button disabled={!token.trim()} className={secondary}>Save</button>
          </form>
        )}
      </fieldset>
      {inProject && c.enabled && (
        <div data-connector-in-project={c.name} className="flex items-center gap-3">
          <span className="min-w-0 flex-1">
            <span className="block text-[var(--fg)]">Use in this project</span>
            <span className="block text-[11px] leading-relaxed">Claude Code and Codex have lists of their own and don’t follow this.</span>
          </span>
          <Switch label="Use in this project" value={inProject.on} disabled={busy} onChange={inProject.set} />
        </div>
      )}
      {!!c.cached_tools.length && <Inventory tools={c.cached_tools} />}
    </div>
  );
}

const ConnectorRow = memo(function ConnectorRow({ c, open, busy, setExpanded, toggle, children }: {
  c: Card;
  open: boolean;
  busy: boolean;
  setExpanded: (name: string | null) => void;
  toggle: (card: Card) => void;
  children?: React.ReactNode;
}) {
  const now = status(c);
  const ref = useRef<HTMLElement>(null);
  useEffect(() => {
    if (open) requestAnimationFrame(() => ref.current?.scrollIntoView({ behavior: "instant", block: "nearest" }));
  }, [open]);
  return (
    <article ref={ref} data-connector={c.name} className="min-w-0">
      <div className={`flex items-center gap-3 pr-3 transition-colors hover:bg-[var(--surface-hover)] ${open ? "bg-[var(--surface-hover)]" : ""}`}>
        <button type="button" aria-expanded={open} onClick={() => setExpanded(open ? null : c.name)}
          className="flex min-w-0 flex-1 items-center gap-3 py-2.5 pl-3 text-left">
          <span className={c.enabled ? "" : "opacity-60 grayscale"}><ConnectorIcon name={c.name} displayName={c.display_name} /></span>
          <span className="min-w-0 flex-1">
            <span className="block truncate text-[13px] font-medium">{c.display_name}</span>
            <span className="block text-[11.5px] leading-[1.4] text-[var(--fg-muted)] sm:truncate">{c.description}</span>
          </span>
          {now && (
            <span className="flex shrink-0 items-center gap-1.5 text-[11px] tabular-nums text-[var(--fg-muted)]">
              <span className="size-1.5 rounded-full" style={{ background: `var(--${now[0]})` }} />{now[1]}
            </span>
          )}
          <ChevronDown size={14} className={`shrink-0 text-[var(--fg-subtle)] motion-safe:transition-transform ${open ? "rotate-180" : ""}`} />
        </button>
        <Switch label={c.display_name} value={c.enabled} disabled={busy} onChange={() => toggle(c)} />
      </div>
      {children}
    </article>
  );
});

export function ConnectorsPanel({
  projects = [],
  projectId,
  initialFocus = null,
  onNotify,
}: {
  projects?: Array<{ id: string; title: string }>;
  projectId?: string | null;
  initialFocus?: string | null;
  onNotify: (msg: string) => void;
  onOpenBrowser?: () => void;
}) {
  const [cards, setCards] = useState<Card[]>([]);
  const [busy, setBusy] = useState("loading");
  const [failed, setFailed] = useState(false);
  const [query, setQuery] = useState("");
  const [category, setCategory] = useState("All");
  const [expanded, setExpanded] = useState<string | null>(null);
  const [awaitingTest, setAwaitingTest] = useState<string | null>(null);
  const [authNotices, setAuthNotices] = useState<Record<string, Notice | undefined>>({});
  const [adding, setAdding] = useState(false);
  /** Ids of those the open project leaves out. Null without a project. */
  const [leftOut, setLeftOut] = useState<string[] | null>(null);
  const [detected, setDetected] = useState<{ title: string; items: DetectedIntegration[] } | null>(null);
  const [focusOverride, setFocusOverride] = useState<{ id: string; host?: string | null } | null>(null);
  const [builtInCount, setBuiltInCount] = useState(0);
  const addButton = useRef<HTMLButtonElement>(null);

  // Auto-poll connector status while user approves official OAuth 2.1 in their system browser
  useEffect(() => {
    if (!awaitingTest) return;
    let ticks = 0;
    const timer = window.setInterval(async () => {
      ticks += 1;
      if (ticks > 30) {
        window.clearInterval(timer);
        return;
      }
      try {
        const { connectors } = await api.mcpList();
        const match = connectors.find(x => x.name === awaitingTest);
        if (match && (match.status === "connected" || match.keychain_connected)) {
          setCards(connectors);
          setAwaitingTest(null);
          setAuthNotices(prev => ({ ...prev, [awaitingTest]: undefined }));
          onNotify(`Connected to ${match.display_name} (${match.cached_tool_count} tools ready)`);
          window.clearInterval(timer);
        }
      } catch {
        // ignore transient poll error
      }
    }, 2000);
    return () => window.clearInterval(timer);
  }, [awaitingTest, onNotify]);

  useEffect(() => {
    let active = true;
    api.mcpList().then(({ connectors }) => {
      if (active) setCards(connectors);
    }).catch(() => {
      if (active) setFailed(true);
    }).finally(() => {
      if (active) setBusy("");
    });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    setLeftOut(null);
    setDetected(null);
    if (!projectId || projectId === "no-project") return;
    let active = true;
    api.leftOutConnectors(projectId).then(({ left_out }) => active && setLeftOut(left_out), () => {});
    integrations
      .detect(projectId)
      .then((res) => {
        if (active && res.detected.length > 0) setDetected({ title: res.project_title, items: res.detected });
      })
      .catch(() => {});
    return () => { active = false; };
  }, [projectId]);

  // List mutations return complete snapshots. Serialize writes so a late response
  // can't overwrite a newer optimistic switch or probe.
  const run = useCallback(async (action: string, work: () => Promise<void>) => {
    if (busy) return;
    setBusy(action);
    try {
      await work();
    } catch (error) {
      onNotify(`Couldn’t ${action}: ${errorText(error)}`);
    } finally {
      setBusy("");
    }
  }, [busy, onNotify]);

  function update(name: string, changes: Partial<Card>) {
    setCards(current => current.map(c => c.name === name ? { ...c, ...changes } : c));
  }

  const toggle = useCallback((c: Card) => {
    return run("update connector", async () => {
      update(c.name, { enabled: !c.enabled, status: c.enabled ? "disabled" :
        c.cached_tool_count ? "connected" : "unknown" });
      try {
        await api.mcpToggle(c.name, !c.enabled);
      } catch (error) {
        update(c.name, c);
        throw error;
      }
    });
  }, [run]);

  function applyProbe(c: Card, probe: McpProbeResult) {
    update(c.name, {
      status: !c.enabled ? "disabled" : probe.ok ? "connected" : probe.needs_auth ? "needs_auth" : "unavailable",
      problem: probe.ok ? null : probe.message,
      cached_tool_count: probe.tool_count,
      cached_tools: probe.tools,
    });
  }

  async function test(c: Card) {
    const probe = await api.mcpProbe(c.name);
    if (probe.ok) setAwaitingTest(current => current === c.name ? null : current);
    applyProbe(c, probe);
    onNotify(probe.message || (probe.ok ? "Connected" : "Connection failed"));
  }

  /** Goes on right away with what a new connector needs: a sign-in, its key, or nothing. */
  function add(server: CatalogServer, env: Record<string, string>) {
    return run(`add ${server.name}`, async () => {
      const { name, connectors } = await api.addFromCatalog(server.id, env);
      setCards(connectors);
      setExpanded(name);
      const c = connectors.find(card => card.name === name)!;
      if (c.auth_standard === "api_key") onNotify(`${c.display_name} still needs its key`);
      else if (c.auth_standard === "oauth2_dcr") await signIn(c, { open_browser: true });
      else await test(c);
    });
  }

  const authenticate = (c: Card, body: AuthBody) => run("update sign-in", () => signIn(c, body));

  async function signIn(c: Card, body: AuthBody) {
    const result = await api.mcpAuth(c.name, body);
    if (result.connectors) {
      setCards(result.connectors);
      setAuthNotices(prev => ({ ...prev, [c.name]: { text: result.message || "" } }));
      onNotify(result.message || "Connector updated");
      return;
    }
    if (result.probe) applyProbe(c, result.probe);
    if (body.open_browser && result.ok && result.opened_external) {
      setAwaitingTest(c.name);
      setAuthNotices(prev => ({ ...prev, [c.name]: undefined }));
      onNotify(result.message || "Opened the sign-in page in your browser");
      return;
    }
    if (body.open_browser && result.ok && !result.opened_external) {
      if (result.mode === "open_connected") {
        setAwaitingTest(current => current === c.name ? null : current);
        onNotify(result.message || "Connected");
        return;
      }
      if (result.message) {
        setAuthNotices(prev => ({ ...prev, [c.name]: { text: result.message || "", link: result.authorization_url } }));
        if (result.authorization_url) setAwaitingTest(c.name);
        else onNotify(result.message);
      }
      return;
    }
    if (result.ok && !body.open_browser) {
      setAwaitingTest(current => current === c.name ? null : current);
      setAuthNotices(prev => ({ ...prev, [c.name]: undefined }));
      update(c.name, { problem: null, keychain_connected: !body.clear });
      if (!result.probe) update(c.name, {
        status: !c.enabled ? "disabled" : body.clear ? "needs_auth" : "native_ready",
        cached_tools: [], cached_tool_count: 0,
      });
    }
    onNotify(result.message || (!result.ok ? "Sign-in failed" : body.open_browser ? "Sign-in opened" :
      body.clear ? "Key removed" : "Key saved"));
  }

  const startUnifiedOAuth = useCallback(
    async (serviceId: "linear" | "gitlab") => {
      await run(`sign in to ${serviceId}`, async () => {
        let existing = cards.find((c) => c.id === serviceId);
        if (!existing) {
          if (serviceId === "linear") {
            const added = await api.addFromCatalog("linear", {});
            setCards(added.connectors);
            existing = added.connectors.find((c) => c.id === "linear");
          } else {
            const saved = await api.mcpSave({
              name: "gitlab",
              transport: "http",
              url: "https://gitlab.com/api/v4/mcp",
              enabled: true,
            });
            setCards(saved.connectors);
            existing = saved.connectors.find((c) => c.id === "gitlab");
          }
        }
        if (existing) {
          await signIn(existing, { open_browser: true });
        }
      });
    },
    [cards, run],
  );

  const refreshMcpList = useCallback(async () => {
    try {
      const { connectors } = await api.mcpList();
      setCards(connectors);
    } catch {
      // ignore transient error
    }
  }, []);

  function closeCreator() {
    setAdding(false);
    addButton.current?.focus();
  }

  const search = query.trim().toLowerCase();
  const visible = cards
    .filter(
      (c) =>
        !UNIFIED_MCP_IDS.has(c.id) &&
        category !== "Built-in" &&
        (category === "All" || category === c.category) &&
        [c.display_name, c.name, c.description].some((value) => value.toLowerCase().includes(search)),
    )
    .sort((a, b) => a.display_name.localeCompare(b.display_name));
  const groups = [
    { title: "On", rows: visible.filter((c) => c.enabled) },
    { title: "Off", rows: visible.filter((c) => !c.enabled) },
  ].filter((group) => group.rows.length > 0);

  const connectDetected = useCallback(
    (item: DetectedIntegration) => {
      if (item.kind === "builtin") {
        setCategory("All");
        setQuery("");
        setFocusOverride({ id: item.id, host: item.host });
        return;
      }
      const existing = cards.find((c) => c.id === item.id);
      if (existing) {
        setCategory("All");
        setQuery("");
        setExpanded(existing.name);
        return;
      }
      setCategory("All");
      setQuery(item.name);
    },
    [cards],
  );

  const activeMcpCount = cards.filter((c) => c.enabled && !UNIFIED_MCP_IDS.has(c.id)).length;
  const totalToolsCount = cards.filter((c) => c.enabled).reduce((sum, c) => sum + c.cached_tool_count, 0);

  return (
    <section
      aria-label="Integrations"
      data-integrations-settings="true"
      className="space-y-4 text-xs text-[var(--fg)] [&_button:focus-visible]:outline-[var(--accent)]"
    >
      {/* Live status & project auto-detection strip */}
      <div className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]/60 px-3 py-2">
        <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--fg-muted)]">
          <span className="inline-flex items-center gap-1.5 font-medium text-[var(--fg)]">
            <span className="size-1.5 rounded-full bg-[var(--success)]" />
            {builtInCount} built-in
          </span>
          <span>·</span>
          <span>{activeMcpCount} {activeMcpCount === 1 ? "connector" : "connectors"}</span>
          {totalToolsCount > 0 && (
            <>
              <span>·</span>
              <span className="tabular-nums">{totalToolsCount} tools ready</span>
            </>
          )}
        </div>
        <span className="text-[11px] text-[var(--fg-subtle)]">Keys stored in system keychain</span>
      </div>

      {detected && detected.items.length > 0 && !search && (
        <div
          data-detected-integrations="true"
          className="space-y-2 rounded-xl border border-[var(--accent)]/25 bg-[var(--accent-soft)]/45 p-3"
        >
          <div className="flex items-center gap-1.5 text-[11.5px] font-medium text-[var(--fg)]">
            <Sparkles size={13} className="text-[var(--accent)]" />
            <span>Detected in {detected.title}</span>
          </div>
          <div className="flex flex-wrap gap-2">
            {detected.items.map((item) => (
              <button
                key={item.id}
                type="button"
                data-detected-item={item.id}
                onClick={() => connectDetected(item)}
                className="inline-flex items-center gap-2 rounded-lg border border-[var(--border)] bg-[var(--surface)] px-2.5 py-1.5 text-left transition hover:border-[var(--accent)]/50 hover:bg-[var(--surface-hover)]"
              >
                <ConnectorIcon name={item.id} displayName={item.name} size={22} />
                <span className="min-w-0">
                  <span className="block text-[11.5px] font-medium text-[var(--fg)]">{item.name}</span>
                  <span className="block text-[10.5px] text-[var(--fg-muted)]">{item.reason}</span>
                </span>
                {item.connected ? (
                  <span className="ml-1 inline-flex items-center gap-0.5 rounded-full bg-[var(--success)]/15 px-1.5 py-0.5 text-[10px] font-medium text-[var(--success)]">
                    <Check size={10} />
                    On
                  </span>
                ) : (
                  <span className="ml-1 rounded-full bg-[var(--accent)] px-2 py-0.5 text-[10px] font-medium text-[var(--accent-fg)]">
                    Connect
                  </span>
                )}
              </button>
            ))}
          </div>
        </div>
      )}

      <div className="flex flex-wrap items-center gap-2">
        <label className="relative min-w-0 flex-[1_1_12rem] max-sm:basis-full">
          <Search size={14} className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--fg-subtle)]" />
          <input
            type="search"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Filter integrations"
            placeholder="Filter integrations"
            className={field + " w-full pl-8"}
          />
        </label>
        <span className="text-[var(--fg-muted)] empty:-ml-2" role="status">
          {busy === "loading" ? "Loading…" : failed ? "Could not load them" : ""}
        </span>
        <Tooltip label="Sync" hint="Adds what you use in Claude Code, Codex and Cursor" side="bottom">
          <button
            type="button"
            aria-label="Sync connectors"
            disabled={!!busy}
            className={secondary}
            onClick={() =>
              run("sync connectors", async () => {
                const result = await api.mcpSync();
                setCards(result.connectors);
                setFailed(false);
                onNotify("Integrations synced");
              })
            }
          >
            <RefreshCw size={13} className={busy === "sync connectors" ? "motion-safe:animate-spin" : ""} />
            Sync
          </button>
        </Tooltip>
        <button
          ref={addButton}
          aria-expanded={adding}
          disabled={!!busy && !adding}
          className={primary}
          onClick={() => {
            if (!busy) setAdding(!adding);
          }}
        >
          <Plus size={14} />
          Custom connector
        </button>
      </div>
      <div
        role="group"
        aria-label="Category"
        className="nb-segmented-glass nb-no-scrollbar flex w-fit max-w-full gap-0.5 overflow-x-auto rounded-xl p-0.5"
      >
        {categories.map((item) => (
          <button
            key={item}
            type="button"
            aria-pressed={category === item}
            onClick={() => setCategory(item)}
            className={`h-7 shrink-0 rounded-[10px] px-2.5 font-medium transition-colors touch:h-11 ${
              category === item ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
            }`}
          >
            {item}
          </button>
        ))}
      </div>
      {adding && (
        <Creator
          cards={cards}
          busy={!!busy}
          close={closeCreator}
          save={(body) =>
            run("save connector", async () => {
              const { connectors } = await api.mcpSave(body);
              setCards(connectors);
              setFailed(false);
              setQuery("");
              setCategory("All");
              setExpanded(null);
              closeCreator();
              onNotify("Connector added");
            })
          }
        />
      )}

      <IntegrationsSettings
        projects={projects}
        query={query}
        category={category}
        initialFocus={focusOverride?.id ?? initialFocus}
        focusHost={focusOverride?.host ?? null}
        mcpCards={cards}
        leftOut={leftOut}
        projectId={projectId}
        onStartOAuth={startUnifiedOAuth}
        onTestMcp={(card) => run("test connector", () => test(card))}
        onToggleProjectMcp={(name, on) =>
          run("change this project", async () => {
            if (projectId) setLeftOut((await api.useConnectorInProject(projectId, name, on)).left_out);
          })
        }
        onRefreshMcp={refreshMcpList}
        onBuiltInCountChange={setBuiltInCount}
      />

      {groups.map(({ title, rows }) => (
        <div key={title}>
          <h3 className="px-1 pb-1.5 pt-1 text-xs font-medium tabular-nums text-[var(--fg-muted)]">
            {title} · {rows.length}
          </h3>
          <div className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
            {rows.map((c) => (
              <ConnectorRow key={c.name} c={c} open={expanded === c.name} busy={!!busy} setExpanded={setExpanded} toggle={toggle}>
                {expanded === c.name && (
                  <Details
                    c={c}
                    awaitingTest={awaitingTest === c.name}
                    authNotice={authNotices[c.name]}
                    busy={!!busy}
                    auth={(body) => authenticate(c, body)}
                    inProject={
                      projectId && leftOut
                        ? {
                            on: !leftOut.includes(c.id),
                            set: (on) =>
                              run("change this project", async () =>
                                setLeftOut((await api.useConnectorInProject(projectId, c.name, on)).left_out),
                              ),
                          }
                        : undefined
                    }
                    test={() => run("test connector", () => test(c))}
                    remove={() =>
                      run("delete connector", async () => {
                        const result = await api.mcpDelete(c.name);
                        if (!result.ok) throw new Error();
                        setCards(result.connectors);
                        setAwaitingTest((current) => (current === c.name ? null : current));
                        setExpanded(null);
                        onNotify("Connector deleted");
                      })
                    }
                  />
                )}
              </ConnectorRow>
            ))}
          </div>
        </div>
      ))}
      {category !== "Built-in" && (
        <ConnectorCatalog
          have={cards.map((c) => c.name).join()}
          busy={!!busy}
          onAdd={(server, env) => void add(server, env)}
          shows={(server) =>
            !UNIFIED_MCP_IDS.has(server.id) &&
            (category === "All" || category === server.category) &&
            [server.name, server.description].some((value) => value.toLowerCase().includes(search))
          }
        />
      )}
    </section>
  );
}
