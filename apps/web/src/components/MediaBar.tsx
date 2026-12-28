import { Box, Check, Copy, Download, ExternalLink, FileText, Film, FolderOpen, Globe, GripVertical, Image as ImageIcon, Volume2 } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api, errorText } from "../api";
import { isOnThisComputer } from "../daemonTransport";
import { useMediaDragOut } from "../files/dragOut";
import { SaveLink } from "../files/FileItems";
import { MAC } from "../shortcuts";
import { TOOL } from "../visuals/Visual";

export type MediaKind = "video" | "image" | "audio" | "model" | "html" | "file";

const KIND_ICON: Record<MediaKind, typeof FileText> = {
  video: Film,
  image: ImageIcon,
  audio: Volume2,
  model: Box,
  html: Globe,
  file: FileText,
};

export interface MediaBarProps {
  path: string;
  label?: string;
  kind?: MediaKind;
  position?: "top" | "bottom";
  getPreviewEl?: () => HTMLVideoElement | HTMLImageElement | null;
  onOpen?: () => void;
  className?: string;
}

/** Compact header or footer bar for local media cards with native/browser drag-out and quick file actions. */
export function MediaBar({ path, label, kind = "file", position = "top", getPreviewEl, onOpen, className = "" }: MediaBarProps) {
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const timer = useRef<number | null>(null);
  const errorTimer = useRef<number | null>(null);

  const showError = (err: unknown) => {
    setError(errorText(err));
    if (errorTimer.current !== null) window.clearTimeout(errorTimer.current);
    errorTimer.current = window.setTimeout(() => setError(null), 3000);
  };

  useEffect(() => {
    return () => {
      if (timer.current !== null) window.clearTimeout(timer.current);
      if (errorTimer.current !== null) window.clearTimeout(errorTimer.current);
    };
  }, []);

  const { dragging, dragProps } = useMediaDragOut({
    path,
    enabled: Boolean(path),
    getPreviewEl,
    onError: showError,
  });

  const basename = path.split(/[/\\]/).pop() || path;
  const shown = label || basename;
  const Icon = KIND_ICON[kind];
  const here = isOnThisComputer();
  const borderClass = position === "top" ? "border-b" : "border-t";

  const copyFile = () => {
    void api
      .copyFile(path)
      .then(() => {
        setCopied(true);
        if (timer.current !== null) window.clearTimeout(timer.current);
        timer.current = window.setTimeout(() => setCopied(false), 2000);
      })
      .catch(showError);
  };

  const revealInFolder = () => {
    void api.openPath(path, true).catch(showError);
  };

  return (
    <div
      data-media-bar="true"
      className={`flex min-w-0 select-none items-center gap-1 ${borderClass} border-[var(--border)] bg-[var(--surface)] px-2 py-1 text-[11px] text-[var(--fg-muted)] ${className}`}
    >
      <div
        {...dragProps}
        data-drag-file={path}
        data-dragging={dragging ? "true" : undefined}
        title="Drag into Discord, Mail, a post, or Finder"
        className={`flex min-w-0 flex-1 cursor-grab items-center gap-1.5 rounded-md px-1 py-0.5 transition active:cursor-grabbing ${
          dragging ? "bg-[var(--accent-soft)] text-[var(--accent)]" : "hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
        }`}
      >
        <GripVertical aria-hidden className="size-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <Icon aria-hidden className="size-3.5 shrink-0 text-[var(--accent)]" />
        <span className="min-w-0 truncate font-medium text-[var(--fg)]">{shown}</span>
      </div>

      {error && (
        <span role="alert" className="max-w-44 truncate text-[10.5px] text-[var(--danger)]" title={error}>
          {error}
        </span>
      )}

      <div className="flex shrink-0 items-center gap-0.5">
        {here && MAC ? (
          <button
            type="button"
            data-media-copy="true"
            aria-label="Copy file"
            title={copied ? "Copied" : "Copy file"}
            onClick={copyFile}
            className={TOOL}
          >
            {copied ? <Check className="size-3 text-[var(--success)]" /> : <Copy className="size-3" />}
            <span className="hidden sm:inline">{copied ? "Copied" : "Copy"}</span>
          </button>
        ) : (
          <SaveLink
            path={path}
            name={basename}
            data-media-save="true"
            aria-label="Save file"
            title="Save file"
            className={TOOL}
          >
            <Download className="size-3" />
            <span className="hidden sm:inline">Save</span>
          </SaveLink>
        )}

        {here && (
          <button
            type="button"
            data-media-reveal="true"
            aria-label="Show in its folder"
            title="Show in its folder"
            onClick={revealInFolder}
            className={TOOL}
          >
            <FolderOpen className="size-3" />
          </button>
        )}

        {onOpen && (
          <button
            type="button"
            data-media-open="true"
            aria-label="Open file"
            title="Open"
            onClick={onOpen}
            className={TOOL}
          >
            <ExternalLink className="size-3" />
            <span className="hidden sm:inline">Open</span>
          </button>
        )}
      </div>
    </div>
  );
}
