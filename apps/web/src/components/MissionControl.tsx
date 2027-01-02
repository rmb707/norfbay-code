import { useEffect, useId, useState, type FormEvent } from "react";
import { ArrowUpRight, CheckCircle2, Pause, Play, Target } from "lucide-react";
import type { ProjectChat } from "./ProjectTabs";
import { api, errorText } from "../api";
import { isOffered, loadCrew, useCrew } from "../crew/crew";
import type { ProjectMission } from "../types";
import "./MissionControl.css";

const states = {
  assigned: "Awaiting first message", waiting: "Waiting", open: "Queued", starting: "Starting",
  active: "Working", review: "Needs review", reviewing: "In review", changes: "Changes requested",
  integrate: "Review passed", review_blocked: "Review blocked", blocked: "Blocked", done: "Verified",
};

function Field({ name, label, initial, limit = 600, saving }: {
  name: string; label: string; initial?: string; limit?: number; saving: boolean;
}) {
  // Native maxLength silently discards the tail of a paste and counts surrogate pairs twice.
  // Keep the draft intact and match the server's trimmed Unicode character count.
  const hint = useId();
  const [warning, setWarning] = useState("");
  return (
    <label>
      {label}
      <textarea
        name={name} required readOnly={saving} rows={limit === 180 ? 1 : 2} defaultValue={initial}
        aria-invalid={warning ? true : undefined} aria-describedby={warning ? hint : undefined}
        onInput={({ currentTarget }) => {
          const count = Array.from(currentTarget.value.trim()).length;
          const message = count > limit
            ? `This has ${count.toLocaleString()} characters. Shorten it to ${limit} or fewer. Your full text is still here.`
            : "";
          currentTarget.setCustomValidity(message);
          setWarning(message);
        }}
      />
      {warning && <span id={hint} role="alert">{warning}</span>}
    </label>
  );
}

export function MissionControl({ projectId, mission, reload, chat, openChat, loadError }: {
  chat: ProjectChat; openChat: () => void; loadError: string | null;
  projectId: string; mission?: ProjectMission; reload: () => Promise<void>;
}) {
  const [error, setError] = useState("");
  const [saving, setSaving] = useState(false);
  const crew = useCrew();
  useEffect(() => {
    if (crew.length === 0) void loadCrew().catch(() => {});
  }, [crew.length]);
  const builders = crew.filter(member => isOffered(member, projectId) && member.hands === "change");
  const reviewers = crew.filter(member => isOffered(member, projectId) && member.hands === "look");
  const save = async (act: () => Promise<unknown>, form?: HTMLFormElement) => {
    if (saving) return;
    setSaving(true);
    setError("");
    try {
      await act();
      form?.reset();
      const disclosure = form?.closest<HTMLDetailsElement>(".add-task");
      if (disclosure) {
        disclosure.open = false;
        disclosure.querySelector("summary")?.focus({ preventScroll: true });
      }
      await reload();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setSaving(false);
    }
  };
  const submit = (action: "start" | "task" | "accept") => (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const form = event.currentTarget;
    const data = new FormData(form);
    const value = (name: string) => String(data.get(name) ?? "").trim();
    const revision = mission?.revision ?? 0;
    if (action === "task") {
      const agent = value("agent");
      const reviewer = value("reviewer");
      void save(() => api.swarmTool(projectId, "nb_swarm_claim", {
        action: "create_subtask",
        title: value("title"),
        verify_cmd: value("check"),
        parent_scope: value("scope"),
        revision: String(revision),
        ...(agent ? { agent } : {}),
        ...(reviewer ? { reviewer } : {}),
      }), form);
    } else {
      void save(() => api.setMission(projectId, action === "accept"
        ? { action, revision, proof: value("proof") }
        : { action, revision, vision: value("vision"), milestone: value("milestone"), acceptance: value("acceptance"), capacity: Number(value("capacity")) }));
    }
  };
  const ready = mission && mission.tasks.length > 0 && mission.done === mission.tasks.length;
  const next = mission?.tasks.find(t => t.stage !== "done" && t.stage !== "waiting");
  const automatic = chat.policy === "auto_bounded" || chat.policy === "full_bypass";
  const run = mission && chat.goal?.project_revision === mission.revision ? chat.goal : undefined;
  const paused = run?.status === "paused";
  const running = run?.status === "active";
  const available = mission && mission.used < mission.capacity;
  const working = chat.needsYou || chat.goal?.status === "active" || chat.goal?.status === "paused";
  const start = () => {
    if (!mission || working || chat.busy || mission.accepted || ready) return;
    const content = `/goal ${mission.work_goal}`;
    void save(async () => {
      await api.sendThreadMessage(chat.id, { content });
      openChat();
    });
  };
  const editor = <form onSubmit={submit("start")} className="vision-editor">
    <Field saving={saving} label="Project vision" name="vision" initial={mission?.vision} />
    <Field saving={saving} label="Current milestone" name="milestone" />
    <Field saving={saving} label="How will we know it works?" name="acceptance" />
    <details>
      <summary>Worker limits</summary>
      <label>Concurrent assignments<input type="number" name="capacity" readOnly={saving} min={1} max={16} required defaultValue={mission?.capacity ?? 4} /></label>
      <p>Each assignment keeps its place until the change is reviewed and integrated.</p>
    </details>
    <button className="primary" disabled={saving}>Save vision</button>
  </form>;
  const policy = {
    manual: "Manual",
    propose: "Supervised",
    auto_bounded: "Auto-bounded",
    full_bypass: "Unsupervised",
  }[chat.policy];
  const phase = mission?.accepted
    ? "Accepted"
    : chat.needsYou
      ? "Needs you"
      : paused
        ? "Paused"
        : running
          ? "Running"
          : working || chat.busy
            ? "Chat busy"
            : ready
              ? "Awaiting acceptance"
              : "Ready";
  return (
    <section
      aria-label="Vision and tracker"
      className="nb-mission"
      onKeyDown={e => {
        if (e.key !== "Escape" || e.defaultPrevented || e.nativeEvent.isComposing) return;
        const drawer = (e.target as HTMLElement).closest<HTMLDetailsElement>("details[open]");
        if (!drawer || !e.currentTarget.contains(drawer)) return;
        e.stopPropagation();
        e.preventDefault();
        drawer.open = false;
        drawer.querySelector("summary")?.focus();
      }}
    >
      {(error || loadError) && <p role="alert">{error || loadError} <button type="button" onClick={() => void reload()}>Reload</button></p>}
      <div className="canvas">
        <header>
          <Target size={16} aria-hidden />
          {mission ? `Milestone ${mission.revision}` : "Vision & Tracker"}
          {mission && <span data-phase={phase}>{phase}</span>}
        </header>
        <h2>{mission?.milestone ?? "What should we build?"}</h2>
        <p className="vision">
          {mission?.vision ?? "Describe the outcome. The project chat carries it across sessions."}
        </p>
        {!mission ? editor : <>
          <div className="criterion">
            <CheckCircle2 aria-hidden size={16} />
            <div><strong>Acceptance test</strong><p>{mission.acceptance}</p></div>
          </div>
          <div className="policy">Autonomy · {policy}</div>
          {ready && !mission.accepted && !working && !chat.busy && <div className="launch">
            <button type="button" className="primary" onClick={event => event.currentTarget.closest("section")?.querySelector<HTMLTextAreaElement>('[name="proof"]')?.focus()}>
              Record acceptance <ArrowUpRight size={14} />
            </button>
            <p>All tasks are verified. The milestone is waiting for your decision.</p>
          </div>}
          {!mission.accepted && (!ready || working || chat.busy) && <div className="launch">
            {working || chat.busy ?
              <button type="button" onClick={openChat}>Back to chat <ArrowUpRight size={14} /></button> :
              <button type="button" className="primary" disabled={saving} onClick={start}><Play size={14} /> Work on this</button>}
            {(running || paused) && !chat.needsYou &&
              <button type="button" disabled={saving} onClick={() => void save(() => api.changeGoal(chat.id, { status: paused ? "active" : "paused" }))}>
                {paused ? <Play size={14} /> : <Pause size={14} />}{paused ? "Resume project" : "Pause project"}
              </button>}
            <p>{chat.needsYou ? "Open chat to answer the pending request."
              : paused ? run?.note || "Paused. Results will still appear here."
              : running ? `Turn ${run?.turns} of ${run?.max_turns} · ${automatic ? "Automatic assignment" : "Supervised assignment"}`
              : working || chat.busy ? "There’s already work in this chat."
              : chat.policy === "full_bypass" ? "Workers start automatically. Reviewed changes can merge into the local branch. You accept the milestone."
              : automatic ? "Workers start automatically. Reviews and fixes stay with each task. You control integration."
              : "Start a goal in chat. Automatic assignment is available in Auto-bounded and Unsupervised."}</p>
          </div>}
        </>}
      </div>
      {mission && <>
        <div className="tracker">
          <div className="numbers">
            <h3>Tracker</h3><span>{mission.done} of {mission.tasks.length} verified</span>
          </div>
          <progress aria-label="Tasks verified" value={mission.done} max={mission.tasks.length || 1} />
          <div className="capacity">
            <span className="slots" aria-hidden>
              {Array.from({ length: mission.capacity }, (_, index) => (
                <i key={index} data-used={index < mission.used} />
              ))}
            </span>
            <span>{mission.used} of {mission.capacity} slots in use</span>
          </div>
          {!mission.accepted && <p role="status" className="next">
            {paused ? "No new assignments while paused. Running workers can finish."
              : next?.stage === "reviewing" ? `Checking “${next.title}” independently.`
              : next?.stage === "changes" ? `“${next.title}” needs a correction before integration.`
              : next?.stage === "review_blocked" ? `Review stopped for “${next.title}”. Check its report.`
              : next?.stage === "integrate" && next.landed_id ? "The change is in. Checking it against the original task."
              : next?.stage === "integrate" && running && chat.policy === "full_bypass" ? "Review passed. Checking the local branch before integration."
              : next?.stage === "integrate" ? "Review passed. Open the worker to check and add its changes."
              : next?.stage === "assigned" ? "This worker is waiting for its first message."
              : next?.stage === "active" || next?.stage === "starting" ? `Working on “${next.title}”.`
              : next?.stage === "blocked" ? `Resolve the blocker on “${next.title}”.`
              : next?.stage === "review" ? `Review and integrate “${next.title}” before assigning more work.`
              : !available ? "All worker slots are in use."
              : next ? "Ready to start the next task."
              : ready ? "Run the acceptance test and record the result."
              : !mission.tasks.length ? "The project chat can turn this milestone into tasks. You can also add your own." : "Waiting for work in progress."}
          </p>}
        </div>
        <div className="work">
          {mission.tasks.map(task => (
            <details key={task.id} data-stage={task.stage}>
              <summary>
                <i className="beacon" aria-hidden />
                <strong>{task.title}</strong>
                <small>{states[task.stage]}</small>
                <span className="pipeline">
                  {task.agent ? <em className="agent-badge">@{task.agent}</em> : "Default builder"}
                  <span aria-hidden>→</span>
                  <em>
                    {task.reviewer_agent
                      ? `@${task.reviewer_agent}`
                      : task.agent === "design"
                        ? "@director (auto)"
                        : "Independent review"}
                  </em>
                </span>
              </summary>
              {task.waiting_for && <p>Waiting for {task.waiting_for.join(", ")}</p>}
              <p><strong>Check</strong> {task.verify_cmd}</p>
              {task.parent_scope && <p><strong>Scope</strong> {task.parent_scope}</p>}
              {task.worker && !task.worker.startsWith("slot_") && (
                <button type="button" onClick={() => chat.inspect(task.worker!)}>
                  View worker <ArrowUpRight size={13} aria-hidden />
                </button>
              )}
              {task.reviewer?.startsWith("lane_") && (
                <button type="button" onClick={() => chat.inspect(task.reviewer!)}>
                  View review {task.review_round} <ArrowUpRight size={13} aria-hidden />
                </button>
              )}
              {task.review_note && <p>{task.review_note}</p>}
              {task.stage === "open" && !(automatic && running) && !paused && <button type="button" disabled={saving || !available} onClick={() => void save(() => chat.assign(task.title, task.id))}>
                Start worker
              </button>}
              {task.result && <p>{task.result}</p>}
              {task.commit_sha && <p><code>{task.commit_sha}</code> · {task.review}</p>}
              {["assigned", "review", "blocked", "changes", "review_blocked", "integrate"].includes(task.stage) &&
                <button type="button" disabled={saving} onClick={() => void save(() => api.swarmSetTask(projectId, task.id, "open"))}>Return to queue</button>}
            </details>
          ))}
        </div>
        {mission.accepted ? <>
          <p className="done"><strong>Accepted</strong> {mission.accepted}</p>
          <details><summary>Start the next milestone</summary>{editor}</details>
        </> : <>
          <details className="add-task">
            <summary>Add a task</summary>
            <form onSubmit={submit("task")}>
              <Field saving={saving} label="Task" name="title" limit={180} />
              <Field saving={saving} label="How to verify it" name="check" limit={400} />
              <label>File or folder (optional)<input className="scope" name="scope" placeholder="For example, src/accounts" readOnly={saving} /></label>
              <div className="agent-pickers">
                <label>Agent
                  <select name="agent" disabled={saving} defaultValue="">
                    <option value="">Default builder</option>
                    {builders.map(m => <option key={m.id} value={m.name}>@{m.name} — {m.does}</option>)}
                  </select>
                </label>
                <label>Reviewer
                  <select name="reviewer" disabled={saving} defaultValue="">
                    <option value="">Auto (Director for Design, Review otherwise)</option>
                    {reviewers.map(m => <option key={m.id} value={m.name}>@{m.name} — {m.does}</option>)}
                  </select>
                </label>
              </div>
              <p>Tasks in separate folders can run together. Leave the folder blank to work on this task alone.</p>
              <button className="primary" disabled={saving}>Queue task</button>
            </form>
          </details>
          {ready && <form onSubmit={submit("accept")}>
            <Field saving={saving} label="Integrated test result" name="proof" />
            <button className="primary" disabled={saving}>Accept milestone</button>
          </form>}
        </>}
      </>}
    </section>
  );
}
