import { Suspense } from "react";
import { ErrorBoundary } from "../components/ErrorBoundary";
import { closeLarge, openFile } from "../files/openFiles";
import { PANE } from "./shell";
import { QuickOpen, FileLinkMenu, FileWindow } from "./panels";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useSidePanel } from "./useSidePanel";
import type { useShownThread } from "./useShownThread";

/** Quick open, the large file window and the menu of a file link. */
export function FileOverlays({
  notify, setShowQuickOpen, showQuickOpen, openPanel, largeFile, showFile, followLink, filePlace,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "setShowQuickOpen" | "showQuickOpen"> &
  Pick<ReturnType<typeof useSidePanel>, "openPanel"> &
  Pick<ReturnType<typeof useShownThread>, "showFile" | "followLink" | "filePlace"> &
  {
  largeFile: import("../files/openFiles").LargeFile | null;
}) {
  return (
    <>
      {showQuickOpen && filePlace && (
        <Suspense fallback={null}>
          <QuickOpen place={filePlace} onOpen={showFile} onClose={() => setShowQuickOpen(false)} />
        </Suspense>
      )}
      {largeFile && (
        <ErrorBoundary scope="modal" label="The file" resetKey={largeFile.target.path} onDismiss={closeLarge}>
          <Suspense fallback={null}>
            <FileWindow file={largeFile} onSidePanel={!PANE && filePlace?.root === largeFile.place.root ? () => openPanel("files") : undefined} onNotify={notify} />
          </Suspense>
        </ErrorBoundary>
      )}
      {filePlace && (
        <Suspense fallback={null}>
          <FileLinkMenu
            root={(largeFile?.place ?? filePlace).root}
            from={largeFile?.from}
            onOpen={(path) => followLink({ path })}
            onSidePanel={PANE || (largeFile && largeFile.place.root !== filePlace.root) ? undefined : (path) => {
              closeLarge();
              openFile(filePlace.root, { path });
              openPanel("files");
            }}
            onNotify={notify}
          />
        </Suspense>
      )}
    </>
  );
}
