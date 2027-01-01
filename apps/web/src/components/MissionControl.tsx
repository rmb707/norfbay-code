import { useId, useState, type FormEvent } from "react";
import { ArrowUpRight, CheckCircle2, Circle, Play, Target } from "lucide-react";
import type { ProjectChat } from "./ProjectTabs";
import { api, errorText } from "../api";
import type { ProjectMission } from "../types";
import "./MissionControl.css";

const states = { assigned: "Awaiting first message", waiting: "Waiting", open: "Queued", starting: "Starting", active: "Working", review: "Needs integration", blocked: "Blocked", done: "Verified" };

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
      void save(() => api.swarmTool(projectId, "nb_swarm_claim", {
        action: "create_subtask", title: value("title"), verify_cmd: value("check"), revision: String(revision),
      }), form);
    } else {
      void save(() => api.setMission(projectId, action === "accept"
        ? { action, revision, proof: value("proof") }
        : { action, revision, vision: value("vision"), milestone: value("milestone"), acceptance: value("acceptance"), capacity: Number(value("capacity")) }));
    }
  };
  const ready = mission && mission.tasks.length > 0 && mission.done === mission.tasks.length;
  const next = mission?.tasks.find(t => ["blocked", "review", "open"].includes(t.stage));
  const available = mission && mission.used < mission.capacity;
  const working = chat.needsYou || chat.goal?.status === "active" || chat.goal?.status === "paused";
  const start = () => {
    if (!mission || working || chat.busy || mission.accepted) return;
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
  return (
    <section aria-label="Vision and tracker" className="nb-mission">
      <header><Target size={16} aria-hidden /><span>{chat.title}</span></header>
      {(error || loadError) && <p role="alert">{error || loadError} <button type="button" onClick={() => void reload()}>Reload</button></p>}
      {mission ? <>
        <h2>{mission.milestone}</h2>
        <p className="vision">{mission.vision}</p>
        <div className="criterion">
          <CheckCircle2 aria-hidden size={16} />
          <div><strong>Acceptance test</strong><p>{mission.acceptance}</p></div>
        </div>
        {!mission.accepted && <div className="launch">
          {working || chat.busy ?
            <button type="button" onClick={openChat}>Back to chat <ArrowUpRight size={14} /></button> :
            <button type="button" className="primary" disabled={saving} onClick={start}><Play size={14} /> Work on this</button>}
          <p>{working ? (chat.goal?.status === "paused" ? "Work is paused. Resume in chat." : "Follow the work or pause it in chat.")
            : chat.busy ? "The project chat is working." : "Start a goal in this chat. You can pause it at any time."}</p>
        </div>}
        <div className="numbers">
          <h3>Tracker</h3><span>{mission.done} of {mission.tasks.length} verified</span>
        </div>
        <progress aria-label="Tasks verified" value={mission.done} max={mission.tasks.length || 1} />
        {!mission.accepted && <p role="status" className="next">
          {next?.stage === "blocked" ? `Resolve the blocker on “${next.title}”.`
            : next?.stage === "review" ? `Review and integrate “${next.title}” before assigning more work.`
            : !available ? "All worker slots are in use."
            : next ? "Ready to start the next task."
            : ready ? "Run the acceptance test and record the result."
            : !mission.tasks.length ? "The project chat can turn this milestone into tasks. You can also add your own." : "Waiting for work in progress."}
        </p>}
        <div className="work">
          {mission.tasks.map(task => <details key={task.id}>
            <summary>{task.stage === "done" ? <CheckCircle2 size={16} className="done" /> : <Circle size={15} className={task.stage} />}
              <span>{task.title}</span><small className={task.stage}>{states[task.stage]}</small></summary>
            {task.waiting_for && <p>Waiting for {task.waiting_for.join(", ")}</p>}
            <p><strong>Check</strong> {task.verify_cmd}</p>
            {task.worker && <p>Assigned to <code>{task.worker}</code></p>}
            {task.stage === "open" && <button type="button" disabled={saving || !available} onClick={() => void save(() => chat.assign(task.title, task.id))}>
              Start worker
            </button>}
            {task.result && <p>{task.result}</p>}
            {task.commit_sha && <p><code>{task.commit_sha}</code> · {task.review}</p>}
            {["assigned", "review", "blocked"].includes(task.stage) &&
              <button type="button" disabled={saving} onClick={() => void save(() => api.swarmSetTask(projectId, task.id, "open"))}>Return to queue</button>}
          </details>)}
        </div>
        <p className="capacity">Milestone {mission.revision} · {mission.used} of {mission.capacity} slots in use</p>
        {mission.accepted ? <>
          <p className="done"><strong>Accepted</strong> {mission.accepted}</p>
          <details><summary>Start the next milestone</summary>{editor}</details>
        </> : <>
          <details className="add-task">
            <summary>Add a task</summary>
            <form onSubmit={submit("task")}>
              <Field saving={saving} label="Task" name="title" limit={180} />
              <Field saving={saving} label="How to verify it" name="check" limit={400} />
              <button disabled={saving}>Queue task</button>
            </form>
          </details>
          {ready && <form onSubmit={submit("accept")}>
            <Field saving={saving} label="Integrated test result" name="proof" />
            <button className="primary" disabled={saving}>Accept milestone</button>
          </form>}
        </>}
      </> : <>
        <h2>What should we build?</h2>
        <p className="vision">Keep the original vision here. The project chat will use it as work continues across sessions.</p>
        {editor}
      </>}
    </section>
  );
}
