import { useEffect, useRef, useState } from "react";
import { Image as ImageIcon, RotateCcw, Sparkles, Upload, X } from "lucide-react";
import { api, errorText } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { keyed } from "../key";
import type { Project } from "../types";
import { ProjectIcon } from "./ProjectIcon";
import { Tooltip } from "./Tooltip";

export function ProjectIconModal({
  project,
  onClose,
  onUpdated,
  onNotify,
}: {
  project: Project;
  onClose: () => void;
  onUpdated: (projectId: string, nextIconPath: string | null) => void;
  onNotify: (msg: string) => void;
}) {
  const [currentIcon, setCurrentIcon] = useState<string | null>(project.icon_path ?? null);
  const [candidates, setCandidates] = useState<Array<{ label: string; path: string }>>([]);
  const [loadingCandidates, setLoadingCandidates] = useState(true);
  const [saving, setSaving] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const [manualPath, setManualPath] = useState("");
  const fileInputRef = useRef<HTMLInputElement>(null);
  const dialogRef = useModalDialog({ onClose });

  useEffect(() => {
    let alive = true;
    setLoadingCandidates(true);
    api
      .projectIconCandidates(project.id)
      .then((res) => {
        if (alive) setCandidates(res.candidates ?? []);
      })
      .catch(() => {})
      .finally(() => {
        if (alive) setLoadingCandidates(false);
      });
    return () => {
      alive = false;
    };
  }, [project.id]);

  const uploadFile = async (file: File) => {
    if (!file.type.startsWith("image/") && !/\.(png|jpe?g|webp|gif|svg|ico)$/i.test(file.name)) {
      onNotify("Choose an image: PNG, JPG, WebP, SVG, GIF or ICO");
      return;
    }
    if (file.size > 8 * 1024 * 1024) {
      onNotify("The image has to be under 8 MB");
      return;
    }
    setSaving(true);
    try {
      const dataUrl = await new Promise<string>((resolve, reject) => {
        const reader = new FileReader();
        reader.onload = () => resolve(String(reader.result || ""));
        reader.onerror = () => reject(new Error("Could not read image file"));
        reader.readAsDataURL(file);
      });
      const res = await api.setProjectIcon(project.id, {
        data_url: dataUrl,
        filename: file.name,
      });
      setCurrentIcon(res.icon_path);
      onUpdated(project.id, res.icon_path);
      onNotify(`${project.title} has a new icon`);
    } catch (e) {
      onNotify(`Could not set the icon: ${errorText(e)}`);
    } finally {
      setSaving(false);
    }
  };

  const applyPath = async (rawPath: string) => {
    const trimmed = rawPath.trim();
    if (!trimmed) return;
    setSaving(true);
    try {
      const res = await api.setProjectIcon(project.id, { path: trimmed });
      setCurrentIcon(res.icon_path);
      onUpdated(project.id, res.icon_path);
      setManualPath("");
      onNotify(`${project.title} has a new icon`);
    } catch (e) {
      onNotify(`Could not set the icon: ${errorText(e)}`);
    } finally {
      setSaving(false);
    }
  };

  useEffect(() => {
    const onNativeDrag = (ev: Event) => {
      const detail = (ev as CustomEvent<{ active?: boolean }>).detail;
      setDragOver(Boolean(detail?.active));
    };
    const onNativeDrop = (ev: Event) => {
      setDragOver(false);
      const paths = (ev as CustomEvent<{ paths?: string[] }>).detail?.paths ?? [];
      if (paths[0]) void applyPath(paths[0]);
    };
    window.addEventListener("nb-native-drag-state", onNativeDrag);
    window.addEventListener("nb-native-file-drop", onNativeDrop);
    return () => {
      window.removeEventListener("nb-native-drag-state", onNativeDrag);
      window.removeEventListener("nb-native-file-drop", onNativeDrop);
    };
  }, [project.id]);

  const resetIcon = async () => {
    setSaving(true);
    try {
      await api.setProjectIcon(project.id, { clear: true });
      setCurrentIcon(null);
      onUpdated(project.id, null);
      onNotify(`${project.title} shows a folder again`);
    } catch (e) {
      onNotify(`Could not remove the icon: ${errorText(e)}`);
    } finally {
      setSaving(false);
    }
  };

  return (
    <div
      data-project-icon-modal="true"
      className="nb-overlay flex items-center justify-center p-4"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={`Icon for ${project.title}`}
        tabIndex={-1}
        className="nb-pop nb-glass-popover max-h-full w-full max-w-[480px] overflow-y-auto rounded-[22px] border border-[var(--border-strong)] p-5 shadow-2xl focus:outline-none"
      >
        <div className="flex items-start justify-between gap-3">
          <div className="flex min-w-0 items-center gap-3">
            <div className="flex h-14 w-14 shrink-0 items-center justify-center rounded-[16px] border border-[var(--border-strong)] bg-[var(--surface-elevated)] shadow-inner">
              <ProjectIcon iconPath={currentIcon} title={project.title} size={44} />
            </div>
            <div className="min-w-0">
              <h2 className="text-[15px] font-semibold text-[var(--fg)]">Project icon</h2>
              <p className="truncate text-[12px] text-[var(--fg-muted)]">{project.title}</p>
            </div>
          </div>
          <button
            type="button"
            onClick={onClose}
            aria-label="Close"
            className="rounded-lg p-1.5 text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        {/* Upload / Drag-and-drop image zone */}
        <div
          onDragOver={(e) => {
            e.preventDefault();
            setDragOver(true);
          }}
          onDragLeave={() => setDragOver(false)}
          onDrop={(e) => {
            e.preventDefault();
            setDragOver(false);
            const file = e.dataTransfer.files?.[0];
            if (file) void uploadFile(file);
          }}
          className={`mt-4 flex flex-col items-center justify-center rounded-2xl border border-dashed px-4 py-5 text-center transition ${
            dragOver
              ? "border-[var(--accent)] bg-[var(--accent-soft)]"
              : "border-[var(--border-strong)] bg-[var(--surface)]/65 hover:border-[var(--accent)]/60"
          }`}
        >
          <input
            ref={fileInputRef}
            type="file"
            accept="image/png,image/jpeg,image/webp,image/svg+xml,image/gif,image/x-icon,.png,.jpg,.jpeg,.webp,.svg,.gif,.ico"
            className="hidden"
            onChange={(e) => {
              const f = e.target.files?.[0];
              if (f) void uploadFile(f);
              e.target.value = "";
            }}
          />
          <Upload className="h-5 w-5 text-[var(--accent)]" />
          <div className="mt-2 text-[12.5px] font-medium text-[var(--fg)]">
            Drop an image here or choose one
          </div>
          <div className="mt-0.5 text-[11px] text-[var(--fg-subtle)]">
            PNG, JPG, WebP, SVG, GIF or ICO, up to 8 MB
          </div>
          <button
            type="button"
            data-upload-project-icon="true"
            disabled={saving}
            onClick={() => fileInputRef.current?.click()}
            className="mt-3 inline-flex items-center gap-1.5 rounded-full bg-[var(--accent)] px-3.5 py-1.5 text-[12px] font-medium text-[var(--accent-fg)] shadow-sm transition hover:brightness-110 active:scale-95 disabled:opacity-50"
          >
            <ImageIcon className="h-3.5 w-3.5" />
            <span>{saving ? "Saving…" : "Choose image…"}</span>
          </button>
        </div>

        {/* Auto-detected icons inside this project's own repository */}
        <div className="mt-4">
          <div className="mb-1.5 flex items-center gap-1.5 text-[11px] font-medium text-[var(--fg-muted)]">
            <Sparkles className="h-3 w-3 text-[var(--accent)]" />
            <span>Found in this project</span>
          </div>
          {loadingCandidates ? (
            <div className="text-[11px] text-[var(--fg-subtle)]">Looking for icons…</div>
          ) : candidates.length > 0 ? (
            <div className="grid grid-cols-3 gap-2">
              {candidates.slice(0, 6).map((c) => {
                const segs = c.path.split("/").filter(Boolean);
                const filename = segs[segs.length - 1] || c.label;
                const parentDir = segs.length > 1 ? segs[segs.length - 2] : "";
                return (
                  <Tooltip key={c.path} label={c.label} side="top">
                  <button
                    type="button"
                    data-icon-candidate={filename}
                    disabled={saving}
                    onClick={() => void applyPath(c.path)}
                    className="flex flex-col items-center gap-1 rounded-xl border border-[var(--border)] bg-[var(--surface)]/80 p-2 text-center transition hover:border-[var(--accent)]/60 hover:bg-[var(--surface-hover)] active:scale-[0.98]"
                  >
                    <img
                      src={keyed(`/api/fs/raw?path=${encodeURIComponent(c.path)}`)}
                      alt={filename}
                      className="h-9 w-9 rounded-[9px] object-cover ring-1 ring-[var(--border)]"
                    />
                    <span className="w-full truncate font-mono text-[10px] font-medium text-[var(--fg)]">
                      {filename}
                    </span>
                    {parentDir && (
                      <span className="w-full truncate font-mono text-[10px] text-[var(--fg-subtle)]">
                        {parentDir}/
                      </span>
                    )}
                  </button>
                  </Tooltip>
                );
              })}
            </div>
          ) : (
            <div className="text-[11px] text-[var(--fg-subtle)]">
              No icons found in this project.
            </div>
          )}
        </div>

        {/* Optional local path input */}
        <div className="mt-4 flex items-center gap-1.5">
          <input
            type="text"
            value={manualPath}
            onChange={(e) => setManualPath(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.nativeEvent.isComposing) void applyPath(manualPath);
            }}
            aria-label="Path of an image"
            placeholder="Or the path of an image, like ~/logo.png"
            className="min-w-0 flex-1 rounded-xl border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-1.5 font-mono text-[11px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none"
          />
          <button
            type="button"
            disabled={saving || !manualPath.trim()}
            onClick={() => void applyPath(manualPath)}
            className="rounded-xl border border-[var(--border-strong)] bg-[var(--surface-elevated)] px-3 py-1.5 text-[11.5px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)] disabled:opacity-40"
          >
            Use
          </button>
        </div>

        {/* Footer actions */}
        <div className="mt-4 flex items-center justify-between border-t border-[var(--border)] pt-3">
          {currentIcon ? (
            <button
              type="button"
              data-reset-project-icon="true"
              disabled={saving}
              onClick={() => void resetIcon()}
              className="inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-[11.5px] font-medium text-[var(--fg-muted)] transition hover:bg-[var(--danger)]/12 hover:text-[var(--danger)]"
            >
              <RotateCcw className="h-3.5 w-3.5" />
              <span>Use a folder instead</span>
            </button>
          ) : (
            <span className="text-[11px] text-[var(--fg-subtle)]">Shown as a folder now</span>
          )}
          <button
            type="button"
            onClick={onClose}
            className="rounded-lg bg-[var(--surface-elevated)] px-3.5 py-1.5 text-[12px] font-medium text-[var(--fg)] transition hover:bg-[var(--surface-hover)]"
          >
            Done
          </button>
        </div>
      </div>
    </div>
  );
}
