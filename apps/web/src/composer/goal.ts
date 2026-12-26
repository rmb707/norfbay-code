import { api } from "../api";
import type { Goal } from "../types";

/** Whether a message is `/goal …`, and if so whether it sets a goal or acts on the one there is. */
export function goalCommand(message: string): "set" | "pause" | "resume" | "clear" | "show" | null {
  const text = message.trimStart().match(/^\/goal(?:\s+([\s\S]*))?$/)?.[1]?.trim().toLowerCase();
  if (text === undefined) return message.trim() === "/goal" ? "show" : null;
  if (text === "pause") return "pause";
  if (text === "resume" || text === "continue") return "resume";
  if (["clear", "stop", "off", "cancel"].includes(text)) return "clear";
  return text ? "set" : "show";
}

export async function actOnGoal(threadId: string, what: "pause" | "resume" | "clear"): Promise<Goal | null> {
  const { goal } =
    what === "clear"
      ? await api.clearGoal(threadId)
      : await api.changeGoal(threadId, { status: what === "pause" ? "paused" : "active" });
  return goal;
}
