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

/** Kingdom Hearts — Riku ("Way to the Dawn") density ramp for Runes mode. */
const KH_RUNE_RAMP = "·:+×✧✦◇◆❖◈★";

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

/** Subtle Station of Awakening concentric hairline arc behind the Riku mound. */
function drawStationArc(ctx: CanvasRenderingContext2D, width: number, height: number, phase: number, light: boolean) {
  const cx = width * 0.5;
  const cy = height + Math.min(width * 0.16, 46);
  const rOuter = Math.min(width * 0.34, height * 1.48);
  const rInner = rOuter * 0.78;
  ctx.save();
  ctx.strokeStyle = light ? "rgba(74, 58, 168, 0.14)" : "rgba(176, 212, 255, 0.13)";
  ctx.lineWidth = 1;
  ctx.beginPath();
  ctx.arc(cx, cy, rOuter, Math.PI * 1.12, Math.PI * 1.88);
  ctx.stroke();

  ctx.strokeStyle = light ? "rgba(180, 120, 20, 0.12)" : "rgba(255, 216, 122, 0.12)";
  ctx.setLineDash([3, 6]);
  ctx.beginPath();
  ctx.arc(cx, cy, rInner, Math.PI * 1.16, Math.PI * 1.84);
  ctx.stroke();
  ctx.setLineDash([]);

  // Delicate cardinal KH diamonds along the outer Station arc.
  for (let i = -2; i <= 2; i++) {
    const angle = Math.PI * 1.5 + i * 0.16 + Math.sin(phase * 0.6 + i) * 0.008;
    const dx = cx + Math.cos(angle) * rOuter;
    const dy = cy + Math.sin(angle) * rOuter;
    if (dy > 4 && dy < height - 3) {
      const shimmer = 0.25 + 0.2 * Math.sin(phase * 2.1 + i * 1.3);
      drawKHStar(ctx, dx, dy, i === 0 ? 3.2 : 2.1, dawnColorAt(i === 0 ? 0.92 : 0.62, light, shimmer));
    }
  }
  ctx.restore();
}

interface ArcParticle {
  origin: Point2D;
  target: Point2D;
  loft: number;
  progress: number;
  speed: number;
  size: number;
  glyph: string;
  star: boolean;
  jitter: number;
}

/**
 * Live audio-reactive Kingdom Hearts — Riku ("Way to the Dawn") voice mound.
 * Renders either luminous KH Starlight dot-diamonds (Variant B) or KH Twilight Runes (Variant A),
 * launching twilight-violet → moonlit-cyan → dawn-gold particle arcs from the crest while speaking.
 */
export function RikuWaveMound({
  phase,
  mode,
}: {
  phase: "recording" | "writing";
  mode: RikuVisualMode;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);
  const modeRef = useRef(mode);
  const phaseRef = useRef(phase);
  modeRef.current = mode;
  phaseRef.current = phase;

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    const particles: ArcParticle[] = [];
    const smoothBins = new Array<number>(28).fill(0);
    let smoothLevel = 0;
    let raf = 0;
    let prevTime = performance.now();
    let emitAccumulator = 0;
    let clockSec = 0;

    const spawnArc = (width: number, height: number, energy: number, writing: boolean) => {
      const cx = width * 0.5;
      const spreadX = Math.min(width * 0.16, 48);
      const origin: Point2D = {
        x: cx + (Math.random() - 0.5) * spreadX,
        y: height - 10 - Math.min(height * 0.52, energy * height * 0.52),
      };
      // During recording, launch arcs upward toward the live listening/composer zone across the top.
      // During writing, spiral converging motes upward toward the center crest ready to materialize.
      const target: Point2D = writing
        ? {
            x: cx + (Math.random() - 0.5) * Math.min(width * 0.32, 90),
            y: 6 + Math.random() * 14,
          }
        : {
            x: 16 + Math.random() * Math.max(40, width * 0.62),
            y: 4 + Math.random() * 14,
          };
      particles.push({
        origin,
        target,
        loft: 14 + Math.random() * 20,
        progress: 0,
        speed: writing ? 1.35 + Math.random() * 0.6 : 1.05 + Math.random() * 0.75,
        size: 1.5 + Math.random() * 2.2,
        glyph: KH_RUNE_RAMP[Math.min(KH_RUNE_RAMP.length - 1, Math.floor(3 + Math.random() * (KH_RUNE_RAMP.length - 3)))] ?? "✦",
        star: Math.random() > 0.45,
        jitter: (Math.random() - 0.5) * 4,
      });
      if (particles.length > 56) particles.splice(0, particles.length - 56);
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
      const light = isLightTheme();
      const writing = phaseRef.current === "writing";
      const visual = modeRef.current;

      const rawAmp = writing ? 0.42 + 0.16 * Math.sin(clockSec * 5.2) : clampLevel(loudness());
      const rawSpec = writing ? [] : spectrum(smoothBins.length);

      // Boost perceived reactivity so normal voice & test tones produce a full, unmistakable mound (>50% height).
      const boostedAmp = rawAmp > 0.015 ? Math.min(1, Math.pow(rawAmp, 0.68) * 1.18) : 0.12 + 0.04 * Math.sin(clockSec * 2.4);
      smoothLevel += (boostedAmp - smoothLevel) * Math.min(1, dt * 16);

      for (let i = 0; i < smoothBins.length; i++) {
        const u = (i / (smoothBins.length - 1)) * 2 - 1;
        const gaussian = Math.exp(-u * u * 3.1);
        const harmonic = 0.82 + 0.18 * Math.sin(clockSec * (writing ? 7.5 : 5.0) + i * 0.65);
        const specVal = rawSpec[i] ?? 0;
        const targetBin = writing
          ? gaussian * (0.48 + 0.24 * Math.sin(clockSec * 6.5 - Math.abs(u) * 5))
          : Math.min(1, gaussian * Math.max(smoothLevel * 1.05, specVal * 1.1) * harmonic);
        smoothBins[i] = (smoothBins[i] ?? 0) + (targetBin - (smoothBins[i] ?? 0)) * Math.min(1, dt * 18);
      }

      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      ctx.clearRect(0, 0, width, height);

      // 1. Subtle ambient twilight-to-dawn underglow centered at base.
      const glowRadius = Math.min(width * 0.42, 160);
      const baseGlow = ctx.createRadialGradient(width * 0.5, height, 4, width * 0.5, height, glowRadius);
      if (light) {
        baseGlow.addColorStop(0, `rgba(92, 68, 214, ${(0.12 + smoothLevel * 0.12).toFixed(3)})`);
        baseGlow.addColorStop(0.55, `rgba(38, 130, 224, ${(0.06 + smoothLevel * 0.06).toFixed(3)})`);
        baseGlow.addColorStop(1, "rgba(0, 0, 0, 0)");
      } else {
        baseGlow.addColorStop(0, `rgba(116, 82, 238, ${(0.24 + smoothLevel * 0.24).toFixed(3)})`);
        baseGlow.addColorStop(0.5, `rgba(110, 214, 255, ${(0.11 + smoothLevel * 0.14).toFixed(3)})`);
        baseGlow.addColorStop(1, "rgba(0, 0, 0, 0)");
      }
      ctx.fillStyle = baseGlow;
      ctx.fillRect(0, 0, width, height);

      // 2. Subtle Station of Awakening geometric arc behind the mound.
      drawStationArc(ctx, width, height, clockSec, light);

      // 3. Audio-reactive Riku Way to the Dawn mound (Starlight matrix or Twilight Runes).
      const moundWidth = Math.min(width - 20, Math.max(150, width * 0.72));
      const startX = (width - moundWidth) * 0.5;
      const cellX = visual === "runes" ? 7.5 : 5.5;
      const cellY = visual === "runes" ? 8.5 : 5.2;
      const cols = Math.max(12, Math.floor(moundWidth / cellX));
      const maxRows = Math.max(4, Math.floor((height - 8) / cellY));
      const baseY = height - 3;

      if (visual === "runes") {
        ctx.font = "600 8.5px ui-monospace, SFMono-Regular, Menlo, monospace";
        ctx.textAlign = "center";
        ctx.textBaseline = "middle";
      }

      for (let col = 0; col < cols; col++) {
        const normX = cols > 1 ? col / (cols - 1) : 0.5;
        const binPos = normX * (smoothBins.length - 1);
        const b0 = Math.floor(binPos);
        const b1 = Math.min(smoothBins.length - 1, b0 + 1);
        const frac = binPos - b0;
        const binAmp = (smoothBins[b0] ?? 0) * (1 - frac) + (smoothBins[b1] ?? 0) * frac;

        // Subtle Way to the Dawn asymmetry: slightly darker shadow flank on left, brighter dawn crest right-of-center.
        const wingBias = 1 + 0.08 * Math.sin(normX * Math.PI * 2 - 0.6);
        const colHeight = Math.min(1, binAmp * wingBias);
        const activeRows = Math.max(
          Math.abs(normX - 0.5) < 0.36 ? 1 : 0,
          Math.round(colHeight * maxRows),
        );
        const x = startX + (col + 0.5) * (moundWidth / cols);

        for (let row = 0; row < activeRows; row++) {
          const y = baseY - row * cellY - cellY * 0.45;
          const heightRatio = activeRows > 1 ? row / (activeRows - 1) : 1;
          const centerFocus = 1 - Math.min(1, Math.abs(normX - 0.5) * 2.1);
          // Darkness at base/left -> silver-cyan body -> warm dawn gold at peak crest!
          const dawnMix = clampLevel(heightRatio * 0.72 + normX * 0.22 + (row === activeRows - 1 ? 0.16 : 0));
          const alpha = clampLevel(0.32 + centerFocus * 0.48 + heightRatio * 0.28);
          const color = dawnColorAt(dawnMix, light, Math.max(0.68, alpha));

          if (visual === "runes") {
            const rampIdx = Math.min(
              KH_RUNE_RAMP.length - 1,
              Math.floor(clampLevel(heightRatio * 0.6 + centerFocus * 0.4) * (KH_RUNE_RAMP.length - 1)),
            );
            const glyph = KH_RUNE_RAMP[rampIdx] ?? "✦";
            ctx.fillStyle = rgba(color);
            ctx.fillText(glyph, x, y);
          } else {
            const isCrest = row === activeRows - 1 && activeRows >= 3 && centerFocus > 0.35;
            if (isCrest) {
              drawKHStar(ctx, x, y, 2.7 + smoothLevel * 1.1, dawnColorAt(0.95, light, 0.96));
            } else {
              const r = 1.25 + centerFocus * 0.75 + heightRatio * 0.55;
              ctx.fillStyle = rgba(color);
              ctx.beginPath();
              ctx.arc(x, y, r, 0, Math.PI * 2);
              ctx.fill();
            }
          }
        }
      }

      // 4. Parabolic Twilight -> Dawn particle arcs launching upward from the wave crest.
      if (!reduced) {
        const rate = writing ? 18 : rawAmp > 0.04 ? 8 + smoothLevel * 28 : 2.5;
        emitAccumulator += dt * rate;
        while (emitAccumulator >= 1) {
          emitAccumulator -= 1;
          spawnArc(width, height, smoothLevel, writing);
        }

        for (let i = particles.length - 1; i >= 0; i--) {
          const p = particles[i]!;
          p.progress += dt * p.speed;
          if (p.progress >= 1) {
            particles.splice(i, 1);
            continue;
          }
          const pt = dawnArcPoint(p.origin, p.target, p.progress, p.loft);
          const px = pt.x + Math.sin(p.progress * Math.PI * 3) * p.jitter * (1 - p.progress);
          const py = pt.y;
          const fade = Math.sin(p.progress * Math.PI);
          const col = dawnColorAt(p.progress, light, Math.min(0.95, fade * 1.1));
          if (visual === "runes") {
            ctx.font = `600 ${(7 + p.size * 1.1).toFixed(1)}px ui-monospace, SFMono-Regular, Menlo, monospace`;
            ctx.fillStyle = rgba(col);
            ctx.fillText(p.glyph, px, py);
          } else if (p.star || p.progress > 0.72) {
            drawKHStar(ctx, px, py, p.size * (0.85 + 0.45 * fade), col);
          } else {
            ctx.fillStyle = rgba(col);
            ctx.beginPath();
            ctx.arc(px, py, p.size * 0.65, 0, Math.PI * 2);
            ctx.fill();
          }
        }
      }
    };

    raf = requestAnimationFrame(render);
    return () => cancelAnimationFrame(raf);
  }, []);

  return (
    <canvas
      ref={canvasRef}
      data-riku-wave="true"
      aria-hidden="true"
      className="h-[68px] w-full min-w-0 flex-1 select-none"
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
