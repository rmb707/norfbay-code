import { useEffect, useMemo, useState } from "react";
import { ExternalLink, File, Folder } from "lucide-react";
import { errorText } from "../api";
import { isHostedWebOrigin } from "../daemonTransport";
import { MarkdownView, WorkspaceRoot } from "../components/MarkdownView";
import { listArchive, rawUrl, type OpenedFile, type Place } from "./fileApi";
import { readTable } from "./csv";
import { Rows } from "./Rows";
import { ScaledFrame } from "./ScaledFrame";
import { wholePage } from "./webPage";
import { ZoomPicture } from "./ZoomPicture";

export function sizeLabel(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const [size, unit] = bytes < 1024 ** 2 ? [bytes / 1024, "KB"] : bytes < 1024 ** 3 ? [bytes / 1024 ** 2, "MB"] : [bytes / 1024 ** 3, "GB"];
  return `${size < 10 ? size.toFixed(1) : Math.round(size)} ${unit}`;
}

export function Message({ alert, title, children }: { alert?: boolean; title: string; children?: React.ReactNode }) {
  return (
    <div role={alert ? "alert" : "status"} className="flex h-full min-h-40 flex-col items-center justify-center gap-2 p-6 text-center text-[12.5px] text-[var(--fg-muted)]">
      <h3 className="max-w-md text-[13px] font-medium text-[var(--fg)] [overflow-wrap:anywhere]">{title}</h3>
      {children}
    </div>
  );
}

export function OpenOutside({ onOpen }: { onOpen: () => void }) {
  return (
    <button type="button" onClick={onOpen} className="mt-1 inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] touch:h-11">
      <ExternalLink className="h-3.5 w-3.5" />
      Open with its own app
    </button>
  );
}

export function Picture({ file, onOpen }: { file: OpenedFile; onOpen: () => void }) {
  const [broken, setBroken] = useState(false);
  if (broken) {
    return (
      <Message title="This picture can’t be shown here.">
        <OpenOutside onOpen={onOpen} />
      </Message>
    );
  }
  return <ZoomPicture src={rawUrl(file.path, file.version)} name={file.name} filePath={file.path} sharp={/\.svg$/i.test(file.name)} onBroken={() => setBroken(true)} />;
}

/** Sound and video, with the player of the browser. */
export function Player({ file, onOpen }: { file: OpenedFile; onOpen: () => void }) {
  const [broken, setBroken] = useState(false);
  if (broken) {
    return (
      <Message title={`This ${file.kind === "video" ? "video" : "sound"} can’t be played here.`}>
        <OpenOutside onOpen={onOpen} />
      </Message>
    );
  }
  const Tag = file.kind === "video" ? "video" : "audio";
  return (
    <div className="flex h-full min-h-40 items-center justify-center p-4">
      <Tag
        key={file.version}
        src={rawUrl(file.path, file.version)}
        controls
        onError={() => setBroken(true)}
        className={file.kind === "video" ? "max-h-full max-w-full rounded-lg bg-black" : "w-full max-w-lg"}
      />
    </div>
  );
}

/** The pages are as wide as their frame, so a wider frame brings them closer. */
/** A frame asks the public website itself, which has no such file. There the page fetches it from its computer first. */
function usePdfAddress(source: string): { address?: string; problem?: string } {
  const [copy, setCopy] = useState<{ of: string; address?: string; problem?: string }>();
  useEffect(() => {
    if (!isHostedWebOrigin()) return;
    let address: string | undefined;
    let over = false;
    fetch(source)
      .then(async (answer) => {
        if (!answer.ok) throw new Error(`The computer answered ${answer.status}.`);
        const file = await answer.arrayBuffer();
        if (over) return;
        address = URL.createObjectURL(new Blob([file], { type: "application/pdf" }));
        setCopy({ of: source, address });
      })
      .catch((err) => over || setCopy({ of: source, problem: `This PDF couldn't be opened. ${errorText(err)}` }));
    return () => {
      over = true;
      if (address) URL.revokeObjectURL(address);
    };
  }, [source]);
  if (!isHostedWebOrigin()) return { address: source };
  return copy?.of === source ? copy : {};
}

export function PdfPages({ file, zoom }: { file: OpenedFile; zoom: number }) {
  const { address, problem } = usePdfAddress(rawUrl(file.path, file.version));
  if (!address) return <Message title={problem ?? "Opening the PDF…"} />;
  return (
    <div className="flex h-full min-h-0 flex-col">
      {/* Phones show only the first page of a PDF inside another page. */}
      <a href={address} target="_blank" rel="noreferrer" className="hidden h-11 items-center justify-center gap-1.5 border-b border-[var(--border)] font-medium text-[var(--accent)] touch:flex">
        <ExternalLink className="h-3.5 w-3.5" />
        Open in a tab to see every page
      </a>
      <div className="min-h-0 flex-1 overflow-x-auto overflow-y-hidden bg-white">
        <iframe key={file.version} src={`${address}#view=FitH`} title={file.name} style={{ width: `${zoom * 100}%` }} className="mx-auto block h-full border-0" />
      </div>
    </div>
  );
}

const ROW = 28;
/** Wider tables scroll. Cells past this are cut, and shown whole on hover. */
const WIDEST = 320;
const COLUMNS = 200;

export function Table({ text, ext, scale }: { text: string; ext: string; scale: number }) {
  const rows = useMemo(() => readTable(text, ext), [text, ext]);
  const widths = useMemo(() => {
    const columns = rows.slice(0, 200).reduce((most, row) => Math.max(most, row.length), 0);
    return Array.from({ length: Math.min(columns, COLUMNS) }, (_, at) =>
      Math.min(WIDEST, 24 + 7 * rows.slice(0, 200).reduce((most, row) => Math.max(most, row[at]?.length ?? 0), 2)),
    );
  }, [rows]);
  if (rows.length === 0) return <Message title="This table is empty." />;
  const cells = (row: string[], heading: boolean) =>
    widths.map((width, at) => (
      <span
        key={at}
        role={heading ? "columnheader" : "cell"}
        title={(row[at]?.length ?? 0) * 7 + 24 > width ? row[at] : undefined}
        style={{ width }}
        className={`shrink-0 truncate border-r border-[var(--border)] px-2.5 leading-7 ${/^-?[\d.,]+%?$/.test(row[at] ?? "") ? "text-right tabular-nums" : ""}`}
      >
        {row[at]}
      </span>
    ));
  return (
    <div style={{ zoom: scale }} className="h-full min-h-0">
      <Rows
        table
        label={`Table with ${(rows.length - 1).toLocaleString()} rows and ${widths.length} columns`}
        count={rows.length - 1}
        height={ROW}
        header={
          <div role="row" className="flex h-7 border-b border-[var(--border-strong)] bg-[var(--surface-elevated)] font-medium">
            <span role="columnheader" aria-label="Row" className="w-12 shrink-0 border-r border-[var(--border)]" />
            {cells(rows[0], true)}
          </div>
        }
      >
        {(at) => (
          <div key={at} role="row" aria-rowindex={at + 2} className="flex h-7 border-b border-[var(--border)] hover:bg-[var(--surface-hover)]">
            <span role="rowheader" className="w-12 shrink-0 border-r border-[var(--border)] pr-2 text-right text-[10.5px] leading-7 tabular-nums text-[var(--fg-subtle)]">{at + 1}</span>
            {cells(rows[at + 1], false)}
          </div>
        )}
      </Rows>
    </div>
  );
}

export function Archive({ file }: { file: OpenedFile }) {
  const [listed, setListed] = useState<Awaited<ReturnType<typeof listArchive>> | { error: string } | null>(null);
  useEffect(() => {
    let current = true;
    listArchive(file.path).then(
      (found) => current && setListed(found),
      (err) => current && setListed({ error: errorText(err) }),
    );
    return () => {
      current = false;
    };
  }, [file.path, file.version]);
  if (!listed) return <Message title="Reading the archive…" />;
  if ("error" in listed) return <Message alert title={listed.error} />;
  if (listed.entries.length === 0) return <Message title="This archive is empty." />;
  return (
    <Rows
      label="What is in the archive"
      count={listed.entries.length}
      height={ROW}
      header={
        <p className="border-b border-[var(--border)] bg-[var(--surface-elevated)] px-3 py-1.5 tabular-nums text-[var(--fg-muted)]">
          {listed.more ? `The first ${listed.entries.length.toLocaleString()} entries` : `${listed.entries.length.toLocaleString()} ${listed.entries.length === 1 ? "entry" : "entries"}`}
        </p>
      }
    >
      {(at) => {
        const { path, size, folder } = listed.entries[at];
        const Icon = folder ? Folder : File;
        return (
          <div key={at} className="flex h-7 items-center gap-2 px-3">
            <Icon className="h-3.5 w-3.5 shrink-0 text-[var(--fg-subtle)]" />
            <span className="min-w-0 flex-1 truncate font-mono text-[11.5px]" title={path}>{path}</span>
            {!folder && <span className="shrink-0 tabular-nums text-[11px] text-[var(--fg-subtle)]">{sizeLabel(size)}</span>}
          </div>
        );
      }}
    </Rows>
  );
}

export function Prose({ file, text, scale }: { file: OpenedFile; text: string; scale: number }) {
  return (
    // Links and pictures are named from where the file is.
    <WorkspaceRoot.Provider value={file.path.slice(0, file.path.lastIndexOf("/"))}>
      <div tabIndex={0} role="region" aria-label={file.name} className="h-full min-h-0 overflow-y-auto px-4 py-3 focus-visible:outline-none">
        <div style={{ zoom: scale }} className="mx-auto max-w-3xl">
          <MarkdownView content={text} whole />
        </div>
      </div>
    </WorkspaceRoot.Provider>
  );
}

export function WebPage({ place, file, text, scale }: { place: Place; file: OpenedFile; text: string; scale: number }) {
  const [page, setPage] = useState<string | null>(null);
  useEffect(() => {
    let current = true;
    void wholePage(place, file.path, text).then((whole) => current && setPage(whole));
    return () => {
      current = false;
    };
  }, [file.path, text]);
  if (page === null) return <Message title="Preparing the page…" />;
  return (
    <ScaledFrame
      key={page}
      scale={scale}
      src="/api/visual"
      onLoad={(e) => e.currentTarget.contentWindow?.postMessage(page, "*")}
      title={file.name}
      sandbox="allow-scripts"
      className="bg-white"
    />
  );
}
