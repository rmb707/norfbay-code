import { useEffect, useState, type ReactNode } from "react";
import { ArrowRight, ArrowUpCircle, Check, ExternalLink, X } from "lucide-react";
import { useModalDialog } from "../hooks/useModalDialog";
import { NorfBayMonogram } from "./NBCodeLogo";
import type { ChangeBadgeKind, ReleaseEntry, UpdatesSummaryPayload } from "../types";
import type { SettingsSection } from "./SettingsModal";

/** "NEW" from the release feed reads as "New". */
export function badgeLabel(kind: ChangeBadgeKind): string {
  return kind.charAt(0) + kind.slice(1).toLowerCase();
}

function releaseDate(iso: string): string {
  const [y, m, d] = iso.split("-").map(Number);
  if (!y || !m || !d) return iso;
  return new Date(y, m - 1, d).toLocaleDateString(undefined, { month: "long", day: "numeric", year: "numeric" });
}

/** Release notes mark commands with backticks. */
function withCode(text: string): ReactNode {
  return text.split("`").map((part, i) =>
    i % 2 ? <code key={i} className="rounded bg-[var(--surface-active)] px-1 py-px font-mono text-[10.5px] text-[var(--fg)]">{part}</code> : part,
  );
}

export function badgeStyle(kind: ChangeBadgeKind): string {
  switch (kind) {
    case "NEW":
      return "border-[var(--success)]/35 bg-[var(--success)]/12 text-[var(--success)]";
    case "HARNESS":
      return "border-[var(--accent)]/40 bg-[var(--accent-soft)] text-[var(--accent)]";
    case "SECURITY":
      return "border-[var(--warning)]/40 bg-[var(--warning)]/12 text-[var(--warning)]";
    case "IMPROVED":
      return "border-[var(--border-strong)] bg-[var(--surface-active)] text-[var(--fg)]";
    case "FIX":
    default:
      return "border-[var(--border-strong)] bg-[var(--surface)] text-[var(--fg-muted)]";
  }
}

export function WhatsNewModal({
  updates,
  initialIncoming = false,
  installingApp = false,
  onInstallApp,
  onOpenSection,
  onAcknowledge,
  onClose,
}: {
  updates: UpdatesSummaryPayload;
  initialIncoming?: boolean;
  installingApp?: boolean;
  onInstallApp?: () => void;
  onOpenSection: (section: SettingsSection) => void;
  onAcknowledge: (version: string) => void;
  onClose: () => void;
}) {
  const incoming = updates.app.update_available ? updates.app.incoming_release : null;
  const releases: ReleaseEntry[] = [
    ...(incoming ? [incoming] : []),
    ...updates.changelog.filter((r) => !incoming || r.version !== incoming.version),
  ];

  const defaultVersion = (initialIncoming && incoming?.version) || updates.app.current_version;
  const [selectedVersion, setSelectedVersion] = useState<string>(defaultVersion);

  useEffect(() => {
    setSelectedVersion(defaultVersion);
  }, [defaultVersion]);

  // A build of a version that has no notes yet shows the newest notes there are.
  const active = releases.find((r) => r.version === selectedVersion) ?? releases[0];
  const isIncomingView = Boolean(incoming && active.version === incoming.version);

  const handleDismiss = () => {
    if (!isIncomingView) {
      onAcknowledge(updates.app.current_version);
    }
    onClose();
  };

  const dialogRef = useModalDialog({ onClose: handleDismiss });

  return (
    <div
      data-whats-new-modal="true"
      className="nb-overlay flex items-center justify-center p-4"
      onMouseDown={(e) => e.target === e.currentTarget && handleDismiss()}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="What's new in NB Code"
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex max-h-[82dvh] w-full max-w-[560px] flex-col overflow-hidden rounded-2xl border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] text-xs focus:outline-none"
      >
        <div className="relative border-b border-[var(--border)] bg-[var(--bg)]/80 px-5 pt-5 pb-4">
          <div className="flex items-start justify-between gap-3">
            <div className="flex items-center gap-3">
              <div className="grid h-9 w-9 shrink-0 place-items-center rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] text-[var(--accent)]">
                <NorfBayMonogram className="h-4.5 w-5.5" />
              </div>
              <div>
                <div className="flex flex-wrap items-center gap-2">
                  <span className="text-sm font-semibold text-[var(--fg)]">
                    {isIncomingView ? "Update available" : "What's new in NB Code"}
                  </span>
                  <span className="inline-flex items-center gap-1 rounded-full border border-[var(--accent)]/35 bg-[var(--accent-soft)] px-2 py-0.5 tabular-nums text-[10.5px] font-semibold text-[var(--accent)]">
                    {active.version}
                  </span>
                </div>
                <div className="mt-1 flex items-center gap-2 tabular-nums text-[10.5px] text-[var(--fg-subtle)]">
                  <span>{releaseDate(active.released_at)}</span>
                  {active.channel !== "stable" && <span className="capitalize">· {active.channel}</span>}
                  {active.html_url && (
                    <>
                      <span>·</span>
                      <a
                        href={active.html_url}
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-0.5 text-[var(--fg-muted)] hover:text-[var(--fg)]"
                      >
                        Release notes <ExternalLink className="h-2.5 w-2.5" />
                      </a>
                    </>
                  )}
                </div>
              </div>
            </div>
            <button
              type="button"
              onClick={handleDismiss}
              aria-label="Close"
              title="Close"
              className="rounded-md p-1 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
            >
              <X size={16} />
            </button>
          </div>

          {releases.length > 1 && (
            <div className="mt-3.5 flex flex-wrap items-center gap-1.5">
              {releases.slice(0, 6).map((rel) => {
                const isSelected = rel.version === active.version;
                const isRelIncoming = Boolean(incoming && rel.version === incoming.version);
                return (
                  <button
                    key={rel.version}
                    type="button"
                    aria-pressed={isSelected}
                    data-whats-new-version={rel.version}
                    onClick={() => setSelectedVersion(rel.version)}
                    className={`inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 tabular-nums text-[10.5px] transition ${
                      isSelected
                        ? "border-[var(--accent)] bg-[var(--accent-soft)] font-semibold text-[var(--fg)]"
                        : "border-[var(--border)] bg-[var(--surface)] text-[var(--fg-muted)] hover:border-[var(--border-strong)] hover:text-[var(--fg)]"
                    }`}
                  >
                    <span>{rel.version}</span>
                    {isRelIncoming && (
                      <span className="text-[10px] text-[var(--accent)]">available</span>
                    )}
                    {rel.version === updates.app.current_version && !isRelIncoming && (
                      <span className="text-[10px] text-[var(--fg-subtle)]">yours</span>
                    )}
                  </button>
                );
              })}
            </div>
          )}
        </div>

        <div className="min-h-0 flex-1 space-y-3 overflow-y-auto px-5 py-4">
          <div>
            <h2 className="text-[13.5px] font-semibold text-[var(--fg)]">{active.headline}</h2>
            {active.summary && (
              <p className="mt-1 text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
                {withCode(active.summary)}
              </p>
            )}
          </div>

          <div className="space-y-2">
            {active.highlights.map((item, idx) => (
              <div
                key={`${active.version}-${idx}`}
                data-feature-badge={item.badge}
                className="flex items-start justify-between gap-3 rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)] px-3.5 py-3"
              >
                <div className="min-w-0 flex-1 space-y-1">
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[12px] font-semibold text-[var(--fg)]">{item.title}</span>
                    <span
                      className={`inline-flex shrink-0 items-center rounded-md border px-1.5 py-0.5 tabular-nums text-[10px] font-semibold tracking-wide ${badgeStyle(
                        item.badge,
                      )}`}
                    >
                      {badgeLabel(item.badge)}
                    </span>
                  </div>
                  {item.summary && (
                    <p className="text-[11px] leading-relaxed text-[var(--fg-muted)]">
                      {withCode(item.summary)}
                    </p>
                  )}
                </div>

                {item.action_section && !isIncomingView && (
                  <button
                    type="button"
                    onClick={() => {
                      onAcknowledge(updates.app.current_version);
                      onClose();
                      onOpenSection(item.action_section as SettingsSection);
                    }}
                    className="inline-flex shrink-0 items-center gap-1 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-2.5 py-1 text-[10.5px] font-medium text-[var(--fg-muted)] transition hover:border-[var(--accent)] hover:text-[var(--fg)]"
                  >
                    <span>Open</span>
                    <ArrowRight className="h-3 w-3" />
                  </button>
                )}
              </div>
            ))}
          </div>
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-[var(--border)] bg-[var(--bg)]/70 px-5 py-3">
          <button
            type="button"
            onClick={() => {
              if (!isIncomingView) onAcknowledge(updates.app.current_version);
              onClose();
              onOpenSection("updates");
            }}
            className="inline-flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] bg-[var(--surface)] px-3 py-1.5 text-[11px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)]"
          >
            All updates
          </button>

          <div className="flex items-center gap-2">
            {isIncomingView && updates.app.can_install && onInstallApp ? (
              <button
                type="button"
                disabled={installingApp}
                onClick={onInstallApp}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3.5 py-1.5 text-[11.5px] font-semibold text-[var(--accent-fg)] transition hover:opacity-95 disabled:opacity-50"
              >
                <ArrowUpCircle className="h-3.5 w-3.5" />
                <span>{installingApp ? "Updating…" : "Update and restart"}</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={handleDismiss}
                className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-4 py-1.5 text-[11.5px] font-semibold text-[var(--accent-fg)] transition hover:opacity-95"
              >
                <Check className="h-3.5 w-3.5" />
                <span>Got it</span>
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
