import { useState, type FormEvent } from "react";
import { Target } from "lucide-react";
import { api, errorText } from "../api";
import type { ProjectMission } from "../types";
import "./MissionControl.css";

const states = { assigned: "Awaiting first message", waiting: "Waiting", open: "Queued", starting: "Starting", active: "Working", review: "Needs integration", blocked: "Blocked", done: "Verified" };

function Field({ name, label, initial, limit = 600 }: { name: string; label: string; initial?: string; limit?: number }) {
  return <label>{label}<textarea name={name} required maxLength={limit} rows={limit === 180 ? 1 : 2} defaultValue={initial} /></label>;
}

export function MissionControl({ projectId, mission, reload, assign, loadError }: {
  assign: (task: string, id: string) => Promise<void>; loadError: string | null;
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
  return (
    <section aria-label="Mission Control" className="nb-mission">
      <header><Target size={16} aria-hidden /><h3>Mission Control</h3>
        {mission && <span>Milestone {mission.revision}</span>}
      </header>
      {(error || loadError) && <p role="alert">{error || loadError} <button type="button" onClick={() => void reload()}>Reload</button></p>}
      {mission && <>
        <p className="vision">{mission.vision}</p>
        <h4>{mission.milestone}</h4>
        <p><strong>Acceptance test</strong> {mission.acceptance}</p>
        <div className="numbers">
          <span>{mission.done} of {mission.tasks.length} verified</span>
          <span>{mission.used} of {mission.capacity} slots in use</span>
        </div>
        <progress aria-label="Tasks verified" value={mission.done} max={mission.tasks.length || 1} />
        {!mission.accepted && <p role="status" className="next">
          {next?.stage === "blocked" ? `Resolve the blocker on “${next.title}”.`
            : next?.stage === "review" ? `Review and integrate “${next.title}” before assigning more work.`
            : !available ? "All slots are in use. Waiting for the current workers."
            : next ? `Ready to assign “${next.title}”.`
            : ready ? "Run the acceptance test and record the result."
            : !mission.tasks.length ? "Add the first task and its check." : "Waiting for work in progress."}
        </p>}
        <div className="work">
          {mission.tasks.map(task => <details key={task.id}>
            <summary><span className={task.stage}>{states[task.stage]}</span> {task.title}</summary>
            {task.waiting_for && <p>Waiting for {task.waiting_for.join(", ")}</p>}
            <p><strong>Check</strong> {task.verify_cmd}</p>
            {task.worker && <p>Assigned to <code>{task.worker}</code></p>}
            {task.stage === "open" && <button type="button" disabled={saving || !available} onClick={() => void save(() => assign(task.title, task.id))}>
              Start worker
            </button>}
            {task.result && <p>{task.result}</p>}
            {task.commit_sha && <p><code>{task.commit_sha}</code> · {task.review}</p>}
            {["assigned", "review", "blocked"].includes(task.stage) &&
              <button type="button" disabled={saving} onClick={() => void save(() => api.swarmSetTask(projectId, task.id, "open"))}>Return to queue</button>}
          </details>)}
        </div>
        {mission.accepted ? <p className="done"><strong>Accepted</strong> {mission.accepted}</p> : <>
          <details open={!mission.tasks.length}>
            <summary>Add a task</summary>
            <form onSubmit={submit("task")}>
              <Field label="Task" name="title" limit={180} />
              <Field label="How to verify it" name="check" limit={400} />
              <button disabled={saving}>Queue task</button>
            </form>
          </details>
          {ready && <form onSubmit={submit("accept")}>
            <Field label="Integrated test result" name="proof" />
            <button disabled={saving}>Accept milestone</button>
          </form>}
        </>}
      </>}
      {(!mission || mission.accepted) && <details>
        <summary>{mission ? "Start the next milestone" : "Set a project mission"}</summary>
        <form onSubmit={submit("start")}>
          <p>New agents must take a task. Their slots stay in use until review and integration. Existing chats keep their history.</p>
          <Field label="Project vision" name="vision" initial={mission?.vision} />
          <Field label="Current milestone" name="milestone" />
          <Field label="Acceptance test" name="acceptance" />
          <label>Worker slots<input type="number" name="capacity" min={1} max={16} required defaultValue={mission?.capacity ?? 4} /></label>
          <button disabled={saving}>Start milestone</button>
        </form>
      </details>}
    </section>
  );
}
