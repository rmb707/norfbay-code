import mermaid from "mermaid";
import { lazy, Suspense, useEffect, useId, useState } from "react";
import { fadeAtMore } from "../tabKeys";

const LargePicture = lazy(() => import("../files/LargeViews").then((m) => ({ default: m.LargePicture })));

const FONT = "system-ui, -apple-system, 'Segoe UI', sans-serif";

/** Mermaid mixes shades itself, for which it needs plain colors. */
function solid(name: string): string {
  const probe = document.createElement("span");
  probe.style.color = `var(${name})`;
  document.body.append(probe);
  const color = getComputedStyle(probe).color;
  probe.remove();
  const canvas = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  if (!canvas) return color;
  canvas.canvas.width = canvas.canvas.height = 1;
  // What lets the surface shine through is painted onto it.
  canvas.fillStyle = getComputedStyle(document.documentElement).getPropertyValue("--surface").trim() || "#141419";
  canvas.fillRect(0, 0, 1, 1);
  canvas.fillStyle = color;
  canvas.fillRect(0, 0, 1, 1);
  const [r, g, b] = canvas.getImageData(0, 0, 1, 1).data;
  return `#${[r, g, b].map((part) => part.toString(16).padStart(2, "0")).join("")}`;
}

function dress() {
  const [surface, raised, fg, muted, line, accent, soft] = ["--surface", "--surface-elevated", "--fg", "--fg-muted", "--fg-subtle", "--accent", "--accent-soft"].map(solid);
  const chart = Object.fromEntries(Array.from({ length: 8 }, (_, i) => solid(`--chart-${i + 1}`)).flatMap((color, i) => [[`pie${i + 1}`, color], [`git${i}`, color]]));
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    suppressErrorRendering: true,
    theme: "base",
    fontFamily: FONT,
    flowchart: { curve: "basis", padding: 14 },
    themeVariables: {
      darkMode: getComputedStyle(document.documentElement).colorScheme.includes("dark"),
      fontFamily: FONT, fontSize: "14px",
      background: surface, mainBkg: raised, primaryColor: raised, secondaryColor: soft, tertiaryColor: surface,
      primaryTextColor: fg, secondaryTextColor: fg, tertiaryTextColor: fg, textColor: fg, nodeTextColor: fg, titleColor: fg,
      primaryBorderColor: accent, secondaryBorderColor: accent, tertiaryBorderColor: line, nodeBorder: accent, clusterBkg: surface, clusterBorder: line,
      lineColor: line, edgeLabelBackground: surface, labelBackground: surface,
      actorBkg: raised, actorBorder: accent, actorTextColor: fg, actorLineColor: line, signalColor: muted, signalTextColor: fg,
      labelBoxBkgColor: raised, labelBoxBorderColor: line, labelTextColor: fg, loopTextColor: fg, noteBkgColor: soft, noteTextColor: fg, noteBorderColor: accent,
      activationBkgColor: soft, activationBorderColor: accent, pieTitleTextColor: fg, pieSectionTextColor: "#ffffff", pieLegendTextColor: fg,
      pieStrokeColor: surface, pieOuterStrokeColor: surface, ...chart,
    },
  });
}

/** Mermaid keeps its settings in one place, so one diagram is drawn after the other. */
let line: Promise<unknown> = Promise.resolve();
function draw(id: string, source: string): Promise<{ url: string; width: number }> {
  const next = line.then(async () => {
    dress();
    await mermaid.parse(source);
    const { svg } = await mermaid.render(id, source);
    const width = Number(svg.match(/viewBox="[-\d.]+ [-\d.]+ ([\d.]+)/)?.[1]) || 600;
    // Without a size of its own a picture is as wide as it likes.
    const sized = svg.replace(/(<svg[^>]*?) width="100%"/, `$1 width="${Math.ceil(width)}"`);
    return { url: `data:image/svg+xml;charset=utf-8,${encodeURIComponent(sized)}`, width };
  });
  line = next.catch(() => {});
  return next;
}

/** Smaller than this its words can't be read, so then it scrolls. */
const READABLE = 0.6;
const showsMore = (box: HTMLElement | null) => fadeAtMore(box);

/** A Mermaid diagram in the colors of the app. As a picture, so that nothing in it can run or load anything. */
export default function Diagram({ source, onWrong }: { source: string; onWrong: (why: string) => void }) {
  const id = `nb-diagram-${useId().replace(/\W/g, "")}`;
  const [picture, setPicture] = useState<{ url: string; width: number } | null>(null);
  const [large, setLarge] = useState(false);
  const [theme, setTheme] = useState(() => document.documentElement.dataset.theme);
  useEffect(() => {
    const watch = new MutationObserver(() => setTheme(document.documentElement.dataset.theme));
    watch.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    return () => watch.disconnect();
  }, []);
  useEffect(() => {
    let gone = false;
    draw(id, source).then(
      (done) => !gone && setPicture(done),
      (error: unknown) => {
        const said = error instanceof Error ? error.message : String(error);
        if (!gone) onWrong(said.split("\n")[0].slice(0, 160));
      },
    );
    return () => {
      gone = true;
    };
  }, [id, source, theme, onWrong]);
  if (!picture) {
    return (
      <div role="status" className="flex h-40 items-center justify-center text-[12px] text-[var(--fg-muted)]">
        Drawing the diagram…
      </div>
    );
  }
  return (
    <div ref={showsMore} tabIndex={0} aria-label="Diagram" role="group" className="max-h-[620px] overflow-auto px-3.5 pt-2 pb-3.5">
      <button type="button" data-open-large="true" onClick={() => setLarge(true)} title="Open large" className="mx-auto block w-fit max-w-full cursor-zoom-in">
        <img src={picture.url} alt={`Diagram: ${source.slice(0, 400)}`} style={{ width: picture.width, minWidth: Math.round(picture.width * READABLE) }} className="max-h-[560px] max-w-full object-contain" />
      </button>
      {large && (
        <Suspense fallback={null}>
          <LargePicture name="Diagram" src={picture.url} sharp plain onClose={() => setLarge(false)} />
        </Suspense>
      )}
    </div>
  );
}
