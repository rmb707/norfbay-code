import { Component, type ErrorInfo, type ReactNode } from "react";
import { AlertTriangle, RefreshCw, X } from "lucide-react";

const CHUNK_RELOAD_KEY = "nb-code-chunk-reload-ts";
const CHUNK_RELOAD_COOLDOWN_MS = 15_000;

export function isChunkLoadError(err: unknown): boolean {
  const msg =
    err instanceof Error
      ? `${err.name} ${err.message}`
      : typeof err === "string"
        ? err
        : "";
  return /Failed to fetch dynamically imported module|Importing a module script failed|ChunkLoadError|error loading dynamically imported module|Expected a JavaScript/i.test(
    msg,
  );
}

/** Reload only while the daemon answers. Without it the browser would replace the app with its own error page. */
async function reloadIfReachable(): Promise<boolean> {
  const reachable = await fetch("/api/health", { cache: "no-store" }).then(
    (r) => r.ok,
    () => false,
  );
  if (reachable) window.location.reload();
  return reachable;
}

/**
 * Part of the app that is not on this page any more was replaced by an update. Load the new
 * version, at most once per 15 seconds so that a broken build can't reload forever.
 */
export function reloadForNewVersion() {
  try {
    const last = Number(window.sessionStorage.getItem(CHUNK_RELOAD_KEY) || 0);
    if (Date.now() - last < CHUNK_RELOAD_COOLDOWN_MS) return;
    window.sessionStorage.setItem(CHUNK_RELOAD_KEY, String(Date.now()));
    void reloadIfReachable();
  } catch {
    // Without storage there is no way to tell a loop. The error card has a button.
  }
}

interface ErrorBoundaryProps {
  children: ReactNode;
  /** How much of the window the error card takes the place of. */
  scope: "app" | "modal" | "panel" | "row";
  /** What broke, as the person knows it: "Settings", "This message". */
  label: string;
  resetKey?: string | number | null;
  onDismiss?: () => void;
}

interface ErrorBoundaryState {
  error: Error | null;
  unreachable: boolean;
}

const FRAME: Record<ErrorBoundaryProps["scope"], string> = {
  app: "flex h-screen w-screen items-center justify-center bg-[var(--bg)] p-6",
  modal: "nb-safe-area fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-sm",
  panel: "flex min-h-[160px] min-w-0 flex-1 items-center justify-center p-4",
  row: "flex",
};
const BUTTON = "rounded-lg px-3 py-1.5 text-xs font-medium transition";

export class ErrorBoundary extends Component<ErrorBoundaryProps, ErrorBoundaryState> {
  state: ErrorBoundaryState = { error: null, unreachable: false };

  static getDerivedStateFromError(error: Error): ErrorBoundaryState {
    return { error, unreachable: false };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error(`${this.props.label} failed to draw`, error, info);
    if (isChunkLoadError(error)) reloadForNewVersion();
  }

  componentDidUpdate(prevProps: ErrorBoundaryProps) {
    if (this.state.error && prevProps.resetKey !== this.props.resetKey) this.reset();
  }

  private reset = () => this.setState({ error: null, unreachable: false });

  private reload = async () => {
    if (!(await reloadIfReachable())) this.setState({ unreachable: true });
  };

  render() {
    const { error, unreachable } = this.state;
    const { scope, label, onDismiss, children } = this.props;
    if (!error) return children;

    const notLoaded = isChunkLoadError(error);
    return (
      <div data-error-boundary={scope} role="alert" className={`${FRAME[scope]} text-[var(--fg)]`}>
        <div className="w-full max-w-sm space-y-3 rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] p-4 text-xs shadow-[var(--shadow-popover)]">
          <div className="flex items-start gap-2.5">
            <AlertTriangle className="mt-0.5 h-4 w-4 shrink-0 text-[var(--warning)]" />
            <div className="min-w-0 flex-1">
              <div className="font-semibold">{notLoaded ? `${label} could not be loaded` : `${label} stopped working`}</div>
              <p className="mt-0.5 leading-relaxed text-[var(--fg-muted)]">
                {unreachable
                  ? "NB Code does not answer. Check your connection and that it is still running."
                  : notLoaded
                    ? "The connection was lost, or NB Code was updated while this window was open. Reload to continue."
                    : "Your threads are saved and running agents carry on."}
              </p>
            </div>
            {onDismiss && (
              <button
                type="button"
                aria-label="Close"
                onClick={onDismiss}
                className="rounded p-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
              >
                <X className="h-3.5 w-3.5" />
              </button>
            )}
          </div>
          {!notLoaded && (
            <pre className="max-h-24 overflow-auto whitespace-pre-wrap rounded-lg border border-[var(--border)] bg-[var(--bg)] px-2 py-1.5 font-mono text-[10.5px] text-[var(--fg-subtle)]">
              {error.message || String(error)}
            </pre>
          )}
          <div className="flex justify-end gap-2">
            {!notLoaded && (
              <button
                type="button"
                onClick={this.reset}
                className={`${BUTTON} border border-[var(--border)] bg-[var(--surface)] hover:bg-[var(--surface-hover)]`}
              >
                Try again
              </button>
            )}
            <button
              type="button"
              onClick={() => void this.reload()}
              className={`${BUTTON} inline-flex items-center gap-1.5 bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110`}
            >
              <RefreshCw className="h-3 w-3" />
              Reload
            </button>
          </div>
        </div>
      </div>
    );
  }
}
