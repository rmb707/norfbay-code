import { useState } from "react";
import { api, errorText } from "../api";
import { MasterBoardStrip } from "../components/MasterBoardStrip";
import { ROLES } from "../crew/roles";
import type { ProjectStatePayload } from "../types";
import type { useNotify } from "./useNotify";
import type { useSelection } from "./useSelection";
import type { useLayout } from "./useLayout";
import type { useNoteSearch } from "./useNoteSearch";
import type { useRefresh } from "./useRefresh";
import type { useNavigation } from "./useNavigation";
import type { useSend } from "./useSend";

/** Sweep, fresh start, board, approvals and findings of a project. */
export function useProjectWork({
  notify, selectedProjectId, setPanelTab, setWsSubTab, setPanelOpen, cardDraft, setSavingCard, setCardDraft, refreshNow,
  refreshShown, refreshAll, handleSelectLane, spawnAgent,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useSelection>, "selectedProjectId"> &
  Pick<ReturnType<typeof useLayout>, "setPanelTab" | "setWsSubTab" | "setPanelOpen"> &
  Pick<ReturnType<typeof useNoteSearch>, "cardDraft" | "setSavingCard" | "setCardDraft"> &
  Pick<ReturnType<typeof useRefresh>, "refreshNow" | "refreshShown" | "refreshAll"> &
  Pick<ReturnType<typeof useNavigation>, "handleSelectLane"> &
  Pick<ReturnType<typeof useSend>, "spawnAgent">) {
  const [sweeping, setSweeping] = useState(false);
  const [syncingDrive, setSyncingDrive] = useState(false);

  const handleSweep = async () => {
    if (!selectedProjectId || sweeping) return;
    setSweeping(true);
    try {
      await api.sweep(selectedProjectId);
      await refreshNow();
      setPanelTab("workspace");
      setWsSubTab("radar");
      setPanelOpen(true);
    } catch (e) {
      notify(`Could not check the project: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSweeping(false);
    }
  };

  const handleRollover = async () => {
    if (!selectedProjectId) return;
    try {
      await api.rolloverEpoch(selectedProjectId);
      await refreshShown();
      notify("Started fresh. Your notes are saved.");
    } catch (e) {
      notify(`Could not start fresh: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleSyncDrive = async () => {
    setSyncingDrive(true);
    try {
      const res = await api.syncDrive();
      await refreshAll();
      notify(res.last_message ?? "Copied");
    } catch (e) {
      notify(`Could not copy the training data: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSyncingDrive(false);
    }
  };

  const handleSaveCard = async () => {
    if (!selectedProjectId || cardDraft === null) return;
    setSavingCard(true);
    try {
      await api.saveObsidianCard(selectedProjectId, cardDraft);
      await refreshShown();
      setCardDraft(null);
      notify("Obsidian card saved");
    } catch (e) {
      notify(`Could not save the card: ${errorText(e)}`, { tone: "danger" });
    } finally {
      setSavingCard(false);
    }
  };

  const handleChangeBoard: Parameters<typeof MasterBoardStrip>[0]["onChangeBoard"] = async (edit) => {
    if (!selectedProjectId) return false;
    try {
      // Agents write to the board too, so change it as it is now, not as it was last drawn.
      const { board } = await api.getBoard(selectedProjectId);
      const { focus, thoughts, next_up, learned } = edit(board ?? { focus: "", thoughts: [], next_up: [], learned: [] });
      await api.saveBoard(selectedProjectId, { focus, thoughts, next_up, learned });
    } catch (e) {
      notify(`Could not save the board: ${errorText(e)}`, { tone: "danger" });
      return false;
    }
    await refreshShown();
    return true;
  };

  const handleDecideApproval = async (id: string, approve: boolean) => {
    try {
      await api.decideApproval(id, approve);
      notify(approve ? "Approved. The agent carries on." : "Denied. Tell the agent what to do instead.");
    } catch (e) {
      notify(`Could not ${approve ? "approve" : "deny"} it: ${errorText(e)}`, { tone: "danger" });
    }
    await refreshNow();
  };

  const handleDismissFinding = async (id: string) => {
    try {
      await api.dismissFinding(id);
      await refreshShown();
    } catch (e) {
      notify(`Could not dismiss it: ${errorText(e)}`, { tone: "danger" });
    }
  };

  const handleDispatchFinding = async (f: ProjectStatePayload["findings"][number]) => {
    if (!selectedProjectId) return;
    const lane = await spawnAgent(selectedProjectId, {
      role: f.suggested_role,
      title: f.title,
      prompt: f.suggested_prompt,
      finding_id: f.id,
    });
    if (!lane) return;
    handleSelectLane(lane);
    notify(`Started: ${ROLES[f.suggested_role]}`);
  };

  return {
    sweeping, syncingDrive, handleSweep, handleRollover, handleSyncDrive, handleSaveCard, handleChangeBoard, handleDecideApproval,
    handleDismissFinding, handleDispatchFinding,
  };
}
