import { useId, useState, type ReactNode } from "react";
import { MessageSquare, PanelsTopLeft } from "lucide-react";
import type { AutonomyPolicy, Goal } from "../types";
import { SwarmBoardPanel } from "./SwarmBoardPanel";

export interface ProjectChat {
  id: string;
  title: string;
  goal?: Goal | null;
  policy: AutonomyPolicy;
  busy: boolean;
  needsYou: boolean;
  inspect: (workerId: string) => void;
  assign: (task: string, taskId: string) => Promise<void>;
}

/** Both views stay mounted so drafts and the reading position survive a switch. */
export function ProjectTabs({ projectId, chat, children }: { projectId: string; chat?: ProjectChat; children: ReactNode }) {
  const id = useId();
  const [opened, setOpened] = useState<{ thread: string; vision: boolean }>();
  const visited = !!chat && opened?.thread === chat.id;
  const vision = visited && opened.vision;
  const select = (board: boolean) => {
    if (!chat) return;
    setOpened({ thread: chat.id, vision: board });
    document.getElementById(id + (board ? "-vision" : "-chat"))?.focus();
  };
  return <>
    {chat && <div role="tablist" aria-label="Project" className="nb-project-tabs">
      {(["chat", "vision"] as const).map((key) => {
        const board = key === "vision";
        const current = Boolean(vision) === board;
        return <button type="button" key={key} role="tab" id={id + "-" + key} aria-controls={id + "-" + key + "-view"}
          aria-selected={current} tabIndex={current ? 0 : -1} onClick={() => select(board)}
          onKeyDown={event => {
            if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
            event.preventDefault();
            select(event.key === "End" || (event.key !== "Home" && !board));
          }}>
          {board ? <PanelsTopLeft aria-hidden size={15} /> : <MessageSquare aria-hidden size={15} />}
          {board ? "Vision & Tracker" : "Chat"}
          {!board && chat.needsYou && <span className="text-[11px] text-[var(--warning)]">Needs you</span>}
        </button>;
      })}
    </div>}
    <div id={id + "-chat-view"} role={chat ? "tabpanel" : undefined} aria-labelledby={chat ? id + "-chat" : undefined}
      style={{ display: vision ? "none" : "contents" }}>{children}</div>
    {chat && <div role="tabpanel" tabIndex={0} aria-labelledby={id + "-vision"} id={id + "-vision-view"} hidden={!vision}
      className="min-h-0 flex-1 overflow-y-auto">
      {chat.needsYou && <div className="mx-auto flex max-w-[760px] items-center gap-3 px-5 pt-4 text-sm" role="status">
        <span className="text-[var(--warning)]">A question or approval needs you.</span>
        <button type="button" className="ml-auto shrink-0 rounded-lg border border-[var(--border)] px-3 py-2" onClick={() => select(false)}>Open chat</button>
      </div>}
      {visited && <SwarmBoardPanel key={projectId} projectId={projectId} chat={chat} openChat={() => select(false)} />}
    </div>}
  </>;
}
