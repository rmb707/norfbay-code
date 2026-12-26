import { readTurnMeta } from "../turnFailure";
import type { TimelineItem } from "../types";

let sharedAudioCtx: AudioContext | null = null;

/**
 * Calibrated, subtle macOS-inspired Web Audio chimes (zero external MP3 bloat).
 * Pitch-differentiated so you instantly know Attention vs Complete vs Error without looking.
 */
export function playSubtleChime(kind: "attention" | "error" | "complete"): void {
  try {
    const Ctx = window.AudioContext || (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!Ctx) return;
    if (!sharedAudioCtx) sharedAudioCtx = new Ctx();
    const ctx = sharedAudioCtx;
    if (ctx.state === "suspended") {
      void ctx.resume().catch(() => {});
    }
    const now = ctx.currentTime;
    const notes =
      kind === "attention"
        ? [587.33, 880] // Crisp D5 -> A5 upward fifth (inviting attention)
        : kind === "error"
          ? [392, 311.13] // Gentle G4 -> Eb4 downward minor third
          : [523.25, 659.25]; // Warm C5 -> E5 soft major third

    notes.forEach((freq, idx) => {
      const osc = ctx.createOscillator();
      const gain = ctx.createGain();
      osc.type = "sine";
      osc.frequency.setValueAtTime(freq, now + idx * 0.085);
      gain.gain.setValueAtTime(0.0001, now + idx * 0.085);
      gain.gain.exponentialRampToValueAtTime(0.045, now + idx * 0.085 + 0.015);
      gain.gain.exponentialRampToValueAtTime(0.0001, now + idx * 0.085 + 0.22);
      osc.connect(gain);
      gain.connect(ctx.destination);
      osc.start(now + idx * 0.085);
      osc.stop(now + idx * 0.085 + 0.24);
    });
  } catch {
    // Audio playback blocked before user gesture.
  }
}

/** Times in the reader's own time zone and style. Empty for a missing or unreadable date. */
function timeFormatter(options: Intl.DateTimeFormatOptions) {
  const format = new Intl.DateTimeFormat(undefined, options);
  return (iso?: string | null): string => {
    const date = new Date(iso ?? NaN);
    return Number.isNaN(date.getTime()) ? "" : format.format(date);
  };
}

const formatTimeOnly = timeFormatter({ hour: "numeric", minute: "2-digit" });
const formatTimeAndDay = timeFormatter({ month: "short", day: "numeric", hour: "numeric", minute: "2-digit" });
/** Today's times stand alone, older ones come with their day. */
export const formatTimeShort = (iso?: string | null): string =>
  new Date(iso ?? NaN).toDateString() === new Date().toDateString() ? formatTimeOnly(iso) : formatTimeAndDay(iso);
export const formatTimeFull = timeFormatter({
  month: "short",
  day: "numeric",
  year: "numeric",
  hour: "numeric",
  minute: "2-digit",
  timeZoneName: "short",
});

export function threadAsMarkdown({
  projectTitle,
  threadTitle,
  branch,
  model,
  timeline,
}: {
  projectTitle: string;
  threadTitle: string;
  branch?: string | null;
  model?: string | null;
  timeline: TimelineItem[];
}): string {
  const headerLines = [
    `# ${projectTitle} — ${threadTitle}`,
    "",
    `- **Exported:** ${formatTimeFull(new Date().toISOString())}`,
    branch ? `- **Branch:** \`${branch}\`` : null,
    model ? `- **Model:** \`${model}\`` : null,
    "",
    "---",
    "",
  ].filter((x): x is string => x !== null);

  const bodyBlocks = timeline
    .filter((it) => it.role === "user" || it.role === "assistant" || it.role === "receipt")
    .map((it) => {
      const stamp = formatTimeFull(it.created_at);
      const who =
        it.role === "user"
          ? "You"
          : it.role === "receipt"
            ? (readTurnMeta(it.metadata_json).agent?.name ?? "Agent")
            : it.model || it.provider_id || "Assistant";
      return `## ${who}${stamp ? ` · ${stamp}` : ""}\n\n${it.content.trim()}\n`;
    });

  return [...headerLines, ...bodyBlocks].join("\n");
}

/** Saves text as a file named after `title`. */
export function saveMarkdown(title: string, md: string): void {
  const slug = title
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 60) || "nb-thread";
  const blob = new Blob([md], { type: "text/markdown;charset=utf-8" });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = `${slug}.md`;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  window.setTimeout(() => URL.revokeObjectURL(url), 1000);
}
