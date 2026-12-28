import { Globe, Loader2, Pencil, Play, RotateCcw, Square, Terminal } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { errorText } from "../api";
import { policyName } from "../components/ComposerDock";
import { chip, PRIMARY } from "../components/formStyles";
import { Modal } from "../components/Modal";
import { Tooltip } from "../components/Tooltip";
import { effortOption } from "../modelEfforts";
import { formatModelLabel } from "../modelLabels";
import {
  type ActionRun,
  describeRun,
  openAddress,
  type ProjectAction,
  projectActions,
  type ProjectSettings,
  RUN_COLOR,
  showOutput,
  startedHere,
  type ToOpen,
} from "./actions";
import { ActionsForm } from "./ActionsForm";
import { ProjectKeys } from "./ProjectKeys";
import { useActions } from "./useActions";
import { WhatItDoes } from "./WhatItDoes";

const ICON_BUTTON =
  "inline-flex h-8 w-8 items-center justify-center rounded-lg text-[var(--fg-subtle)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-40 touch:h-11 touch:w-11";
const HEADING = "px-1 text-[11px] font-semibold text-[var(--fg-subtle)]";

/** The commands of a project: run them, see how they went, change them. */
export function ProjectActions({ at, projectTitle, onUseSettings, onClose }: {
  at: ToOpen;
  projectTitle: string;
  onUseSettings: (projectId: string, settings: ProjectSettings) => Promise<unknown>;
  onClose: () => void;
}) {
  const { projectId, threadId } = at;
  const { list, error: loadError, load, setList } = useActions(projectId, threadId);
  const [asking, setAsking] = useState(at.action ?? "");
  const [busy, setBusy] = useState("");
  const [error, setError] = useState("");
  const [editing, setEditing] = useState(false);
  const leaveForm = useRef(() => {});

  const act = async (id: string, work: () => Promise<void>) => {
    setBusy(id);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
      load();
    } finally {
      setBusy("");
    }
  };
  const run = (action: ProjectAction, digest?: string) =>
    act(action.id, async () => {
      const { run } = await projectActions.run(projectId, threadId, action.id, action.run, digest);
      onClose();
      if (at.stay) return;
      startedHere.add(run.id);
      showOutput(run);
    });
  const stop = (run: ActionRun, id: string) =>
    act(id, async () => {
      await projectActions.stop(run.id);
      load();
    });

  if (editing && list) {
    return (
      <Modal title="Edit actions" onClose={() => leaveForm.current()} wide>
        <ActionsForm
          list={list}
          leaveRef={leaveForm}
          onLeave={() => setEditing(false)}
          onSave={async (actions, copy) => {
            setList(await projectActions.save(projectId, threadId, list.version, actions, copy));
            setEditing(false);
          }}
        />
      </Modal>
    );
  }

  const row = (action: ProjectAction) => (
    <ActionRow
      key={action.id}
      action={action}
      busy={busy === action.id}
      asking={asking === action.id}
      fromOutside={!!list?.from_outside}
      onRun={() => (action.agreed ? void run(action) : setAsking(action.id))}
      onAgree={() => void run(action, action.digest)}
      onCancel={() => setAsking("")}
      onStop={() => action.run && void stop(action.run, action.id)}
      onShow={() => {
        onClose();
        if (action.run) showOutput(action.run);
      }}
      onOpen={() => {
        onClose();
        if (action.run?.url) openAddress(action.run.url);
      }}
    />
  );
  const sources = [...new Set(list?.suggested.map((action) => action.from))].join(" and ");
  const nothing = list && !list.problem && list.actions.length === 0 && list.suggested.length === 0;
  return (
    <Modal title="Actions" onClose={onClose} wide>
      <div data-project-actions="true" className="space-y-3.5 text-xs">
        <div className="flex items-center justify-between gap-3">
          <p className="min-w-0 text-[var(--fg-muted)]">
            {list?.thread_id ? `In this thread's separate copy of ${projectTitle}` : `In the folder of ${projectTitle}`}
          </p>
          {list && !list.problem && !nothing && (
            <button type="button" onClick={() => setEditing(true)} className={`${chip(false)} inline-flex shrink-0 items-center gap-1.5`}>
              <Pencil aria-hidden className="h-3.5 w-3.5" /> Edit
            </button>
          )}
        </div>
        {(error || loadError) && <p role="alert" className="text-[var(--danger)]">{error || loadError}</p>}
        {!list && !loadError && <p role="status" className="py-6 text-center text-[var(--fg-subtle)]">Loading…</p>}
        {!list && loadError && <button type="button" onClick={load} className={PRIMARY}>Try again</button>}
        {list?.problem && (
          <div className="space-y-3 rounded-2xl border border-[var(--warning)]/40 bg-[var(--warning)]/10 px-3.5 py-3">
            <p role="alert" className="text-[12.5px] text-[var(--fg)] [overflow-wrap:anywhere]">{list.problem}</p>
            <p className="text-[var(--fg-muted)]">Nothing in it can run until it's corrected.</p>
            <button type="button" onClick={load} className={PRIMARY}>
              <RotateCcw aria-hidden className="h-3.5 w-3.5" /> Read it again
            </button>
          </div>
        )}
        {list?.suggests && (
          <div className="flex flex-wrap items-center justify-between gap-x-3 gap-y-2 rounded-xl bg-[var(--surface)] px-3 py-2 text-[var(--fg-muted)]">
            <p className="min-w-0 flex-1 basis-52">
              {list.file} suggests{" "}
              <span className="text-[var(--fg)]">
                {formatModelLabel(list.suggests.default_model)}, {effortOption(list.suggests.default_effort).label.toLowerCase()} effort,{" "}
                {policyName(list.suggests.autonomy_policy).toLowerCase()}
              </span>{" "}
              for new threads
            </p>
            <button
              type="button"
              disabled={busy === "settings"}
              onClick={() =>
                void act("settings", async () => {
                  await onUseSettings(projectId, list.suggests!);
                  load();
                })
              }
              className={`${chip(false)} shrink-0`}
            >
              Use them
            </button>
          </div>
        )}
        {nothing && (
          <div className="flex flex-col items-center gap-3 py-6 text-center">
            <p className="max-w-sm text-[var(--fg-muted)]">
              Name the commands you run often, such as the web server and the tests. You and your agents can then start them from
              here.
            </p>
            <button type="button" onClick={() => setEditing(true)} className={PRIMARY}>Add actions</button>
          </div>
        )}
        {list && list.actions.length > 0 && <ul className="space-y-2">{list.actions.map(row)}</ul>}
        {list && list.suggested.length > 0 && (
          <section aria-label="Found in this project" className="space-y-2">
            <h3 className={HEADING}>Found in {sources}</h3>
            <ul className="space-y-2">{list.suggested.map(row)}</ul>
            {!list.file && (
              <p className="px-1 leading-relaxed text-[var(--fg-muted)]">
                Save these in the project, and new separate copies set themselves up before an agent starts in them.{" "}
                <button type="button" onClick={() => setEditing(true)} className="font-medium text-[var(--accent)] hover:underline">
                  Save them
                </button>
              </p>
            )}
          </section>
        )}
        {list && <ProjectKeys projectId={projectId} fromOutside={list.from_outside} />}
        {list && list.elsewhere.length > 0 && (
          <section aria-label="Running in other places" className="space-y-1.5">
            <h3 className={HEADING}>Running in other places</h3>
            <ul className="space-y-1">
              {list.elsewhere.map((run) => (
                <li key={run.id} className="flex items-center gap-2 px-1">
                  <Dot run={run} />
                  <span className="min-w-0 flex-1 truncate">
                    <span className="font-medium text-[var(--fg)]">{run.name}</span>{" "}
                    <span className="text-[var(--fg-subtle)]">
                      {describeRun(run)}, {run.root.split("/").slice(-1)}
                    </span>
                  </span>
                  <button type="button" disabled={busy === run.id} onClick={() => void stop(run, run.id)} className={chip(false)}>
                    Stop
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}
      </div>
    </Modal>
  );
}

function Dot({ run }: { run: ActionRun | null }) {
  return (
    <span
      aria-hidden
      className={`h-1.5 w-1.5 shrink-0 rounded-full ${run?.status === "running" ? "motion-safe:animate-pulse" : ""}`}
      style={{ background: run ? RUN_COLOR[run.status] : "var(--border-strong)" }}
    />
  );
}

function ActionRow({
  action,
  busy,
  asking,
  fromOutside,
  onRun,
  onAgree,
  onCancel,
  onStop,
  onShow,
  onOpen,
}: {
  action: ProjectAction;
  busy: boolean;
  asking: boolean;
  fromOutside: boolean;
  onRun: () => void;
  onAgree: () => void;
  onCancel: () => void;
  onStop: () => void;
  onShow: () => void;
  onOpen: () => void;
}) {
  const { run, name } = action;
  const running = run?.status === "running";
  const agree = useRef<HTMLButtonElement>(null);
  useEffect(() => {
    if (asking) agree.current?.focus();
  }, [asking]);
  return (
    <li data-action={action.id} className="rounded-2xl border border-[var(--border)] bg-[var(--surface-elevated)]/60 px-3.5 py-2.5">
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1.5">
        <div className="min-w-0 flex-1 basis-52">
          <div className="flex items-center gap-2">
            <Dot run={run} />
            <span className="truncate text-[13px] font-medium text-[var(--fg)]">{name}</span>
            {run && <span role="status" className="shrink-0 tabular-nums text-[11px] text-[var(--fg-muted)]">{describeRun(run)}</span>}
          </div>
          <div title={action.command} className="mt-0.5 truncate pl-3.5 font-mono text-[11px] text-[var(--fg-subtle)]">
            {action.command}
          </div>
        </div>
        <div className="flex shrink-0 items-center gap-1">
          {run && run.status !== "waiting" && run.status !== "skipped" && (
            <Tooltip label="Show output">
              <button type="button" aria-label={`Show the output of ${name}`} onClick={onShow} className={ICON_BUTTON}>
                <Terminal className="h-3.5 w-3.5" />
              </button>
            </Tooltip>
          )}
          {running && (
            <button type="button" disabled={busy} aria-label={`Stop ${name}`} onClick={onStop} className={`${chip(false)} inline-flex items-center gap-1.5`}>
              {busy ? <Loader2 aria-hidden className="h-3.5 w-3.5 animate-spin" /> : <Square aria-hidden className="h-3 w-3" />} Stop
            </button>
          )}
          {running && run.url && (
            <button type="button" aria-label={`Open ${name}`} onClick={onOpen} className={PRIMARY}>
              <Globe aria-hidden className="h-3.5 w-3.5" /> Open
            </button>
          )}
          {!running && !asking && (
            <button type="button" disabled={busy} aria-label={`Run ${name}`} onClick={onRun} className={`${chip(true)} inline-flex items-center gap-1.5`}>
              {busy ? <Loader2 aria-hidden className="h-3.5 w-3.5 animate-spin" /> : <Play aria-hidden className="h-3.5 w-3.5" />} Run
            </button>
          )}
        </div>
      </div>
      {asking && !running && (
        <div role="group" aria-label={`Run ${name}?`} className="nb-reveal mt-2.5 space-y-2.5">
          <p className="text-[var(--fg-muted)]">
            {fromOutside
              ? "The files here didn't all come from you, and they can change what this does. So you're asked again for this copy."
              : "Check what it does. You're asked once, and again whenever this changes."}
          </p>
          <WhatItDoes {...action} />
          <div className="flex justify-end gap-2">
            <button type="button" data-escape onClick={onCancel} className={chip(false)}>Cancel</button>
            <button ref={agree} type="button" disabled={busy} onClick={onAgree} className={PRIMARY}>
              {busy ? "Starting…" : "Run it"}
            </button>
          </div>
        </div>
      )}
    </li>
  );
}
