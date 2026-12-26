import { Maximize2, PanelRight } from "lucide-react";
import { useEffect, useState } from "react";
import { MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { FileItems, type Notify } from "./FileItems";
import { relativePath } from "./openFiles";

/** The menu of every link to a file and every picture in a reply, on a right click. */
export function FileLinkMenu({ root, from, onOpen, onSidePanel, onNotify }: {
  /** The folder that paths are written from. */
  root: string;
  /** The window whose message box "Add to message" means. */
  from?: Window;
  onOpen: (path: string) => void;
  onSidePanel?: (path: string) => void;
  onNotify: Notify;
}) {
  const [at, setAt] = useState<{ path: string; anchor: MenuAnchor } | null>(null);
  useEffect(() => {
    const onMenu = (e: MouseEvent) => {
      const link = e.target instanceof Element && !e.defaultPrevented ? e.target.closest<HTMLElement>("[data-file-link]") : null;
      if (!link) return;
      e.preventDefault();
      const box = link.getBoundingClientRect();
      // Opened from the keyboard there is no pointer.
      const point = e.clientX || e.clientY ? { x: e.clientX, y: e.clientY } : { x: box.left, y: box.bottom };
      setAt({ path: link.dataset.fileLink!, anchor: { ...point, row: link } });
    };
    document.addEventListener("contextmenu", onMenu);
    return () => document.removeEventListener("contextmenu", onMenu);
  }, []);
  if (!at) return null;
  const name = at.path.split("/").pop() || at.path;
  return (
    <RowMenu key={at.path} anchor={at.anchor} label={`Actions for ${name}`} data-file-link-menu={at.path} onClose={() => setAt(null)} className="w-60">
      <MenuItem icon={Maximize2} onSelect={() => onOpen(at.path)}>Open</MenuItem>
      {onSidePanel && <MenuItem icon={PanelRight} onSelect={() => onSidePanel(at.path)}>Open in the side panel</MenuItem>}
      <FileItems path={at.path} relative={relativePath(root, at.path)} from={from} onNotify={onNotify} />
    </RowMenu>
  );
}
