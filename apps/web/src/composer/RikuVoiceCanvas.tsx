import { useEffect, useRef, type RefObject } from "react";
import { loudness, spectrum, useLastTranscription } from "./dictation";

export type RikuVisualMode = "starlight" | "runes";

export const RIKU_STYLE_STORAGE_KEY = "nb.riku.visual";

export interface Point2D {
  x: number;
  y: number;
}

export interface DawnRGBA {
  r: number;
  g: number;
  b: number;
  a: number;
}

export interface WordTarget {
  word: string;
  startIndex: number;
  endIndex: number;
  x: number;
  y: number;
  width: number;
}

/** Clamp noisy/invalid audio metrics safely into [0, 1]. */
export function clampLevel(value: number): number {
  if (!Number.isFinite(value) || value <= 0) return 0;
  if (value >= 1) return 1;
  return value;
}

/**
 * Quadratic Bezier point for a particle arcing from the Riku wave crest (`origin`)
 * to a live word position (`target`), bowing gracefully upward like the Way to the Dawn arc.
 */
export function dawnArcPoint(origin: Point2D, target: Point2D, t: number, loft = 36): Point2D {
  const u = clampLevel(t);
  const inv = 1 - u;
  const dx = target.x - origin.x;
  const controlX = origin.x + dx * 0.42;
  const controlY = Math.min(origin.y, target.y) - Math.max(14, loft) - Math.min(28, Math.abs(dx) * 0.14);
  return {
    x: inv * inv * origin.x + 2 * inv * u * controlX + u * u * target.x,
    y: inv * inv * origin.y + 2 * inv * u * controlY + u * u * target.y,
  };
}

/**
 * Way to the Dawn color purification along an arc or mound height (0 = twilight shadow,
 * 0.55 = moonlit silver-cyan, 1 = warm dawn gold). Adapts automatically for light themes.
 */
export function dawnColorAt(progress: number, lightTheme: boolean, alpha = 1): DawnRGBA {
  const t = clampLevel(progress);
  const a = clampLevel(alpha);
  const stops = lightTheme
    ? [
        { r: 67, g: 45, b: 158 }, // Deep twilight indigo
        { r: 34, g: 122, b: 214 }, // Clear cerulean silver
        { r: 196, g: 128, b: 18 }, // Burnished dawn gold
      ]
    : [
        { r: 118, g: 82, b: 235 }, // Twilight corridor violet
        { r: 152, g: 226, b: 255 }, // Moonlit Riku silver-cyan
        { r: 255, g: 216, b: 122 }, // Way to the Dawn gold
      ];
  if (t < 0.58) {
    const k = t / 0.58;
    return {
      r: Math.round(stops[0].r + (stops[1].r - stops[0].r) * k),
      g: Math.round(stops[0].g + (stops[1].g - stops[0].g) * k),
      b: Math.round(stops[0].b + (stops[1].b - stops[0].b) * k),
      a,
    };
  }
  const k = (t - 0.58) / 0.42;
  return {
    r: Math.round(stops[1].r + (stops[2].r - stops[1].r) * k),
    g: Math.round(stops[1].g + (stops[2].g - stops[1].g) * k),
    b: Math.round(stops[1].b + (stops[2].b - stops[1].b) * k),
    a,
  };
}

/** Extract non-empty word tokens with their character spans for targeted particle bursts. */
export function extractWordTargets(text: string): Array<{ word: string; startIndex: number; endIndex: number }> {
  const out: Array<{ word: string; startIndex: number; endIndex: number }> = [];
  const regex = /\S+/g;
  let match: RegExpExecArray | null;
  while ((match = regex.exec(text)) !== null) {
    out.push({ word: match[0], startIndex: match.index, endIndex: match.index + match[0].length });
  }
  return out;
}

function rgba(c: DawnRGBA): string {
  return `rgba(${c.r},${c.g},${c.b},${c.a.toFixed(3)})`;
}

function isLightTheme(): boolean {
  return typeof document !== "undefined" && document.documentElement.dataset.theme === "light";
}

function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches;
}

/** Draws a crisp 4-point Kingdom Hearts starlight sparkle centered at (x, y). */
function drawKHStar(ctx: CanvasRenderingContext2D, x: number, y: number, radius: number, color: DawnRGBA) {
  if (radius < 0.8) return;
  const inner = radius * 0.34;
  ctx.save();
  ctx.fillStyle = rgba(color);
  ctx.beginPath();
  ctx.moveTo(x, y - radius);
  ctx.lineTo(x + inner, y - inner);
  ctx.lineTo(x + radius, y);
  ctx.lineTo(x + inner, y + inner);
  ctx.lineTo(x, y + radius);
  ctx.lineTo(x - inner, y + inner);
  ctx.lineTo(x - radius, y);
  ctx.lineTo(x - inner, y - inner);
  ctx.closePath();
  ctx.fill();
  ctx.restore();
}

/**
 * Live audio-reactive voice waveform bar using NB Code's native theme colors.
 * Stays calm while waiting for speech and springs up smoothly in real time with voice energy.
 */
export function RikuWaveMound({
  phase,
  mode: _mode,
}: {
  phase: "recording" | "writing";
  mode?: RikuVisualMode;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const phaseRef = useRef(phase);
  phaseRef.current = phase;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const smoothBins = new Array<number>(36).fill(0);
    let smoothLevel = 0;
    let raf = 0;
    let prevTime = performance.now();
    let clockSec = 0;

    const resolveColors = () => {
      const style = getComputedStyle(document.documentElement);
      const accent = style.getPropertyValue("--accent").trim() || (isLightTheme() ? "#2563eb" : "#38bdf8");
      const muted = style.getPropertyValue("--fg-subtle").trim() || (isLightTheme() ? "#94a3b8" : "#64748b");
      return { accent, muted };
    };

    const render = (now: number) => {
      raf = requestAnimationFrame(render);
      const dt = Math.min(0.05, Math.max(0.004, (now - prevTime) / 1000));
      prevTime = now;
      clockSec += dt;

      const width = canvas.clientWidth;
      const height = canvas.clientHeight;
      if (width < 8 || height < 8) return;

      const dpr = Math.min(2, window.devicePixelRatio || 1);
      const targetW = Math.round(width * dpr);
      const targetH = Math.round(height * dpr);
      if (canvas.width !== targetW || canvas.height !== targetH) {
        canvas.width = targetW;
        canvas.height = targetH;
      }

      const reduced = prefersReducedMotion();
      const writing = phaseRef.current === "writing";
      const { accent, muted } = resolveColors();

      const rawAmp = writing ? 0.32 : clampLevel(loudness());
      const rawSpec = writing ? [] : spectrum(smoothBins.length);
      const activeSpeech = rawAmp > 0.015;
      // Fast attack, smooth decay so real speech visibly pops without jitter.
      const boostedAmp = activeSpeech ? Math.min(1, Math.pow(rawAmp, 0.58) * 1.28) : 0;
      const responseRate = boostedAmp > smoothLevel ? 24 : 11;
      smoothLevel += (boostedAmp - smoothLevel) * Math.min(1, dt * responseRate);

      const barW = 3;
      const gap = 3;
      const count = Math.max(12, Math.min(smoothBins.length, Math.floor((width - 4) / (barW + gap))));
      const totalW = count * barW + (count - 1) * gap;
      const startX = (width - totalW) * 0.5;
      const midY = height * 0.5;
      const maxBarH = Math.max(6, height - 4);

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);

      for (let i = 0; i < count; i++) {
        const u = count > 1 ? (i / (count - 1)) * 2 - 1 : 0;
        const envelope = Math.exp(-u * u * 1.45);
        const specIdx = Math.min(rawSpec.length - 1, Math.floor((i / Math.max(1, count)) * rawSpec.length));
        const specVal = rawSpec[specIdx] ?? 0;

        let target: number;
        if (writing) {
          const wave = reduced ? 0.35 : 0.22 + 0.36 * (0.5 + 0.5 * Math.sin(clockSec * 6.2 - i * 0.42));
          target = wave * (0.5 + 0.5 * envelope);
        } else if (activeSpeech || smoothLevel > 0.03) {
          const shimmer = reduced ? 1 : 0.86 + 0.14 * Math.sin(clockSec * 9.5 + i * 0.9);
          target = Math.min(1, Math.max(smoothLevel * 0.95, specVal * 1.15) * (0.42 + 0.58 * envelope) * shimmer);
        } else {
          const breathe = reduced ? 0.1 : 0.09 + 0.03 * Math.sin(clockSec * 2.2 + i * 0.35);
          target = breathe * (0.55 + 0.45 * envelope);
        }

        const prev = smoothBins[i] ?? 0;
        smoothBins[i] = prev + (target - prev) * Math.min(1, dt * (target > prev ? 24 : 12));
        const amp = smoothBins[i]!;
        const barH = Math.max(3, amp * maxBarH);
        const x = startX + i * (barW + gap);
        const y = midY - barH * 0.5;

        ctx.fillStyle = writing || smoothLevel > 0.04 ? accent : muted;
        ctx.globalAlpha = writing ? 0.55 + amp * 0.4 : smoothLevel > 0.04 ? Math.min(1, 0.55 + amp * 0.45) : 0.38;
        ctx.beginPath();
        ctx.roundRect(x, y, barW, barH, barW * 0.5);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
    };

    raf = requestAnimationFrame(render);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <canvas
      ref={canvasRef}
      data-riku-wave="true"
      aria-hidden="true"
      className="h-[30px] w-full min-w-0 flex-1 select-none"
    />
  );
}

interface BurstParticle {
  origin: Point2D;
  target: Point2D;
  loft: number;
  delay: number;
  duration: number;
  size: number;
  star: boolean;
  jitterX: number;
  jitterY: number;
}

/** Measure approximate pixel positions of the newly inserted words inside the composer textarea. */
function measureWordPositions(
  textarea: HTMLTextAreaElement,
  shell: HTMLElement,
  insertedText: string,
): WordTarget[] {
  const words = extractWordTargets(insertedText);
  if (words.length === 0) return [];
  const boxRect = textarea.getBoundingClientRect();
  const shellRect = shell.getBoundingClientRect();
  if (boxRect.width < 20 || shellRect.width < 20) return [];

  const style = getComputedStyle(textarea);
  const full = textarea.value;
  const insertAt = Math.max(0, full.lastIndexOf(insertedText));

  const mirror = document.createElement("div");
  mirror.style.position = "fixed";
  mirror.style.left = "-9999px";
  mirror.style.top = "0";
  mirror.style.visibility = "hidden";
  mirror.style.pointerEvents = "none";
  mirror.style.whiteSpace = "pre-wrap";
  mirror.style.overflowWrap = "break-word";
  mirror.style.wordBreak = "break-word";
  mirror.style.boxSizing = "border-box";
  mirror.style.width = `${boxRect.width}px`;
  mirror.style.font = style.font;
  mirror.style.letterSpacing = style.letterSpacing;
  mirror.style.lineHeight = style.lineHeight;
  mirror.style.padding = style.padding;
  document.body.appendChild(mirror);

  const targets: WordTarget[] = [];
  try {
    const mirrorRect = mirror.getBoundingClientRect();
    const prefix = full.slice(0, insertAt);
    mirror.textContent = "";
    if (prefix) mirror.appendChild(document.createTextNode(prefix));
    let cursor = 0;
    const spans: Array<{ word: (typeof words)[number]; span: HTMLSpanElement }> = [];
    for (const token of words) {
      if (token.startIndex > cursor) {
        mirror.appendChild(document.createTextNode(insertedText.slice(cursor, token.startIndex)));
      }
      const span = document.createElement("span");
      span.textContent = token.word;
      mirror.appendChild(span);
      spans.push({ word: token, span });
      cursor = token.endIndex;
    }
    const baseOffsetX = boxRect.left - shellRect.left;
    const baseOffsetY = boxRect.top - shellRect.top - textarea.scrollTop;
    for (const { word, span } of spans) {
      const r = span.getBoundingClientRect();
      const x = baseOffsetX + (r.left - mirrorRect.left) + r.width * 0.5;
      const y = baseOffsetY + (r.top - mirrorRect.top) + r.height * 0.5;
      if (y >= 4 && y <= shellRect.height - 4) {
        targets.push({
          ...word,
          x: Math.max(12, Math.min(shellRect.width - 12, x)),
          y,
          width: Math.max(8, r.width),
        });
      }
    }
  } finally {
    mirror.remove();
  }
  return targets;
}

/**
 * Non-blocking KH Riku particle-arc overlay mounted over `.nb-composer-shell`.
 * When Riku commits a dictation into the draft, luminous twilight-violet → silver-cyan → dawn-gold
 * streams sweep out of the bottom-center crest directly onto each newly materialized word.
 */
export function RikuMaterializeOverlay({
  draftKey,
  textareaRef,
}: {
  draftKey: string;
  textareaRef: RefObject<HTMLTextAreaElement | null>;
}) {
  const burst = useLastTranscription();
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const lastPlayedId = useRef(0);

  useEffect(() => {
    if (!burst || burst.id === lastPlayedId.current || burst.draftKey !== draftKey) return;
    if (Date.now() - burst.at > 1500) return;
    lastPlayedId.current = burst.id;
    if (prefersReducedMotion()) return;

    const canvas = canvasRef.current;
    const textarea = textareaRef.current;
    const shell = canvas?.parentElement;
    if (!canvas || !textarea || !shell) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let raf = 0;
    let cancelled = false;

    // Wait one frame so React has painted the newly inserted draft text into the textarea.
    raf = requestAnimationFrame(() => {
      if (cancelled) return;
      const width = shell.clientWidth;
      const height = shell.clientHeight;
      if (width < 20 || height < 20) return;
      const targets = measureWordPositions(textarea, shell, burst.text);
      if (targets.length === 0) return;

      const dpr = Math.min(2, window.devicePixelRatio || 1);
      canvas.width = Math.round(width * dpr);
      canvas.height = Math.round(height * dpr);

      const origin: Point2D = { x: width * 0.5, y: height - 14 };
      const light = isLightTheme();
      const particles: BurstParticle[] = [];
      const maxWords = targets.slice(0, 26);
      const stagger = Math.min(0.055, 0.42 / Math.max(1, maxWords.length));

      maxWords.forEach((word, idx) => {
        const count = Math.min(8, Math.max(4, Math.round(word.width / 10)));
        for (let i = 0; i < count; i++) {
          const offsetX = (i / Math.max(1, count - 1) - 0.5) * word.width * 0.85;
          particles.push({
            origin: {
              x: origin.x + (Math.random() - 0.5) * 34,
              y: origin.y + (Math.random() - 0.5) * 6,
            },
            target: {
              x: word.x + offsetX,
              y: word.y + (Math.random() - 0.5) * 5,
            },
            loft: 22 + Math.random() * 26,
            delay: idx * stagger + Math.random() * 0.04,
            duration: 0.34 + Math.random() * 0.16,
            size: 1.8 + Math.random() * 2.1,
            star: i % 2 === 0,
            jitterX: (Math.random() - 0.5) * 6,
            jitterY: (Math.random() - 0.5) * 4,
          });
        }
      });

      const totalSec = maxWords.length * stagger + 0.65;
      const startTime = performance.now();

      const draw = (now: number) => {
        if (cancelled) return;
        const elapsed = (now - startTime) / 1000;
        ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
        ctx.clearRect(0, 0, width, height);

        if (elapsed >= totalSec) return;

        // Subtle fading bottom crest echo while the arc launches.
        const crestAlpha = Math.max(0, 1 - elapsed / (totalSec * 0.72));
        if (crestAlpha > 0.02) {
          const grad = ctx.createRadialGradient(origin.x, height, 2, origin.x, height, 92);
          grad.addColorStop(0, `rgba(146, 222, 255, ${(crestAlpha * 0.28).toFixed(3)})`);
          grad.addColorStop(0.55, `rgba(118, 82, 235, ${(crestAlpha * 0.14).toFixed(3)})`);
          grad.addColorStop(1, "rgba(0, 0, 0, 0)");
          ctx.fillStyle = grad;
          ctx.fillRect(0, 0, width, height);
        }

        // Landing starlight glow behind each word right as its arc arrives.
        maxWords.forEach((word, idx) => {
          const landAt = idx * stagger + 0.36;
          const sinceLand = elapsed - landAt;
          if (sinceLand > -0.05 && sinceLand < 0.28) {
            const flash = Math.max(0, 1 - Math.abs(sinceLand - 0.06) / 0.22);
            const g = ctx.createRadialGradient(word.x, word.y, 1, word.x, word.y, Math.max(18, word.width * 0.65));
            g.addColorStop(0, rgba(dawnColorAt(0.95, light, flash * 0.32)));
            g.addColorStop(1, "rgba(0,0,0,0)");
            ctx.fillStyle = g;
            ctx.fillRect(word.x - word.width, word.y - 16, word.width * 2, 32);
          }
        });

        for (const p of particles) {
          const local = (elapsed - p.delay) / p.duration;
          if (local <= 0 || local >= 1.25) continue;
          const t = Math.min(1, local);
          const eased = 1 - Math.pow(1 - t, 2.2);
          const pt = dawnArcPoint(p.origin, p.target, eased, p.loft);
          const x = pt.x + Math.sin(t * Math.PI) * p.jitterX;
          const y = pt.y + Math.sin(t * Math.PI) * p.jitterY;
          const alpha = local <= 1 ? Math.sin(t * Math.PI * 0.85 + 0.15) : Math.max(0, 1 - (local - 1) / 0.25);
          const col = dawnColorAt(eased, light, alpha * 0.95);
          if (p.star || eased > 0.78) {
            drawKHStar(ctx, x, y, p.size * (local > 0.9 ? 1.35 : 0.95), col);
          } else {
            ctx.fillStyle = rgba(col);
            ctx.beginPath();
            ctx.arc(x, y, p.size * 0.6, 0, Math.PI * 2);
            ctx.fill();
          }
        }

        raf = requestAnimationFrame(draw);
      };

      raf = requestAnimationFrame(draw);
    });

    return () => {
      cancelled = true;
      cancelAnimationFrame(raf);
      ctx.clearRect(0, 0, canvas.width, canvas.height);
    };
  }, [burst, draftKey, textareaRef]);

  return (
    <canvas
      ref={canvasRef}
      data-riku-materialize="true"
      aria-hidden="true"
      className="pointer-events-none absolute inset-0 z-20 h-full w-full rounded-[24px]"
    />
  );
}
