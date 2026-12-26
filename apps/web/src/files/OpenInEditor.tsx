import { ChevronDown, SquareArrowOutUpRight } from "lucide-react";
import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import { MenuItem, RowMenu, type MenuAnchor } from "../components/RowMenu";
import { Tooltip } from "../components/Tooltip";
import type { EditorChoice } from "../types";
import type { Place } from "./fileApi";
import type { Notify } from "./FileItems";

/** Opens the file in the user's editor, and chooses which one that is. */
export function OpenInEditor({ place, path, line, onNotify }: { place: Place; path: string; line?: number; onNotify: Notify }) {
  const [choice, setChoice] = useState<EditorChoice | null>(null);
  const [menu, setMenu] = useState<MenuAnchor | null>(null);
  useEffect(() => {
    let here = true;
    // Without it the file still opens in the one chosen before.
    api.editorChoice().then((now) => here && setChoice(now), () => {});
    return () => {
      here = false;
    };
  }, []);
  const name = choice?.editors.find(({ id }) => id === choice.editor)?.name ?? "your editor";
  const open = async (editor?: string) => {
    try {
      if (editor) setChoice(await api.chooseEditor(editor));
      const { opened_in } = await api.openInEditor({ project_id: place.projectId, thread_id: place.threadId, path, line });
      onNotify(`Opened in ${opened_in}`);
    } catch (err) {
      onNotify(errorText(err), { tone: "danger" });
    }
  };
  return (
    <span className="flex shrink-0">
      <Tooltip label={`Open in ${name}`} side="bottom">
        <button type="button" data-open-in-editor="true" aria-label={`Open in ${name}`} onClick={() => void open()} className="nb-tool-btn">
          <SquareArrowOutUpRight className="h-3.5 w-3.5" />
        </button>
      </Tooltip>
      <button
        type="button"
        data-choose-editor="true"
        aria-label="Choose your editor"
        aria-haspopup="menu"
        aria-expanded={menu !== null}
        onClick={(e) => setMenu(menu ? null : { button: e.currentTarget })}
        className="nb-tool-btn -ml-1 px-0.5"
      >
        <ChevronDown className="h-3 w-3" />
      </button>
      {menu && choice && (
        <RowMenu anchor={menu} label="Open in" onClose={() => setMenu(null)}>
          {choice.editors.map(({ id, name }) => (
            <MenuItem key={id} checked={id === choice.editor} onSelect={() => void open(id)}>{name}</MenuItem>
          ))}
        </RowMenu>
      )}
    </span>
  );
}
