import { useMemo } from "react";
import { api } from "../api";
import { UpdateNote } from "../components/UpdateNote";
import type { useDialogs } from "./useDialogs";
import type { useSidePanel } from "./useSidePanel";

/** The note that says an update is there. */
export function useUpdateNote({
  updates, noticeDismissedLocal, showSettings, showOnboarding, showWhatsNew, showOrganizer, setWhatsNewIncoming, setShowWhatsNew,
  setNoticeDismissedLocal, setUpdates, sidebarInline, navIsDrawer,
}: Pick<
    ReturnType<typeof useDialogs>,
    "updates" | "noticeDismissedLocal" | "showSettings" | "showOnboarding" | "showWhatsNew" | "showOrganizer"
    | "setWhatsNewIncoming" | "setShowWhatsNew" | "setNoticeDismissedLocal" | "setUpdates"
  > &
  Pick<ReturnType<typeof useSidePanel>, "sidebarInline" | "navIsDrawer">) {
  const noteInSidebar = sidebarInline || navIsDrawer;
  const updateKind = (() => {
    if (!updates || noticeDismissedLocal || showSettings || showOnboarding || showWhatsNew || showOrganizer) return null;
    const { latest_version: latest, update_available: newer } = updates.app;
    if (newer && latest && updates.preferences.dismissed_notice_version !== `app:${latest}`) return "available";
    return updates.should_show_whats_new ? "installed" : null;
  })();
  const updateNote = useMemo(() => {
    if (!updates || !updateKind) return undefined;
    const { current_version: current, latest_version: latest } = updates.app;
    const isOffer = updateKind === "available";
    return (
      <UpdateNote
        kind={updateKind}
        version={(isOffer && latest) || current}
        floating={!noteInSidebar}
        onShow={() => {
          setWhatsNewIncoming(isOffer);
          setShowWhatsNew(true);
        }}
        onDismiss={() => {
          setNoticeDismissedLocal(true);
          void (isOffer ? api.dismissUpdateNotice(`app:${latest}`) : api.ackWhatsNew(current))
            .then((r) => setUpdates(r.summary))
            .catch(() => {});
        }}
      />
    );
  }, [updates, updateKind, noteInSidebar]);

  return { noteInSidebar, updateNote };
}
