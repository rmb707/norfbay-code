import { useCallback, useEffect, useRef, useState, type MouseEvent } from "react";
import { Check, ExternalLink, RefreshCw, ShieldAlert, X } from "lucide-react";
import { api, errorText } from "../api";
import type { ClusterTarget, ComputerObservation, DesktopWindow, MacPermissionsStatus } from "../types";
import { PaneHead } from "./PaneHead";
import { ConfirmButton } from "./SettingsRows";
import { Tooltip } from "./Tooltip";

const KEYS = [
  ["Enter", "return"],
  ["Tab", "tab"],
  ["Esc", "escape"],
] as const;

/** The place on the window under the pointer. The picture is letterboxed inside its box. */
function placeOnWindow(e: MouseEvent, img: HTMLImageElement) {
  const box = img.getBoundingClientRect();
  const scale = Math.min(box.width / img.naturalWidth, box.height / img.naturalHeight);
  const x = (e.clientX - box.left - (box.width - img.naturalWidth * scale) / 2) / scale;
  const y = (e.clientY - box.top - (box.height - img.naturalHeight * scale) / 2) / scale;
  return x >= 0 && y >= 0 && x <= img.naturalWidth && y <= img.naturalHeight ? { x: Math.round(x), y: Math.round(y) } : null;
}

/** The windows of one computer, this Mac or one reached over SSH, and a way to click and type in them. */
export function ComputerPane({
  computer,
  onBack,
  onNotify,
}: {
  computer: ClusterTarget;
  onBack: () => void;
  onNotify: (msg: string, opts?: { tone?: "success" | "danger" }) => void;
}) {
  const host = computer.id;
  const name = computer.label.split(/\s*\(/)[0];
  const [access, setAccess] = useState<MacPermissionsStatus | null>(null);
  const [windows, setWindows] = useState<DesktopWindow[] | null>(null);
  const [windowsError, setWindowsError] = useState<string | null>(null);
  const [untitled, setUntitled] = useState(false);
  const [view, setView] = useState<ComputerObservation | null>(null);
  const [busy, setBusy] = useState(false);
  const [pc, setPc] = useState<ClusterTarget | null>(null);
  const [changing, setChanging] = useState<"POST" | "DELETE" | null>(null);
  const [text, setText] = useState("");
  const [filter, setFilter] = useState("");
  const imgRef = useRef<HTMLImageElement>(null);
  const wheelRef = useRef(0);

  const loadWindows = useCallback(async () => {
    setWindows(null);
    setWindowsError(null);
    if (host === "mac") api.computerPermissions().then(setAccess, () => setAccess(null));
    else api.computerTargets(true).then(({ targets }) => setPc(targets.find((t) => t.id === host) ?? null), () => setPc(null));
    try {
      setWindows((await api.computerWindows(host)).windows);
    } catch (err) {
      setWindowsError(errorText(err));
    }
  }, [host]);
  useEffect(() => void loadWindows(), [loadWindows]);

  const look = async (what: Parameters<typeof api.computerObserve>[0]) => {
    const { observation } = await api.computerObserve({ ...what, with_screenshot: true });
    setView(observation);
  };

  const work = async (failed: string, action: () => Promise<void>) => {
    if (busy) return false;
    setBusy(true);
    try {
      await action();
      return true;
    } catch (err) {
      onNotify(`${failed}: ${errorText(err)}`, { tone: "danger" });
      return false;
    } finally {
      setBusy(false);
    }
  };

  const changeScreen = async (method: "POST" | "DELETE") => {
    setChanging(method);
    try {
      await api.computerScreen(host, method);
      setView(null);
      await loadWindows();
    } catch (err) {
      onNotify(`${method === "POST" ? "NB Code Screen could not be set up" : "NB Code Screen could not be removed"}: ${errorText(err)}`, { tone: "danger" });
    } finally {
      setChanging(null);
    }
  };

  const openWindow = (w: DesktopWindow) =>
    work("The window could not be shown", () => look({ host: w.host, app: w.app, window_id: w.window_id, pid: w.pid ?? undefined, window_title: w.title }));

  const lookAgain = (now: ComputerObservation) =>
    look({ host: now.target_host, app: now.app, window_id: now.window_id ?? undefined, window_title: now.window_title ?? undefined });

  const act = (body: Omit<Parameters<typeof api.computerAct>[0], "state_id">) =>
    work("That didn't work", async () => {
      if (!view) return;
      await api.computerAct({ state_id: view.state_id, host: view.target_host, app: view.app, window_id: view.window_id ?? undefined, ...body });
      await lookAgain(view);
    });

  const clickAt = (e: MouseEvent, action: string) => {
    const at = imgRef.current && placeOnWindow(e, imgRef.current);
    if (at) void act({ action, ...at });
  };

  const typeText = async () => {
    if (text && (await act({ action: "type", text }))) setText("");
  };

  const openSettings = (pane: "accessibility" | "screen_recording") =>
    api.computerOpenSettings(pane).catch((err) => onNotify(`System Settings didn't open: ${errorText(err)}`, { tone: "danger" }));

  // Apps keep hidden helper windows without a title.
  const titled = windows?.filter((w) => w.title) ?? [];
  const listed = untitled || titled.length === 0 ? (windows ?? []) : titled;
  const query = filter.trim().toLowerCase();
  const controls = (view?.elements ?? []).filter((el) => `${el.label} ${el.role}`.toLowerCase().includes(query));
  const quiet = "h-8 shrink-0 rounded-lg border border-[var(--border)] px-2.5 text-[11.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-45";
  const field = "h-8 min-w-0 flex-1 rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2.5 text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none";
  const problem = (title: string, detail: string, retry: () => void) => (
    <div role="alert" className="space-y-2 rounded-xl border border-[var(--border)] p-3 text-[12px]">
      <div className="font-medium text-[var(--danger)]">{title}</div>
      <div className="text-[var(--fg-muted)] [overflow-wrap:anywhere]">{detail}</div>
      <button type="button" onClick={retry} className={quiet}>
        Try again
      </button>
    </div>
  );

  return (
    <div className="flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden">
      <PaneHead title={name} onBack={onBack}>
        <Tooltip label="Look for windows again" side="bottom">
          <button type="button" onClick={() => void loadWindows()} className="nb-tool-btn">
            <RefreshCw className="h-3.5 w-3.5" />
          </button>
        </Tooltip>
      </PaneHead>

      <div className="min-h-0 flex-1 space-y-3 overflow-y-auto border-t border-[var(--border)] p-3 text-[12px]">
        {host === "mac" && access && !access.all_granted && (
          <div className="space-y-2.5 rounded-xl border border-[var(--warning)]/40 p-3">
            <div className="flex items-center gap-2 font-semibold text-[var(--fg)]">
              <ShieldAlert className="h-4 w-4 shrink-0 text-[var(--warning)]" />
              macOS needs your permission
            </div>
            <ul className="flex flex-wrap gap-x-3 gap-y-1 text-[var(--fg-muted)]">
              {(
                [
                  ["Control of apps", access.accessibility],
                  ["Mouse and keyboard", access.post_event],
                  ["Screen recording", access.screen_recording],
                ] as const
              ).map(([label, ok]) => (
                <li key={label} className="inline-flex items-center gap-1">
                  {ok ? <Check className="h-3.5 w-3.5 text-[var(--success)]" aria-label="Allowed:" /> : <X className="h-3.5 w-3.5 text-[var(--danger)]" aria-label="Missing:" />}
                  {label}
                </li>
              ))}
            </ul>
            <p className="leading-relaxed text-[var(--fg-muted)]">{access.guidance.replaceAll("`", "")}</p>
            <div className="flex flex-wrap gap-1.5">
              <button type="button" onClick={() => void openSettings("accessibility")} className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110">
                <ExternalLink className="h-3.5 w-3.5" />
                Let agents click and type
              </button>
              <button type="button" onClick={() => void openSettings("screen_recording")} className={quiet}>
                Let agents see the screen
              </button>
              <button type="button" onClick={() => void loadWindows()} className={quiet}>
                Check again
              </button>
            </div>
          </div>
        )}

        {pc?.screen_setup && (
          <div className="space-y-2.5 rounded-xl border border-[var(--border)] p-3">
            <div className="font-semibold text-[var(--fg)]">{pc.screen_setup === "install" ? "Let your agents use this PC" : "NB Code Screen has an update"}</div>
            {pc.screen_setup === "install" && (
              <p className="leading-relaxed text-[var(--fg-muted)]">
                This puts NB Code Screen on the PC. Agents can then see its screen, click and type. They can't while you use the PC or it is locked.
              </p>
            )}
            <button
              type="button"
              disabled={busy || Boolean(changing)}
              onClick={() => void changeScreen("POST")}
              className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-45"
            >
              {changing === "POST" && <RefreshCw className="h-3.5 w-3.5 motion-safe:animate-spin" />}
              {changing === "POST" ? "Setting up…" : pc.screen_setup === "install" ? "Set up" : "Update"}
            </button>
          </div>
        )}

        {pc?.screen_setup === "install" ? null : windowsError ? (
          problem("Its windows could not be loaded", windowsError, () => void loadWindows())
        ) : !windows ? (
          <div role="status" className="py-8 text-center text-[var(--fg-subtle)]">Looking for windows…</div>
        ) : windows.length === 0 ? (
          <div className="py-8 text-center text-[var(--fg-subtle)]">No open windows on this computer.</div>
        ) : (
          <div className={view ? "max-h-44 overflow-y-auto" : ""}>
            {listed.map((w) => (
              <button
                key={`${w.window_id}-${w.pid ?? 0}`}
                type="button"
                disabled={busy}
                aria-current={view?.window_id === w.window_id && view?.target_host === w.host ? "true" : undefined}
                onClick={() => void openWindow(w)}
                className="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left hover:bg-[var(--surface-hover)] aria-[current]:bg-[var(--surface-active)]"
              >
                <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{w.title || w.app}</span>
                {w.title !== w.app && <span className="max-w-[40%] shrink-0 truncate text-[11px] text-[var(--fg-subtle)]">{w.title ? w.app : "Untitled"}</span>}
              </button>
            ))}
            {titled.length > 0 && titled.length < windows.length && (
              <button type="button" onClick={() => setUntitled((v) => !v)} className="rounded-lg px-2 py-1.5 text-[11px] text-[var(--fg-subtle)] hover:text-[var(--fg)]">
                {untitled ? "Hide untitled windows" : `Show ${windows.length - titled.length} untitled`}
              </button>
            )}
          </div>
        )}

        {view && (
          <div className="space-y-2">
            <div className="flex items-center gap-1.5">
              <h3 className="min-w-0 flex-1 truncate font-semibold text-[var(--fg)]">{view.window_title || view.app}</h3>
              <button type="button" disabled={busy} onClick={() => void act({ action: "focus_window" })} className={quiet}>
                Bring to front
              </button>
              <Tooltip label="Take a new picture">
                <button type="button" disabled={busy} onClick={() => void work("The window could not be shown", () => lookAgain(view))} className="nb-tool-btn">
                  <RefreshCw className={`h-3.5 w-3.5 ${busy ? "motion-safe:animate-spin" : ""}`} />
                </button>
              </Tooltip>
            </div>
            {view.screenshot_jpeg_base64 ? (
              <>
                <img
                  ref={imgRef}
                  src={`data:image/jpeg;base64,${view.screenshot_jpeg_base64}`}
                  alt={`Window: ${view.window_title || view.app}`}
                  draggable={false}
                  onClick={(e) => clickAt(e, e.shiftKey ? "double_click" : "click")}
                  onContextMenu={(e) => {
                    e.preventDefault();
                    clickAt(e, "right_click");
                  }}
                  onWheel={(e) => {
                    if (Math.abs(e.deltaY) < 15 || Date.now() - wheelRef.current < 250) return;
                    wheelRef.current = Date.now();
                    void act({ action: "scroll", dy: e.deltaY > 0 ? -360 : 360 });
                  }}
                  className={`max-h-[50vh] w-full select-none rounded-xl border border-[var(--border)] bg-[var(--code-bg)] object-contain ${busy ? "opacity-70" : ""}`}
                />
                <p className="text-[11px] text-[var(--fg-subtle)]">Click, right-click and scroll in the picture. Shift+click is a double-click.</p>
              </>
            ) : (
              <p className="rounded-xl border border-[var(--border)] p-3 text-[var(--fg-muted)]">There is no picture of this window. The controls below still work.</p>
            )}
            <form
              onSubmit={(e) => {
                e.preventDefault();
                void typeText();
              }}
              className="flex flex-wrap items-center gap-1.5"
            >
              <input value={text} onChange={(e) => setText(e.target.value)} aria-label="Text to type in this window" placeholder="Type in this window, then press Enter" className={field} />
              {KEYS.map(([label, key]) => (
                <button key={key} type="button" disabled={busy} title={`Press ${label} in this window`} onClick={() => void act({ action: "key", key })} className={quiet}>
                  {label}
                </button>
              ))}
            </form>
            {view.elements.length > 0 && (
              <details className="rounded-xl border border-[var(--border)]">
                <summary className="cursor-pointer px-3 py-2 text-[var(--fg-muted)]">
                  Buttons and fields <span className="tabular-nums text-[var(--fg-subtle)]">{view.elements.length}</span>
                </summary>
                <div className="space-y-1 px-2 pb-2">
                  <div className="flex">
                    <input value={filter} onChange={(e) => setFilter(e.target.value)} aria-label="Find a control" placeholder="Find" className={field} />
                  </div>
                  <div className="max-h-48 overflow-y-auto">
                    {controls.map((el) => (
                      <button
                        key={el.index}
                        type="button"
                        disabled={busy}
                        title="Press it"
                        onClick={() => void act({ action: "ax_press", label: el.label })}
                        className="flex w-full items-center gap-2 rounded-lg px-2 py-1 text-left hover:bg-[var(--surface-hover)] disabled:opacity-45"
                      >
                        <span className="min-w-0 flex-1 truncate text-[var(--fg)]">{el.label || "No name"}</span>
                        <span className="shrink-0 text-[11px] text-[var(--fg-subtle)]">{el.role.replace(/^AX/, "")}</span>
                      </button>
                    ))}
                    {controls.length === 0 && <div className="px-2 py-3 text-center text-[var(--fg-subtle)]">Nothing matches.</div>}
                  </div>
                </div>
              </details>
            )}
          </div>
        )}

        {pc?.available && pc.screen_setup !== "install" && (
          <ConfirmButton
            label={`Remove NB Code Screen from ${name}`}
            question="Agents then can't use its screen."
            disabled={busy || Boolean(changing)}
            onConfirm={() => void changeScreen("DELETE")}
            className="rounded-lg px-2 py-1.5 text-[11px] text-[var(--fg-subtle)] hover:text-[var(--fg)] disabled:opacity-45"
          >
            {changing === "DELETE" ? "Removing…" : "Remove NB Code Screen from this PC"}
          </ConfirmButton>
        )}
      </div>
    </div>
  );
}
