import { FullWindow } from "../components/FullWindow";
import { FileView } from "./FileView";
import { closeLarge, moveToSidePanel, type LargeFile } from "./openFiles";

/** A file over the app, large enough to read. What the side panel shows stays there. */
export function FileWindow({ file: { place, target, draft, from }, onSidePanel, onNotify }: {
  file: LargeFile;
  /** Opens the side panel. Missing where there is none, or where it belongs to another thread. */
  onSidePanel?: () => void;
  onNotify: (msg: string, options?: { tone?: "danger" }) => void;
}) {
  return (
    <FullWindow label="File" framed onClose={closeLarge}>
      <FileView
        key={target.path}
        place={place}
        path={target.path}
        goTo={target}
        draft={draft}
        from={from}
        where="window"
        onSidePanel={
          onSidePanel &&
          (() => {
            moveToSidePanel();
            onSidePanel();
          })
        }
        onClose={closeLarge}
        onNotify={onNotify}
      />
    </FullWindow>
  );
}
