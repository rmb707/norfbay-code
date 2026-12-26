import { Fragment, memo, useEffect, useLayoutEffect, useRef, useState } from "react";
import { ChevronDown, ChevronRight, Copy, ExternalLink, Folder, Layers } from "lucide-react";
import { api, errorText } from "../api";
import type { FsListPayload, ProjectCheckout } from "../types";
import { copyText } from "./CopyButton";
import { MenuDivider, MenuItem, RowMenu } from "./RowMenu";
import { Tooltip } from "./Tooltip";

/** Each folder on the way to `path`, with the home folder as one step. */
function steps(path: string): Array<{ label: string; path: string }> {
  const home = path.match(/^\/(Users|home)\/[^/]+/)?.[0];
  const separator = path.includes("\\") ? "\\" : "/";
  const root = home ?? (separator === "/" ? "/" : "");
  const out = root ? [{ label: home ? "~" : "/", path: root }] : [];
  let at = root === "/" ? "" : root;
  for (const part of path.slice(root.length).split(separator).filter(Boolean)) {
    at = at || separator === "/" ? `${at}${separator}${part}` : part;
    out.push({ label: part, path: at });
  }
  return out;
}

const TOOL = "inline-flex items-center justify-center rounded-md p-1 text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] active:scale-95";

export const PathBreadcrumb = memo(function PathBreadcrumb({
  path,
  onNotify,
  checkouts = [],
  onOpenOrganizer,
  rightSlot,
}: {
  path: string;
  onNotify: (msg: string) => void;
  checkouts?: ProjectCheckout[];
  onOpenOrganizer: () => void;
  rightSlot?: React.ReactNode;
}) {
  const [showAll, setShowAll] = useState(false);
  const [peek, setPeek] = useState<{ path: string; label: string; button: HTMLElement } | null>(null);
  const [listing, setListing] = useState<FsListPayload | string | null>(null);
  const [copiesButton, setCopiesButton] = useState<HTMLElement | null>(null);

  useEffect(() => {
    if (!peek) return;
    let stale = false;
    setListing(null);
    api
      .listDir(peek.path)
      .then((res) => !stale && setListing(res))
      .catch((e) => !stale && setListing(errorText(e)));
    return () => {
      stale = true;
    };
  }, [peek]);

  // The project's own folder is the end of the path. Start there when the path is too long to fit.
  const navRef = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    navRef.current?.scrollTo(navRef.current.scrollWidth, 0);
  }, [path]);

  const open = (folder: string) =>
    void api
      .openPath(folder)
      .then(() => onNotify("Folder opened"))
      .catch((e) => onNotify(`Could not open the folder: ${errorText(e)}`));

  const all = steps(path);
  const cut = !showAll && all.length > 5;

  return (
    <div className="group/bar relative flex h-[30px] min-w-0 shrink-0 select-none items-center gap-1 border-b border-[var(--border)]/65 px-4 text-[11px] tracking-[-0.006em] touch:h-11 touch:text-[13px]">
      <nav ref={navRef} aria-label="Project folder" className="nb-no-scrollbar flex min-w-0 items-center gap-0.5 overflow-x-auto">
        {all.map((step, i) => {
          if (cut && i > 0 && i < all.length - 3) {
            return i === 1 ? (
              <Fragment key="cut">
                <ChevronRight className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]/60" />
                <Tooltip label="Show the whole path" side="bottom">
                  <button type="button" onClick={() => setShowAll(true)} className="shrink-0 rounded-md px-1.5 py-0.5 text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
                    …
                  </button>
                </Tooltip>
              </Fragment>
            ) : null;
          }
          const last = i === all.length - 1;
          return (
            <Fragment key={step.path}>
              {i > 0 && <ChevronRight className="h-3 w-3 shrink-0 text-[var(--fg-subtle)]/60" />}
              <Tooltip label={`Folders in ${step.label}`} side="bottom" disabled={peek !== null}>
                <button
                  type="button"
                  aria-haspopup="menu"
                  aria-expanded={peek?.path === step.path}
                  onClick={(e) => setPeek(peek?.path === step.path ? null : { ...step, button: e.currentTarget })}
                  className={`group/step inline-flex shrink-0 items-center gap-0.5 rounded-md px-1.5 py-0.5 transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] aria-expanded:bg-[var(--surface-active)] ${
                    last ? "font-medium text-[var(--fg-muted)]" : "text-[var(--fg-subtle)]"
                  }`}
                >
                  {step.label}
                  <ChevronDown className="h-2.5 w-2.5 opacity-0 group-hover/step:opacity-70 group-aria-expanded/step:opacity-70 touch:opacity-70" />
                </button>
              </Tooltip>
            </Fragment>
          );
        })}
      </nav>

      <div className="ml-auto flex min-w-0 shrink-0 items-center gap-1.5 pl-2">
        {rightSlot}
        {checkouts.length > 1 && (
          <Tooltip label="Copies of this project" side="bottom" disabled={copiesButton !== null}>
            <button
              type="button"
              aria-haspopup="menu"
              aria-expanded={copiesButton !== null}
              onClick={(e) => setCopiesButton(copiesButton ? null : e.currentTarget)}
              className="rounded-md bg-[var(--surface)] px-2 py-0.5 text-[10.5px] tabular-nums text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
            >
              {checkouts.length} copies
            </button>
          </Tooltip>
        )}
        <div className="flex items-center gap-0.5 opacity-0 transition-opacity focus-within:opacity-100 group-hover/bar:opacity-100 touch:opacity-100">
          <Tooltip label="Copy folder path" hint={path} side="bottom">
            <button
              type="button"
              onClick={async () => onNotify((await copyText(path)) ? "Folder path copied" : "Your browser did not allow copying here")}
              className={TOOL}
            >
              <Copy className="h-3 w-3" />
            </button>
          </Tooltip>
          <Tooltip label="Open folder" side="bottom">
            <button type="button" onClick={() => open(path)} className={TOOL}>
              <ExternalLink className="h-3 w-3" />
            </button>
          </Tooltip>
        </div>
      </div>

      {peek && (
        <RowMenu key={peek.path} anchor={{ button: peek.button }} label={`Folders in ${peek.label}`} className="max-h-80 w-72" onClose={() => setPeek(null)}>
          <MenuItem icon={ExternalLink} onSelect={() => open(peek.path)}>
            <span className="truncate">Open {peek.label === "/" || peek.label === "~" ? peek.path : peek.label}</span>
          </MenuItem>
          <MenuDivider />
          {listing === null && <p className="px-2.5 py-1.5 text-[var(--fg-subtle)]">Loading…</p>}
          {typeof listing === "string" && <p className="px-2.5 py-1.5 text-[var(--danger)]">{listing}</p>}
          {listing !== null && typeof listing === "object" && (
            <>
              {listing.dirs.map((dir) => (
                <MenuItem key={dir.path} icon={Folder} onSelect={() => open(dir.path)}>
                  <span className="truncate">{dir.name}</span>
                </MenuItem>
              ))}
              {listing.dirs.length === 0 && (
                <p className="px-2.5 py-1.5 tabular-nums text-[var(--fg-subtle)]">
                  No folders here, {listing.file_count} file{listing.file_count === 1 ? "" : "s"}.
                </p>
              )}
            </>
          )}
        </RowMenu>
      )}

      {copiesButton && (
        <RowMenu anchor={{ button: copiesButton }} label="Copies of this project" className="w-80" onClose={() => setCopiesButton(null)}>
          {checkouts.map((copy) => (
            <div key={copy.id} className="px-2.5 py-1.5">
              <div className="flex items-baseline justify-between gap-2">
                <span className="font-medium text-[var(--fg)]">{copy.host}</span>
                <span className="truncate text-[10.5px] tabular-nums text-[var(--fg-subtle)]">
                  {[copy.branch, copy.dirty_files > 0 && `${copy.dirty_files} changed`].filter(Boolean).join(" · ")}
                </span>
              </div>
              <div className="truncate font-mono text-[10.5px] text-[var(--fg-muted)]">{copy.workspace_root}</div>
            </div>
          ))}
          <MenuDivider />
          <MenuItem icon={Layers} onSelect={onOpenOrganizer}>Organize projects</MenuItem>
        </RowMenu>
      )}
    </div>
  );
});
