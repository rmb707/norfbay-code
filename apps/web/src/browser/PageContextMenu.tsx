import { ArrowLeft, ArrowRight, ClipboardPaste, Copy, Crosshair, ExternalLink, Image, Link, RotateCw, Scissors, Search, TextSelect } from "lucide-react";
import { MenuDivider, MenuItem, RowMenu } from "../components/RowMenu";

/** What someone right-clicked on a page (`browser_page.js`). */
export interface PageSpot {
  link: string | null;
  image: string | null;
  selected: string;
  /** It is a field to type in. */
  types: boolean;
}

export interface PageMenuActions {
  open: (url: string) => void;
  search: (text: string) => void;
  copyText: (text: string, said: string) => void;
  copy: (cut: boolean) => void;
  paste: () => void;
  selectAll: () => void;
  back: () => void;
  forward: () => void;
  reload: () => void;
  point: () => void;
}

/** The menu of a right-click on a page. */
export function PageContextMenu({ spot, at, does, onClose }: { spot: PageSpot; at: { x: number; y: number }; does: PageMenuActions; onClose: () => void }) {
  const { link, image, selected, types } = spot;
  const words = selected.replace(/\s+/g, " ");
  return (
    <RowMenu anchor={at} label="Page" className="w-60" data-page-context="true" onClose={onClose}>
      {link && (
        <>
          <MenuItem icon={ExternalLink} onSelect={() => does.open(link)}>Open link in new tab</MenuItem>
          <MenuItem icon={Link} onSelect={() => does.copyText(link, "Copied link")}>Copy link</MenuItem>
          <MenuDivider />
        </>
      )}
      {image && (
        <>
          <MenuItem icon={Image} onSelect={() => does.open(image)}>Open image in new tab</MenuItem>
          <MenuItem icon={Link} onSelect={() => does.copyText(image, "Copied image address")}>Copy image address</MenuItem>
          <MenuDivider />
        </>
      )}
      {types && <MenuItem icon={Scissors} shortcut="⌘X" disabled={!selected} onSelect={() => does.copy(true)}>Cut</MenuItem>}
      {(types || selected) && <MenuItem icon={Copy} shortcut="⌘C" disabled={!selected} onSelect={() => does.copy(false)}>Copy</MenuItem>}
      {types && <MenuItem icon={ClipboardPaste} shortcut="⌘V" onSelect={does.paste}>Paste</MenuItem>}
      {types && <MenuItem icon={TextSelect} shortcut="⌘A" onSelect={does.selectAll}>Select all</MenuItem>}
      {selected && <MenuItem icon={Search} onSelect={() => does.search(words)}>{`Search for “${words.length > 24 ? `${words.slice(0, 23)}…` : words}”`}</MenuItem>}
      {(types || selected) && <MenuDivider />}
      <MenuItem icon={ArrowLeft} onSelect={does.back}>Back</MenuItem>
      <MenuItem icon={ArrowRight} onSelect={does.forward}>Forward</MenuItem>
      <MenuItem icon={RotateCw} shortcut="⌘R" onSelect={does.reload}>Reload</MenuItem>
      <MenuDivider />
      <MenuItem icon={Crosshair} onSelect={does.point}>Write a note for your agent</MenuItem>
    </RowMenu>
  );
}
