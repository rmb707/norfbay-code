import { useEffect } from "react";
import { api } from "../api";
import { PANE } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";

/** Says so once when chats came from a backup. */
export function useRecoveryNotice({ notify, openSettingsTab }: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "openSettingsTab">) {
  useEffect(() => {
    if (PANE) return;
    if (sessionStorage.getItem("nb-code-chats-restored")) {
      sessionStorage.removeItem("nb-code-chats-restored");
      notify("Backup restored", { tone: "success", actionLabel: "Details", onAction: () => openSettingsTab("privacy") });
    }
    // Settings say more. Without them there is nothing to announce either.
    api.storage().then(({ recovery }) => {
      if (!recovery || localStorage.getItem("nb-code-recovery-seen") === recovery.damaged_file) return;
      localStorage.setItem("nb-code-recovery-seen", recovery.damaged_file);
      notify(
        // Short, because a phone shows one line of about 30 letters.
        recovery.restored ? "Chats restored from a backup" : "The chats file was damaged",
        { tone: "warning", actionLabel: "Details", onAction: () => openSettingsTab("privacy"), durationMs: 60_000 },
      );
    }, () => {});
  }, []);
}
