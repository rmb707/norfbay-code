import { createContext, lazy, memo, Suspense, useContext, useEffect, useMemo, useRef, useState, type MouseEvent, type ReactNode } from "react";
import { AppWindow, Bot, Check, ChevronDown, ChevronRight, ChevronUp, Code2, ExternalLink, Eye, FileCode2, FileImage, FileText, Film, Hash, Maximize2, MessageSquarePlus, Play, Volume2, WrapText } from "lucide-react";
import { openAddress } from "../actions/actions";
import { isDevServer } from "../browser/address";
import { parseLocalTarget, type ParsedLocalRef } from "../files/localTarget";
import { highlight, tokenLines, type Token } from "../highlight";
import { inlineText, parseInline, parseMarkdown, type Block, type Definitions, type Inline } from "../markdown";
import demoPage from "../visuals/demoPage.js?raw";
import { useDemoNotes } from "../visuals/useDemoNotes";
import { keyed } from "../key";
import { Coming, FRAME, HEAD, NAME, TOOL, Visual } from "../visuals/Visual";
import browserPage from "../../../../crates/nb-providers/src/browser_page.js?raw";
import { usePhone } from "../hooks/usePhone";
import { PhoneActions } from "./PhoneActions";
import { CopyButton } from "./CopyButton";
import { InlineModel, MODEL_EXT_RE } from "./InlineModel";
import { InlineVideo } from "./InlineVideo";
import { MediaBar } from "./MediaBar";
import { useMediaDragOut } from "../files/dragOut";

const InlineBrowser = lazy(() => import("./InlineBrowser"));
const LargePicture = lazy(() => import("../files/LargeViews").then((m) => ({ default: m.LargePicture })));
const LargePage = lazy(() => import("../files/LargeViews").then((m) => ({ default: m.LargePage })));

const LARGE_CONTENT_LIMIT = 40_000;
const LARGE_CONTENT_PREVIEW_CHARS = 24_000;

const IMAGE_EXT_RE = /\.(png|jpe?g|webp|gif|svg|bmp|ico|avif)$/i;
const VIDEO_EXT_RE = /\.(mp4|webm|mov|m4v)$/i;
const AUDIO_EXT_RE = /\.(mp3|wav|ogg|opus|m4a)$/i;
/** Papers to read, not code. */
const PAPER_EXT_RE = /\.(pdf|docx?|docm|dotx|odt|rtf|pages|txt)$/i;
const HTML_EXT_RE = /\.html?$/i;

/**
 * Folder that relative file links in the conversation start from. Null around text somebody else wrote: that shows no
 * files of this computer, opens no threads and runs no previews.
 */
export const WorkspaceRoot = createContext<string | null>("");
/** The message that comments on the demos in an answer go into. Null where the text is no answer. */
export const AnswerDraft = createContext<string | null>(null);

const TOOL_BUTTON =
  "inline-flex h-6 items-center justify-center gap-1 rounded-md px-1.5 text-[11px] text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11 touch:min-w-11";
const TOOL_BUTTON_ON = `${TOOL_BUTTON} bg-[var(--accent-soft)] !text-[var(--accent)]`;

/** Whether inline code names a file: a path with an extension, or one under a usual home for files. */
function looksLikeFile(code: string): boolean {
  if (code.length > 300 || /\s|[*?<>|"'`{}$=,;]/.test(code) || code.includes("://")) return false;
  if (/^(?:~|\/(?:Users|home|Volumes|tmp|private|var|etc|opt))\/./.test(code)) return true;
  const path = code.replace(/:\d+(?:[-:]\d+)*$/, "");
  return /^[\w@.~/][\w@.+/()[\]-]*\.[a-z]\w{0,9}$/i.test(path) && (path !== code || path.includes("/"));
}

function rawUrl(path: string): string {
  return keyed(`/api/fs/raw?path=${encodeURIComponent(path)}`);
}

export function openLocalPreview(ref: ParsedLocalRef) {
  window.dispatchEvent(new CustomEvent("nb-open-file", { detail: ref }));
}

function sizeLabel(chars: number): string {
  return chars >= 1_000_000 ? `${(chars / 1_000_000).toFixed(1)} MB` : `${Math.max(1, Math.round(chars / 1000))} KB`;
}

export const MarkdownView = memo(function MarkdownView({
  content,
  live = false,
  whole = false,
}: {
  content: string;
  /** More text is still arriving. */
  live?: boolean;
  /** Show a very long text completely, whatever the reader chose. */
  whole?: boolean;
}) {
  const [showAll, setShowAll] = useState(false);
  const isLarge = content.length > LARGE_CONTENT_LIMIT && !live;
  const isCut = isLarge && !showAll && !whole;
  const { blocks, links, notes } = useMemo(() => {
    const doc = parseMarkdown(content, live);
    if (!isCut) return doc;
    let shown = 0;
    const end = doc.blocks.findIndex(({ source }) => (shown += source.length) > LARGE_CONTENT_PREVIEW_CHARS);
    return { ...doc, blocks: doc.blocks.slice(0, Math.max(1, end)) };
  }, [content, live, isCut]);
  // Same definitions, same object: blocks that did not change are not drawn again.
  const defsKey = JSON.stringify([...links, ...notes]);
  const defs = useMemo<Definitions>(() => ({ links, notes }), [defsKey]);
  const root = useRef<HTMLDivElement>(null);
  const draft = useContext(AnswerDraft);

  return (
    <div ref={root} className="space-y-2.5 break-words text-[14px] leading-[1.65] text-[var(--fg)]">
      <AnswerDraft.Provider value={live ? null : draft}>
        {blocks.map(({ block, source }, i) => (
          // Blocks only ever change at the end, so their position is their identity.
          <TopBlock
            key={i}
            block={block}
            source={source}
            defs={defs}
            live={live && i === blocks.length - 1}
            lazy={isLarge}
          />
        ))}
      </AnswerDraft.Provider>
      {notes.size > 0 && !isCut && (
        <ol aria-label="Footnotes" className="list-decimal space-y-1 border-t border-[var(--border)] ps-5 pt-2 text-[12.5px] text-[var(--fg-muted)]">
          {[...notes].map(([id, text]) => (
            <li key={id} data-note={id} dir="auto">
              <Text text={text} defs={defs} />
            </li>
          ))}
        </ol>
      )}
      {isLarge && !whole && (
        <div
          data-markdown-large-guard={isCut ? "true" : undefined}
          data-markdown-large-expanded={isCut ? undefined : "true"}
          className="flex select-none flex-wrap items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)]/75 px-3 py-1.5 text-[12px] text-[var(--fg-muted)]"
        >
          <span className="mr-auto tabular-nums">
            {isCut ? `This is the start of a long message (${sizeLabel(content.length)}).` : `Whole message shown (${sizeLabel(content.length)}).`}
          </span>
          <CopyButton text={content} label="Copy all" className={TOOL_BUTTON} data-markdown-copy-all="true" />
          <button
            type="button"
            data-markdown-show-full={isCut ? "true" : undefined}
            data-markdown-collapse-large={isCut ? undefined : "true"}
            onClick={() => setShowAll(isCut)}
            className={`${TOOL_BUTTON} font-medium !text-[var(--accent)]`}
          >
            {isCut ? <ChevronDown className="h-3 w-3" /> : <ChevronUp className="h-3 w-3" />}
            {isCut ? "Show all of it" : "Show less"}
          </button>
        </div>
      )}
    </div>
  );
});

interface BlockProps {
  block: Block;
  defs: Definitions;
  live?: boolean;
}

const TopBlock = memo(
  function TopBlock({ lazy, block, defs, live }: BlockProps & { source: string; lazy: boolean }) {
    if (!lazy) return <BlockView block={block} defs={defs} live={live} />;
    return (
      <div style={{ contentVisibility: "auto", containIntrinsicSize: "auto 60px" }}>
        <BlockView block={block} defs={defs} live={live} />
      </div>
    );
  },
  (a, b) => a.source === b.source && a.defs === b.defs && a.live === b.live && a.lazy === b.lazy,
);

function Blocks({ blocks, defs, live }: { blocks: Block[]; defs: Definitions; live?: boolean }) {
  return blocks.map((block, i) => <BlockView key={i} block={block} defs={defs} live={live && i === blocks.length - 1} />);
}

// More room above than below, so a heading belongs to what follows it.
const HEADINGS = {
  1: ["h3", "not-first:pt-3.5 text-[17px] font-semibold tracking-tight"],
  2: ["h4", "not-first:pt-3 text-[15px] font-semibold tracking-tight"],
  3: ["h5", "not-first:pt-2.5 text-[14px] font-semibold"],
  4: ["h6", "not-first:pt-2 text-[13px] font-semibold text-[var(--fg-muted)]"],
} as const;
const LONGEST_BOLD_HEADING = 70;

const ALERT_COLORS: Record<string, string> = {
  note: "var(--accent)",
  tip: "var(--success)",
  important: "var(--status-input)",
  warning: "var(--warning)",
  caution: "var(--danger)",
};

function BlockView({ block, defs, live }: BlockProps): ReactNode {
  const fromOutside = useContext(WorkspaceRoot) === null;
  switch (block.kind) {
    case "paragraph":
      return <Paragraph text={block.text} defs={defs} live={live} />;
    case "math":
      return <div className="overflow-x-auto whitespace-pre">{block.text}</div>;
    case "heading": {
      const [Tag, style] = HEADINGS[Math.min(block.level, 4) as keyof typeof HEADINGS];
      return (
        <Tag dir="auto" className={style}>
          <Text text={block.text} defs={defs} live={live} />
        </Tag>
      );
    }
    case "code": {
      const lang = block.lang.split(/[\s,{]/)[0].toLowerCase();
      if (lang === "chart" || lang === "mermaid") return <Visual lang={lang} source={block.text} live={live} />;
      if (!fromOutside && /^(?:html-preview|html-visual|visual|svg)$/.test(lang)) {
        return live ? <Coming what={lang === "svg" ? "Drawing…" : "Building a preview…"} icon={AppWindow} /> : <HtmlVisualCard lang={lang} source={block.text} />;
      }
      return <CodeBlock lang={lang} code={block.text} live={live} />;
    }
    case "rule":
      return <hr className="my-3 border-t border-[var(--border-strong)]/70" />;
    case "quote":
      return (
        <blockquote
          dir="auto"
          style={block.alert ? { borderColor: ALERT_COLORS[block.alert] } : undefined}
          className={`space-y-2 border-s-2 border-[var(--accent)]/60 ps-3 ${block.alert ? "" : "text-[var(--fg-muted)]"}`}
        >
          {block.alert && (
            <div className="text-[12.5px] font-semibold capitalize" style={{ color: ALERT_COLORS[block.alert] }}>
              {block.alert}
            </div>
          )}
          <Blocks blocks={block.blocks} defs={defs} live={live} />
        </blockquote>
      );
    case "details":
      return (
        <details className="group/details rounded-xl border border-[var(--border)] px-3 py-1.5">
          <summary className="flex cursor-pointer items-center gap-1.5 font-medium touch:min-h-11">
            <ChevronRight className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)] transition-transform group-open/details:rotate-90" />
            <Text text={block.summary} defs={defs} />
          </summary>
          <div className="space-y-2.5 pt-2 pb-1">
            <Blocks blocks={block.blocks} defs={defs} live={live} />
          </div>
        </details>
      );
    case "table":
      return <TableCard block={block} defs={defs} />;
    case "list": {
      const List = block.start === null ? "ul" : "ol";
      return (
        <List
          dir="auto"
          start={block.start ?? undefined}
          className={`list-outside ps-5 marker:text-[var(--fg-subtle)] ${block.start === null ? "list-disc" : "list-decimal marker:tabular-nums"} ${block.loose ? "space-y-2.5" : "space-y-1.5"}`}
        >
          {block.items.map((item, i) => {
            const last = live && i === block.items.length - 1;
            const [first, ...others] = item.blocks;
            const lead = first?.kind === "paragraph" ? first : null;
            return (
              <li key={i} className={`space-y-1.5 ps-0.5 ${item.task === null ? "" : "relative list-none"}`}>
                {item.task !== null && (
                  <span
                    role="img"
                    aria-label={item.task ? "Done:" : "To do:"}
                    className={`absolute -start-5 top-[0.3em] flex h-3.5 w-3.5 items-center justify-center rounded border ${
                      item.task ? "border-[var(--accent)] bg-[var(--accent)] text-[var(--accent-fg)]" : "border-[var(--fg-subtle)]"
                    }`}
                  >
                    {item.task && <Check className="h-3 w-3" strokeWidth={3} />}
                  </span>
                )}
                {lead && (
                  <div className="whitespace-pre-wrap">
                    <Text text={lead.text} defs={defs} live={last && others.length === 0} />
                  </div>
                )}
                <Blocks blocks={lead ? others : item.blocks} defs={defs} live={last} />
              </li>
            );
          })}
        </List>
      );
    }
  }
}

/** A picture, video or page that stands alone on its line is shown in full. */
function Paragraph({ text, defs, live }: { text: string; defs: Definitions; live?: boolean }) {
  const root = useContext(WorkspaceRoot);
  const nodes = useMemo(() => parseInline(text, defs, live), [text, defs, live]);
  const draft = useContext(AnswerDraft);
  const only = nodes.length === 1 ? nodes[0] : null;
  if (only?.kind === "image") return <MediaFigure alt={only.alt} src={only.src} />;
  if (only?.kind === "link") {
    const session = /^nb-browser:\/\/(brw_[a-zA-Z0-9_-]{1,96})$/.exec(only.href)?.[1];
    if (session && draft && !draft.startsWith("proj:") && root !== null) {
      return (
        <Suspense fallback={<Coming what="Opening page…" />}>
          <InlineBrowser key={draft + session} threadId={draft} sessionId={session} />
        </Suspense>
      );
    }
    const path = parseLocalTarget(only.href, root)?.path ?? "";
    if ([IMAGE_EXT_RE, VIDEO_EXT_RE, HTML_EXT_RE, MODEL_EXT_RE].some((kind) => kind.test(path))) {
      return <MediaFigure alt={inlineText(only.children)} src={only.href} />;
    }
  }
  // Models often write a heading as one short line in bold.
  const isHeading = only?.kind === "strong" && text.length <= LONGEST_BOLD_HEADING && !/[.!?]\**$/.test(text);
  return (
    <div dir="auto" className={`whitespace-pre-wrap ${isHeading ? "not-first:pt-2.5" : ""}`}>
      <Nodes nodes={nodes} defs={defs} />
    </div>
  );
}

const Text = memo(function Text({ text, defs, live }: { text: string; defs: Definitions; live?: boolean }) {
  const nodes = useMemo(() => parseInline(text, defs, live), [text, defs, live]);
  return <Nodes nodes={nodes} defs={defs} />;
});

const INLINE_STYLES = {
  strong: "font-semibold",
  em: "italic",
  del: "text-[var(--fg-subtle)] line-through",
  kbd: "rounded border border-[var(--border-strong)] bg-[var(--surface-elevated)] px-1 py-px text-[0.85em]",
  sub: "",
  sup: "",
  mark: "rounded-sm bg-[var(--warning)]/25 text-inherit",
  u: "underline underline-offset-2",
} as const;

const CODE_STYLE =
  "rounded-md border border-[var(--border)] bg-[var(--surface-elevated)] px-1.5 py-0.5 font-mono text-[0.88em] [box-decoration-break:clone] [-webkit-box-decoration-break:clone]";
const LINK_STYLE =
  "text-start text-[var(--accent)] underline decoration-[var(--accent)]/45 underline-offset-2 hover:decoration-[var(--accent)]";

/** A snippet is copied whole more often than one word of it. */
const selectWhole = (e: MouseEvent<HTMLElement>) => window.getSelection()?.selectAllChildren(e.currentTarget);

function Nodes({ nodes, defs }: { nodes: Inline[]; defs: Definitions }): ReactNode {
  const root = useContext(WorkspaceRoot);
  return nodes.map((node, i) => {
    switch (node.kind) {
      case "text":
        return node.text;
      case "break":
        return <br key={i} />;
      case "code": {
        const file = looksLikeFile(node.text) ? parseLocalTarget(node.text, root) : null;
        if (!file) return <code key={i} onDoubleClick={selectWhole} className={CODE_STYLE}>{node.text}</code>;
        return (
          <button
            key={i}
            type="button"
            data-file-link={file.path}
            title={`Open ${file.path}`}
            onClick={() => openLocalPreview(file)}
            className="nb-inline-target inline max-w-full cursor-pointer text-start [overflow-wrap:anywhere] touch:py-2.5"
          >
            <code className={`${CODE_STYLE} text-[var(--accent)] transition hover:border-[var(--accent)]/45 hover:bg-[var(--accent-soft)]`}>
              {node.text}
            </code>
          </button>
        );
      }
      case "image":
        return <MediaFigure key={i} alt={node.alt} src={node.src} />;
      case "note": {
        const number = [...defs.notes.keys()].indexOf(node.id) + 1;
        return (
          <sup key={i}>
            <button
              type="button"
              aria-label={`Footnote ${number || node.id}`}
              title={inlineText(parseInline(defs.notes.get(node.id) ?? "", defs))}
              onClick={(e) =>
                e.currentTarget
                  .closest("[data-timeline-item-id], [data-work-rail-live]")
                  ?.querySelector(`[data-note="${CSS.escape(node.id)}"]`)
                  ?.scrollIntoView({ block: "center" })
              }
              className="nb-inline-target relative px-0.5 text-[var(--accent)] tabular-nums touch:after:absolute touch:after:-inset-3.5 hover:underline"
            >
              {number || node.id}
            </button>
          </sup>
        );
      }
      case "link":
        return <MarkdownLink key={i} href={node.href.trim()} nodes={node.children} defs={defs} root={root} />;
      default: {
        const Tag = node.kind;
        return (
          <Tag key={i} className={INLINE_STYLES[node.kind]}>
            <Nodes nodes={node.children} defs={defs} />
          </Tag>
        );
      }
    }
  });
}

/** The site of a web address. Empty for anything else. */
function hostOf(address: string): string {
  try {
    return new URL(address).host.replace(/^www\./, "");
  } catch {
    return "";
  }
}

function MarkdownLink({ href, nodes, defs, root }: { href: string; nodes: Inline[]; defs: Definitions; root: string | null }) {
  const label = <Nodes nodes={nodes} defs={defs} />;
  const thread = /^(?:nb-thread|conversation|t3-thread):\/\/(.+)$/i.exec(href)?.[1].trim();
  if (thread && root !== null) {
    return (
      <button
        type="button"
        data-agent-link={thread}
        title="Open this thread"
        onClick={() => window.dispatchEvent(new CustomEvent("nb-select-thread", { detail: { threadId: thread } }))}
        className="rounded-full border border-[var(--accent)]/35 bg-[var(--accent-soft)] px-2.5 py-0.5 text-start text-[0.86em] font-medium text-[var(--accent)] transition hover:brightness-110"
      >
        <Bot className="me-1 inline h-3 w-3 align-[-2px]" />
        {label}
      </button>
    );
  }
  if (/^(?:https?:\/\/|mailto:)/i.test(href)) {
    const said = inlineText(nodes).trim();
    const host = hostOf(href);
    // A label that names another site than the one it opens says so.
    const claimed = /^(?:https?:\/\/)?((?:[\w-]+\.)+[a-z]{2,})(?:[/:?#]|$)/i.exec(said)?.[1].toLowerCase().replace(/^www\./, "");
    return (
      <a
        href={href}
        title={href}
        target="_blank"
        rel="noopener noreferrer"
        onClick={(e) => {
          // A server of the project opens beside the thread, from another device too.
          if (!isDevServer(href) || e.metaKey || e.ctrlKey || e.shiftKey) return;
          e.preventDefault();
          openAddress(href);
        }}
        className={LINK_STYLE}
      >
        {label}
        {claimed && host && claimed !== host.replace(/:\d+$/, "") && ` (${host})`}
        {said !== href && <ExternalLink aria-hidden="true" className="ms-0.5 inline h-2.5 w-2.5 align-baseline opacity-70" />}
      </a>
    );
  }
  const file = parseLocalTarget(href, root);
  if (!file) {
    return (
      <span title={href || undefined} className={href ? "font-medium" : LINK_STYLE}>
        {label}
      </span>
    );
  }
  const Icon = VIDEO_EXT_RE.test(file.path) ? Film : AUDIO_EXT_RE.test(file.path) ? Volume2 : PAPER_EXT_RE.test(file.path) ? FileText : FileCode2;
  return (
    <button
      type="button"
      data-file-link={file.path}
      title={`Open ${file.path}${file.lineStart ? `:${file.lineStart}` : ""}`}
      onClick={() => openLocalPreview(file)}
      className={`nb-inline-target inline max-w-full cursor-pointer [overflow-wrap:anywhere] touch:py-2.5 ${LINK_STYLE}`}
    >
      {IMAGE_EXT_RE.test(file.path) ? (
        <img src={rawUrl(file.path)} alt="" className="me-1 inline h-4 w-4 rounded object-cover ring-1 ring-[var(--border)]" />
      ) : (
        <Icon className="me-1 inline h-3 w-3 align-[-1px] opacity-80" />
      )}
      {label}
    </button>
  );
}

/** Cell text as it reads, for a spreadsheet. */
function csvCell(cell: string, defs: Definitions): string {
  const plain = inlineText(parseInline(cell, defs));
  return /[",\n]/.test(plain) ? `"${plain.replaceAll('"', '""')}"` : plain;
}

function TableCard({ block: { header, rows, align }, defs }: { block: Extract<Block, { kind: "table" }>; defs: Definitions }) {
  const phone = usePhone();
  const actions = (
    <PhoneActions title="Table actions">
      <CopyButton
        data-table-copy-csv="true"
        label="CSV"
        title="Copy for a spreadsheet"
        text={() => [header, ...rows].map((row) => row.map((cell) => csvCell(cell, defs)).join(",")).join("\n")}
        className={TOOL_BUTTON}
      />
      <CopyButton
        data-table-copy-md="true"
        label="Markdown"
        title="Copy as Markdown"
        text={() =>
          [header, header.map((_, k) => (align[k] ? { left: ":---", center: ":---:", right: "---:" }[align[k]] : "---")), ...rows]
            .map((row) => `| ${row.map((cell) => cell.replaceAll("|", "\\|")).join(" | ")} |`)
            .join("\n")
        }
        className={TOOL_BUTTON}
      />
    </PhoneActions>
  );
  const cellStyle = (k: number) => ({ textAlign: align[k] });
  return (
    <div data-table-card className="w-fit max-w-full overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]/45">
      {phone && <div className="absolute top-0 right-0 z-10">{actions}</div>}
      <div tabIndex={0} role="region" aria-label="Table" aria-description={phone ? `${rows.length} rows` : undefined} className="overflow-x-auto">
        <table className="min-w-full border-collapse text-start text-[13px]">
          <thead className="bg-[var(--surface-active)]/75">
            <tr>
              {header.map((cell, k) => (
                <th key={k} scope="col" dir="auto" style={cellStyle(k)} className="border-b border-[var(--border)] px-3.5 py-2 text-start font-semibold">
                  <Text text={cell} defs={defs} />
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="tabular-nums">
            {rows.map((row, j) => (
              <tr key={j} className="border-b border-[var(--border)] last:border-0 hover:bg-[var(--surface-hover)]">
                {row.map((cell, k) => (
                  // Wide enough to read on a phone, where the table scrolls sideways instead of crushing its columns.
                  <td key={k} dir="auto" style={cellStyle(k)} className="max-w-[34rem] px-3.5 py-2 align-top">
                    <div style={{ minWidth: Math.min(cell.length, 22) + "ch" }}>
                      <Text text={cell} defs={defs} />
                    </div>
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {!phone && (
        <div className="flex select-none items-center gap-1 border-t border-[var(--border)] px-2 py-1 text-[11px] text-[var(--fg-subtle)]">
          <span className="mr-auto px-1.5 tabular-nums">{rows.length === 1 ? "1 row" : `${rows.length} rows`}</span>
          {actions}
        </div>
      )}
    </div>
  );
}

const MEDIA_BUTTON =
  "inline-flex max-w-full items-center gap-1.5 rounded-xl border border-[var(--border)] bg-[var(--surface)] px-3 py-2 text-start text-xs text-[var(--fg-muted)] transition hover:border-[var(--accent)]/40 hover:text-[var(--fg)] touch:min-h-11";

export function MediaFigure({ alt, src }: { alt: string; src: string }) {
  const root = useContext(WorkspaceRoot);
  const [failed, setFailed] = useState(false);
  const [large, setLarge] = useState(false);
  const videoRef = useRef<HTMLVideoElement>(null);
  const imgRef = useRef<HTMLImageElement>(null);
  const file = parseLocalTarget(src, root);
  const url = file ? rawUrl(file.path) : /^data:(?:image|video|audio)\//i.test(src) ? src : "";
  const name = alt || (file?.path ?? src).split("/").pop() || "Picture";
  const target = file?.path ?? src.replace(/[?#].*$/, "");
  const caption = alt && <div className="border-t border-[var(--border)] px-3 py-1.5 text-[11px] text-[var(--fg-muted)]">{alt}</div>;
  const isRemote = /^https?:/i.test(src);
  const isModel = Boolean(file && MODEL_EXT_RE.test(target));
  const isHtml = Boolean(file && HTML_EXT_RE.test(target));
  const isVideo = VIDEO_EXT_RE.test(target);
  const isAudio = AUDIO_EXT_RE.test(target);
  const imageDrag = useMediaDragOut({
    path: file?.path ?? "",
    enabled: Boolean(file) && !failed && !isRemote && !isModel && !isHtml && !isVideo && !isAudio,
    getPreviewEl: () => imgRef.current,
  });

  // Loading a picture tells its server whatever is in the address. A page the agent read could have put your data there.
  if (isRemote) {
    return (
      <a href={src} target="_blank" rel="noopener noreferrer" data-remote-media="true" title={src} className={MEDIA_BUTTON}>
        <ExternalLink className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />
        <span className="truncate">{name}</span>
        <span className="shrink-0 text-[var(--fg-subtle)]">Open on {hostOf(src)}</span>
      </a>
    );
  }
  if (failed || !url) {
    return (
      <button type="button" disabled={!file} onClick={() => file && openLocalPreview(file)} className={MEDIA_BUTTON}>
        <FileImage className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
        <span className="truncate">{name}</span>
        <span className="shrink-0 text-[var(--fg-subtle)]">{file ? "couldn't be shown" : "couldn't be loaded"}</span>
      </button>
    );
  }
  if (file && isModel) {
    return <InlineModel key={url} name={name} path={target} src={url} onOpen={() => openLocalPreview(file)} />;
  }
  if (file && isHtml) {
    return (
      <div
        data-inline-visual-html="true"
        data-file-link={file.path}
        className="my-2 overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
      >
        <MediaBar path={file.path} label={name} kind="html" position="top" onOpen={() => openLocalPreview(file)} />
        <iframe src={url} title={name} sandbox="allow-scripts" className="h-[340px] w-full bg-white" />
      </div>
    );
  }
  if (isVideo) {
    return (
      <div
        data-inline-video="true"
        data-file-link={file?.path}
        className="my-2 w-fit max-w-full overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
      >
        {file && (
          <MediaBar
            path={file.path}
            label={name}
            kind="video"
            position="top"
            getPreviewEl={() => videoRef.current}
            onOpen={() => openLocalPreview(file)}
          />
        )}
        <InlineVideo src={url} name={name} videoRef={videoRef} onError={() => setFailed(true)} />
        {!file && caption}
      </div>
    );
  }
  if (isAudio) {
    return (
      <div
        data-inline-audio="true"
        data-file-link={file?.path}
        className="my-2 max-w-xl overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] shadow-sm"
      >
        {file && <MediaBar path={file.path} label={name} kind="audio" position="top" onOpen={() => openLocalPreview(file)} />}
        <audio src={url} aria-label={name} controls onError={() => setFailed(true)} className="w-full p-2" />
        {!file && caption}
      </div>
    );
  }
  if (file) {
    return (
      <div
        data-inline-image="true"
        data-file-link={file.path}
        className={`my-1 w-fit max-w-full overflow-hidden rounded-2xl border bg-[var(--surface)] text-start shadow-sm transition ${
          imageDrag.dragging ? "border-[var(--accent)] ring-2 ring-[var(--accent)]/25" : "border-[var(--border)] hover:border-[var(--accent)]/40"
        }`}
      >
        <button
          type="button"
          data-drag-file={file.path}
          data-dragging={imageDrag.dragging ? "true" : undefined}
          {...imageDrag.dragProps}
          title="Open large, or drag into another app"
          onClick={() => {
            if (!imageDrag.wasDragged()) openLocalPreview(file);
          }}
          className="flex w-full cursor-grab justify-center bg-[var(--surface-elevated)]/40 text-start active:cursor-grabbing"
        >
          <img
            ref={imgRef}
            src={url}
            alt={alt}
            loading="lazy"
            draggable={false}
            onError={() => setFailed(true)}
            className="mx-auto block max-h-[420px] max-w-full object-contain"
          />
        </button>
        <MediaBar path={file.path} label={name} kind="image" position="bottom" getPreviewEl={() => imgRef.current} />
      </div>
    );
  }
  return (
    <>
      <button
        type="button"
        data-inline-image="true"
        title="Open large"
        onClick={() => setLarge(true)}
        className="my-1 block w-fit max-w-full overflow-hidden rounded-2xl border border-[var(--border)] bg-[var(--surface)] text-start shadow-sm transition hover:border-[var(--accent)]/40"
      >
        <img src={url} alt={alt} loading="lazy" onError={() => setFailed(true)} className="max-h-[420px] max-w-full object-contain" />
        {caption}
      </button>
      {large && (
        <Suspense fallback={null}>
          <LargePicture name={name} src={url} sharp={/^data:image\/svg/i.test(url)} onClose={() => setLarge(false)} />
        </Suspense>
      )}
    </>
  );
}

/** Keeps a preview from sending anything out: only what is written in it runs. */
const OFFLINE = `<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:">`;

/**
 * Takes out what gets past OFFLINE. A link can look up or connect to a server without any policy being asked, a
 * frame can hold such a link, and a meta tag can send the page elsewhere. The preview runs scripts, so it reads what
 * is in a noscript differently than it is read here, and never shows it: that goes too.
 */
function withoutLinks(source: string): string {
  const page = new DOMParser().parseFromString(`<!doctype html>${source}`, "text/html");
  const clean = (part: Document | DocumentFragment) => {
    for (const element of part.querySelectorAll("link, iframe, meta, noscript")) element.remove();
    // One inside a drawing isn't a real template: what it holds was just searched with the rest.
    for (const template of part.querySelectorAll("template")) if (template instanceof HTMLTemplateElement) clean(template.content);
  };
  clean(page);
  return page.documentElement.outerHTML;
}

const SHORTEST = 80;
const TALLEST = 640;

/** The colors of the app, for a preview that asks for them. */
function dressed(): string {
  const app = getComputedStyle(document.documentElement);
  const names = ["bg", "surface", "surface-elevated", "fg", "fg-muted", "fg-subtle", "border", "border-strong", "accent", "accent-soft", "accent-fg", "success", "warning", "danger", ...Array.from({ length: 8 }, (_, i) => `chart-${i + 1}`)];
  const colors = names.map((name) => `--${name}:${app.getPropertyValue(`--${name}`).trim()}`).join(";");
  return `<style>:root{color-scheme:${app.colorScheme};${colors}}body{margin:0;padding:14px;color:var(--fg);font:13px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif}</style>`;
}

/** Tells the app how tall the page is. One that fills its frame says nothing, or it would grow for ever. */
const MEASURE = `<script>addEventListener("DOMContentLoaded",()=>{const tell=()=>{const box=document.body.getBoundingClientRect(),look=getComputedStyle(document.body),tall=Math.ceil(box.height+parseFloat(look.marginTop)+parseFloat(look.marginBottom));if(Math.abs(box.height-innerHeight)>1)parent.postMessage({nbTall:tall},"*")};new ResizeObserver(tell).observe(document.body)})</script>`;
/** Lets someone point at what is in the page. */
const POINTS = `<script>${browserPage}${demoPage}</script>`;

function useTheme(): string | undefined {
  const [theme, setTheme] = useState(() => document.documentElement.dataset.theme);
  useEffect(() => {
    const watch = new MutationObserver(() => setTheme(document.documentElement.dataset.theme));
    watch.observe(document.documentElement, { attributeFilter: ["data-theme"] });
    return () => watch.disconnect();
  }, []);
  return theme;
}

function HtmlVisualCard({ lang, source }: { lang: string; source: string }) {
  const [showCode, setShowCode] = useState(false);
  const [large, setLarge] = useState(false);
  const [online, setOnline] = useState(false);
  const [height, setHeight] = useState(lang === "svg" ? 220 : 300);
  const frame = useRef<HTMLIFrameElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const draft = useContext(AnswerDraft);
  const theme = useTheme();
  const wantsNetwork = /(?:src|href)\s*=\s*["']?\s*(?:https?:)?\/\/|@import|\bfetch\(|\bimport\b[^;\n]*https?:/i.test(source);
  // One that names the app's colors is part of the page. Any other was made for white paper.
  const themed = /var\(\s*--|\bcurrentcolor\b/i.test(source);
  const doc = useMemo(() => {
    // A drawing without a size of its own would be blown up to the width of the reply.
    const own = /<svg[^>]*\swidth\s*=/i.test(source) ? 0 : Number(source.match(/viewBox\s*=\s*["'][-\d.]+[\s,]+[-\d.]+[\s,]+([\d.]+)/)?.[1]) || 600;
    const drawing = `<style>body{margin:0;padding:12px}svg{display:block;margin:0 auto;${own ? `width:${Math.max(240, Math.round(own * 1.5))}px;` : ""}max-width:100%;max-height:600px;height:auto}svg[width]{width:revert-layer}</style>`;
    const allowed = online && lang !== "svg";
    return `<!doctype html>${allowed ? "" : OFFLINE}${themed ? dressed() : ""}${lang === "svg" ? drawing : ""}${MEASURE}${POINTS}${allowed ? source : withoutLinks(source)}`;
  }, [source, lang, online, themed, themed && theme]);
  const title = source.match(/<title[^>]*>([^<]{1,120})<\/title>/i)?.[1].trim() || (lang === "svg" ? "Drawing" : "Preview");
  useEffect(() => {
    const hear = (e: MessageEvent) => {
      const told = e.source === frame.current?.contentWindow ? (e.data as { nbTall?: unknown } | null)?.nbTall : undefined;
      if (typeof told === "number" && Number.isFinite(told)) setHeight(Math.max(SHORTEST, Math.min(TALLEST, told)));
    };
    window.addEventListener("message", hear);
    return () => window.removeEventListener("message", hear);
  }, []);
  const { pointing, over, tall } = useDemoNotes({ stage, frame, draft, name: title, source, height });
  return (
    <div data-inline-visual-card="true" className={FRAME}>
      <div className={`${HEAD} pb-1.5 ${themed && !showCode ? "" : "border-b border-[var(--border)]"}`}>
        <span dir="auto" className={NAME}>{title}</span>
        <div className="ml-auto flex flex-wrap items-center justify-end gap-1">
          {pointing.on && !pointing.about && (
            <span role="status" className="text-[var(--fg-muted)]">
              <span className="touch:hidden">Click something or draw a box around it</span>
              <span className="not-touch:hidden">Tap something or draw a box</span>
            </span>
          )}
          {wantsNetwork && lang !== "svg" && !online && !showCode && !pointing.on && (
            <button type="button" title="This preview uses files from the internet, which are blocked until you allow them" onClick={() => setOnline(true)} className={TOOL}>
              Allow internet access
            </button>
          )}
          {draft !== null && !showCode && (
            <button
              type="button"
              data-comment-on-demo="true"
              title={pointing.on ? undefined : "Write a note about something here for your agent"}
              onClick={pointing.on ? pointing.stop : pointing.start}
              className={`${TOOL} ${pointing.on ? "font-medium !text-[var(--accent)]" : ""} ${pointing.on && pointing.about ? "invisible" : ""}`}
            >
              {!pointing.on && <MessageSquarePlus className="h-3 w-3 max-sm:hidden" />}
              {pointing.on ? "Done" : "Comment"}
            </button>
          )}
          {!pointing.on && (
            <>
              <button type="button" onClick={() => setShowCode((v) => !v)} className={TOOL}>
                {showCode ? <Eye className="h-3 w-3 max-sm:hidden" /> : <Code2 className="h-3 w-3 max-sm:hidden" />}
                {showCode ? "Preview" : "Code"}
              </button>
              <button type="button" data-open-large="true" onClick={() => setLarge(true)} className={TOOL}>
                <Maximize2 className="h-3 w-3 max-sm:hidden" />
                Large
              </button>
              <CopyButton text={source} className={TOOL} />
            </>
          )}
        </div>
      </div>
      <div ref={stage} style={{ minHeight: showCode ? undefined : tall }} className="relative [--nb-page-corners:0_0_15px_15px]">
        {showCode ? (
          <pre tabIndex={0} className="max-h-[420px] overflow-auto bg-[var(--code-bg)] p-3 font-mono text-[12px] leading-relaxed">
            <HighlightedCode code={source} lang="html" />
          </pre>
        ) : (
          <>
            <iframe
              key={doc}
              ref={frame}
              src="/api/visual"
              onLoad={(e) => e.currentTarget.contentWindow?.postMessage(doc, "*")}
              title={title}
              sandbox="allow-scripts"
              style={{ height }}
              className={`block w-full ${themed ? "" : "bg-white"}`}
            />
            {over}
          </>
        )}
      </div>
      {large && (
        <Suspense fallback={null}>
          <LargePage name={title} page={doc} source={source} paper={!themed} draft={draft} onClose={() => setLarge(false)} />
        </Suspense>
      )}
    </div>
  );
}

export function Tokens({ tokens }: { tokens: Token[] }) {
  return tokens.map((token, i) => (token.color ? <span key={i} style={{ color: token.color }}>{token.text}</span> : token.text));
}

export function HighlightedCode({ code, lang }: { code: string; lang: string }) {
  return <Tokens tokens={useMemo(() => highlight(code, lang), [code, lang])} />;
}

const FOLD_ABOVE_LINES = 120;
const FOLDED_LINES = 40;
const SHELL_LANGS = new Set(["sh", "bash", "zsh", "shell", "fish", "console", "terminal", "powershell", "ps1"]);

function diffLineStyle(line: string): string {
  if (/^(?:\+\+\+|---|diff |index )/.test(line)) return "text-[var(--fg-muted)] font-semibold";
  if (line.startsWith("@@")) return "text-[var(--accent)]";
  if (line.startsWith("+")) return "bg-[var(--success)]/12 text-[var(--success)]";
  if (line.startsWith("-")) return "bg-[var(--danger)]/12 text-[var(--danger)]";
  return "";
}

export const CodeBlock = memo(function CodeBlock({ lang, code, live = false }: { lang: string; code: string; live?: boolean }) {
  const [sent, setSent] = useState(false);
  const phone = usePhone();
  const [wrapOverride, setWrap] = useState<boolean>();
  const wrap = wrapOverride ?? phone;
  const [numbered, setNumbered] = useState(false);
  // Code that was watched arriving stays open.
  const [open, setOpen] = useState(live);
  const sentTimer = useRef(0);
  useEffect(() => () => window.clearTimeout(sentTimer.current), []);

  const clean = useMemo(() => code.replace(/^(?:[ \t]*\n)+/, "").trimEnd(), [code]);
  const lines = useMemo(() => clean.split("\n"), [clean]);
  const isLong = lines.length > FOLD_ABOVE_LINES;
  const folded = isLong && !open;
  const shown = folded ? lines.slice(0, FOLDED_LINES).join("\n") : clean;
  const isDiff = lang === "diff" || lang === "patch";
  const rows = useMemo(() => (isDiff || numbered ? tokenLines(isDiff ? [{ text: shown }] : highlight(shown, lang)) : null), [isDiff, numbered, shown, lang]);

  return (
    <div data-code-block="true" className="overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--code-bg)]">
      <div className="flex select-none items-center gap-0.5 border-b border-[var(--border)] bg-[var(--surface)]/75 py-1 pl-3.5 pr-2 text-[11px]">
        <span className="mr-auto min-w-0 truncate font-medium text-[var(--fg-muted)]">
          {lang}
          {lines.length > 1 && <span className="tabular-nums text-[var(--fg-subtle)]">{lang && " · "}{lines.length} lines</span>}
        </span>
        <PhoneActions title="Code actions">
          {lines.length > 1 && (
            <button
              type="button"
              data-code-lines-toggle="true"
              aria-pressed={numbered}
              aria-label="Line numbers"
              title={numbered ? "Hide line numbers" : "Show line numbers"}
              onClick={() => setNumbered((v) => !v)}
              className={numbered ? TOOL_BUTTON_ON : TOOL_BUTTON}
            >
              <Hash className="h-3 w-3" />
            </button>
          )}
          <button
            type="button"
            data-code-wrap-toggle="true"
            aria-pressed={wrap}
            aria-label="Wrap long lines"
            title={wrap ? "Don't wrap long lines" : "Wrap long lines"}
            onClick={() => setWrap(!wrap)}
            className={wrap ? TOOL_BUTTON_ON : TOOL_BUTTON}
          >
            <WrapText className="h-3 w-3" />
          </button>
          {SHELL_LANGS.has(lang) && clean && (
            <button
              type="button"
              data-code-run-terminal="true"
              title={folded ? "Show all lines before running" : "Run in the project terminal"}
              onClick={() => {
                // Nothing runs before all of it has been on screen.
                if (folded) return setOpen(true);
                window.dispatchEvent(new CustomEvent("nb-terminal-run", { detail: { command: clean } }));
                setSent(true);
                window.clearTimeout(sentTimer.current);
                sentTimer.current = window.setTimeout(() => setSent(false), 1600);
              }}
              className={`${TOOL_BUTTON} !text-[var(--accent)]`}
            >
              {sent ? <Check className="h-3 w-3 text-[var(--success)]" /> : <Play className="h-2.5 w-2.5 fill-current" />}
              {sent ? "Sent" : folded ? "Review to run" : "Run"}
            </button>
          )}
          <CopyButton text={clean} title="Copy code" className={TOOL_BUTTON} />
        </PhoneActions>
      </div>
      <pre
        dir="ltr"
        tabIndex={0}
        aria-label={lang ? `${lang} code` : "Code"}
        className={`py-3 font-mono text-[12.5px] leading-[1.6] focus-visible:outline-offset-[-2px] ${rows ? "" : "px-3.5"} ${
          wrap ? "whitespace-pre-wrap [overflow-wrap:anywhere]" : "overflow-x-auto"
        }`}
      >
        {rows ? (
          <code className={`block ${wrap ? "" : "w-max min-w-full"}`}>
            {rows.map((row, i) => (
              <div key={i} className={`flex px-3.5 ${isDiff ? diffLineStyle(row[0]?.text ?? "") : ""}`}>
                {numbered && (
                  <span aria-hidden="true" className="w-10 shrink-0 select-none pr-3 text-right text-[11px] tabular-nums text-[var(--fg-subtle)]">
                    {i + 1}
                  </span>
                )}
                {/* The line break belongs to the text, so selecting and copying keeps the lines apart. */}
                <span className="min-w-0 flex-1">
                  <Tokens tokens={row} />
                  {"\n"}
                </span>
              </div>
            ))}
          </code>
        ) : (
          <code>
            <HighlightedCode code={shown} lang={lang} />
          </code>
        )}
      </pre>
      {isLong && (
        <button
          type="button"
          data-code-collapse-toggle="true"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          className="flex w-full select-none items-center justify-center gap-1 border-t border-[var(--border)] bg-[var(--surface)]/75 py-1.5 text-[11.5px] font-medium tabular-nums text-[var(--accent)] transition hover:bg-[var(--accent-soft)] touch:min-h-11"
        >
          {open ? <ChevronUp className="h-3 w-3" /> : <ChevronDown className="h-3 w-3" />}
          {open ? "Show less" : `Show all ${lines.length} lines`}
        </button>
      )}
    </div>
  );
});
