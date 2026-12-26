import type { AgentRole, SubagentLane } from "../types";
import type { CrewMember } from "./crew";

/** What each kind of helper is called. */
export const ROLES: Record<AgentRole, string> = {
  steward: "Master",
  builder: "Builder",
  reviewer: "Reviewer",
  scout: "Scout",
  operator: "Operator",
  verifier: "Verifier",
  switchyard: "Router",
};

/** Who works on a task: the named agent, or the kind of helper it is. */
export const nameOf = (lane: SubagentLane, crew: CrewMember[]) => crew.find((one) => one.id === lane.crew_id)?.name ?? ROLES[lane.agent_role];
