import { useEffect, useRef, useState } from "react";
import { CheckCircle2, EyeOff, GitBranch, LoaderCircle, Monitor, Network, X } from "lucide-react";
import { api, errorText } from "../api";
import { closeOnBack } from "../backButton";
import { cancelInnermost } from "../hooks/useModalDialog";
import type { Machine } from "../machines";
import { projectName } from "../modelLabels";
import type { Project } from "../types";
import { deleteProject, useFromDisk } from "./DeleteForGood";
import { Tooltip } from "./Tooltip";

interface CheckoutDetails {
  project_id: string;
  host: string;
  workspace_root: string;
  git_remote: string | null;
  branch: string | null;
  dirty_files: number | null;
  last_commit_ago: string | null;
}

export interface WorkspaceFingerprint extends CheckoutDetails {
  title: string;
  clean_title: string;
  canonical_key: string;
  canonical_slug: string;
  is_worktree_or_temp: boolean;
  exists_on_disk: boolean;
  pinned: boolean;
  master_enabled: boolean;
  thread_count: number;
  primary_score: number;
  reason_flags: string[];
}

export interface ProjectCheckout extends CheckoutDetails {
  id: string;
  role: string;
  last_seen_at: string;
}

export interface DuplicateCluster {
  canonical_key: string;
  /** Every member is a copy of one git repository, not just a folder with the same name. */
  same_repository: boolean;
  suggested_title: string;
  recommended_primary_id: string;
  members: WorkspaceFingerprint[];
  linked_cluster_hosts: ProjectCheckout[];
}

export interface OrganizerReport {
  total_projects: number;
  unique_canonical_projects: number;
  duplicate_clusters: DuplicateCluster[];
  duplicate_entries_count: number;
  sprawl_paths: WorkspaceFingerprint[];
  cluster_checkouts: ProjectCheckout[];
  health_score: number;
}

export interface ConsolidateRequest {
  primary_project_id?: string;
  duplicate_project_ids?: string[];
  clean_title?: string;
  all?: boolean;
}

export interface ConsolidateResponse {
  results: {
    primary_project_id: string;
    merged_project_ids: string[];
    threads_moved: number;
    messages_moved: number;
    checkouts_linked: number;
  }[];
}

export interface ClusterScanResponse {
  hosts_probed: string[];
  hosts_reachable: string[];
  repos_discovered: number;
  matched_to_projects: number;
  checkouts: ProjectCheckout[];
}

export interface WorkspaceOrganizerProps {
  machines: Machine[];
  onChanged: () => Promise<void>;
  onNotify: (msg: string) => void;
  onClose: () => void;
}

const button = "inline-flex items-center justify-center gap-1.5 rounded-lg px-3 py-2 font-medium disabled:opacity-50 enabled:active:opacity-75";
const secondary = button + " border border-[var(--border-strong)] hover:bg-[var(--surface-hover)]";
const primary = button + " bg-[var(--accent)] text-[var(--accent-fg)] hover:brightness-110";
const card = "overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]";
const row = "flex flex-wrap items-center gap-3 border-t border-[var(--border)] px-4 py-3 hover:bg-[var(--surface-hover)]";
const pill = "inline-flex max-w-full items-center gap-1 rounded-md bg-[var(--surface-hover)] px-2 py-1 text-[11px]";
const disclosure = "Threads, notes and automations move to the main folder and continue there. The other projects leave the list. No files are touched. This can't be undone.";
const FLAGS: Record<string, string> = {
  "missing-on-disk": "Folder is gone",
  "git-worktree": "Worktree",
  "worktree-dir": "Worktree",
  "coordination-copy": "Working copy",
  "temp-or-backup": "Temporary or backup",
};
const HOSTS: Record<string, string> = { mac: "This computer", windows: "A Windows computer" };

async function request<T = void>(path: string, body?: object, signal?: AbortSignal): Promise<T> {
  const response = await fetch("/api/" + path, {
    method: body ? "POST" : "GET",
    headers: body ? { "Content-Type": "application/json" } : undefined,
    body: JSON.stringify(body),
    signal,
  });
  if (!response.ok) {
    const data = await response.json().catch(() => null);
    const detail = data?.error ?? data?.message ?? data?.detail;
    throw new Error(typeof detail === "string" ? detail : `Request failed (HTTP ${response.status})`);
  }
  return response.json();
}

async function scan(signal?: AbortSignal) {
  const report = await request<OrganizerReport>("organizer/scan", undefined, signal);
  if (![report?.duplicate_clusters, report?.sprawl_paths, report?.cluster_checkouts].every(Array.isArray)
    || !Number.isFinite(report.health_score)) throw new Error("The list of projects could not be read. Close this and try again.");
  return report;
}

function remoteName(remote: string) {
  return remote.replace(/^\w+:\/\/[^/]*@/, "").split(/[?#]/)[0];
}

const count = (n: number, noun: string) => `${n.toLocaleString()} ${noun}${n === 1 ? "" : "s"}`;

function CopyDetails({ copy }: { copy: WorkspaceFingerprint | ProjectCheckout }) {
  const member = "reason_flags" in copy ? copy : null;
  const warnings = new Set(member?.reason_flags.map(flag => FLAGS[flag] ?? flag));
  return (
    <div className="min-w-0 flex-[1_1_16rem] space-y-1.5">
      <div className="flex flex-wrap items-center gap-2">
        <span className={pill}><Monitor size={12} />{HOSTS[copy.host] ?? copy.host}</span>
        {member && <strong className="break-all font-medium">{member.title}</strong>}
        {Array.from(warnings, flag => (
          <span key={flag} className={pill + " break-all text-[var(--warning)]"}>{flag}</span>
        ))}
      </div>
      <div className="break-all font-mono text-[11px] text-[var(--fg-muted)]">{copy.workspace_root}</div>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[11px] text-[var(--fg-muted)]">
        {copy.branch ? <span className="flex min-w-0 items-center gap-1 break-all"><GitBranch size={12} />{copy.branch}</span>
          : member?.exists_on_disk && <span>{member.canonical_key.startsWith("slug:") ? "No git repository" : "No commits yet"}</span>}
        {!!copy.dirty_files && <span className="text-[var(--warning)]">{count(copy.dirty_files, "uncommitted change")}</span>}
        {member && <span>{count(member.thread_count, "thread")}</span>}
        {copy.last_commit_ago && <span>Last commit {copy.last_commit_ago}</span>}
      </div>
    </div>
  );
}

function DeleteHidden({ project, onCancel, onDelete }: { project: Project; onCancel: () => void; onDelete: (fromDisk: boolean) => void }) {
  const { fromDisk, ready, label, question } = useFromDisk(project);
  return (
    <div className="flex basis-full flex-wrap items-end justify-end gap-2 rounded-xl border border-[var(--border-strong)] p-3">
      <div className="min-w-0 flex-[1_1_100%] space-y-2">{question}</div>
      <button className={secondary} data-escape onClick={onCancel}>Cancel</button>
      <button className={button + " bg-[var(--danger)] text-[var(--danger-fg)]"} data-delete-project-confirm={project.id} disabled={!ready}
        onClick={() => onDelete(fromDisk)}>{label}</button>
    </div>
  );
}

function ClusterCard({ cluster, merge }: {
  cluster: DuplicateCluster;
  merge: (body: ConsolidateRequest) => void;
}) {
  const [title, setTitle] = useState(cluster.suggested_title);
  const [choice, select] = useState<string>();
  const [asking, setAsking] = useState(false);
  const ids = cluster.members.map(m => m.project_id);
  const selected = choice && ids.includes(choice) ? choice : cluster.recommended_primary_id;
  const remote = cluster.members.find(m => m.project_id === selected)?.git_remote
    || cluster.members.find(m => m.git_remote)?.git_remote;
  return (
    <section className={card}>
      <div className="flex flex-wrap items-center gap-2 px-4 py-3">
        <input aria-label={`Name for ${cluster.suggested_title}`} value={title}
          onChange={event => setTitle(event.target.value)}
          className="min-w-0 flex-[1_1_12rem] rounded-md border border-[var(--border-strong)] bg-[var(--surface)] px-2 py-1.5 text-sm font-semibold" />
        {remote && <span className={pill + " font-mono text-[var(--fg-muted)]"}><span className="truncate">{remoteName(remote)}</span></span>}
        {!cluster.same_repository &&
          <p className="w-full text-[var(--warning)]">These only share a name. Merge them if you know they are the same project.</p>}
      </div>
      {cluster.members.map(member => (
        <label key={member.project_id} className={row + " cursor-pointer has-checked:bg-[var(--accent-soft)]"}>
          <input type="radio" name={cluster.canonical_key} checked={selected === member.project_id}
            aria-label={`Main folder: ${member.workspace_root} on ${member.host}`}
            className="size-4 accent-[var(--accent)]" onChange={() => select(member.project_id)} />
          <CopyDetails copy={member} />
          <span className="flex flex-wrap items-center gap-2">
            {member.project_id === cluster.recommended_primary_id &&
              <span className={pill + " text-[var(--success)]"}>Recommended</span>}
            {member.project_id === selected && <strong className="font-medium">Main</strong>}
          </span>
        </label>
      ))}
      <div className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--border)] px-4 py-3">
        <span className="flex-[1_1_14rem] text-[11px] text-[var(--fg-muted)]">{disclosure}</span>
        <button className={primary} disabled={!title.trim()} onBlur={() => setAsking(false)}
          onClick={() => asking ? merge({
            primary_project_id: selected,
            duplicate_project_ids: ids.filter(id => id !== selected),
            clean_title: title.trim(),
          }) : setAsking(true)}>{asking ? "Yes, merge them" : `Merge ${ids.length} projects`}</button>
      </div>
    </section>
  );
}

function ClusterMap({ report, promote }: {
  report: OrganizerReport;
  promote: (copy: ProjectCheckout) => void;
}) {
  const canonical = new Map<string, DuplicateCluster>();
  for (const group of report.duplicate_clusters) {
    for (const member of [...group.members, ...group.linked_cluster_hosts]) {
      canonical.set(member.project_id, group);
    }
  }
  const groups = new Map<string, ProjectCheckout[]>();
  for (const copy of report.cluster_checkouts) {
    const key = canonical.get(copy.project_id)?.canonical_key ?? copy.project_id;
    const group = groups.get(key) ?? [];
    group.push(copy);
    groups.set(key, group);
  }
  if (!groups.size) return <p className="py-10 text-center text-[var(--fg-muted)]">No other copies are known.</p>;
  return Array.from(groups, ([key, copies]) => {
    const first = copies[0];
    const remote = copies.find(copy => copy.git_remote)?.git_remote;
    const title = canonical.get(first.project_id)?.suggested_title
      || (remote && remoteName(remote).split(/[/:]/).pop()?.replace(/\.git$/, ""))
      || first.workspace_root.split(/[\\/]/).filter(Boolean).pop() || key;
    return (
      <section key={key} className={card}>
        <h3 className="break-all px-4 py-3 text-sm font-semibold">{title}</h3>
        {copies.map(copy => (
          <div key={copy.id} className={row}>
            <CopyDetails copy={copy} />
            {copy.role === "primary" ? <span className="text-[var(--success)]">Main</span>
              : /^(mac|macos|local|localhost)$/i.test(copy.host) && copy.workspace_root.startsWith("/") &&
                <button className={secondary} onClick={() => promote(copy)}>Make main</button>}
          </div>
        ))}
      </section>
    );
  });
}

export function WorkspaceOrganizer({ machines, onChanged, onNotify, onClose }: WorkspaceOrganizerProps) {
  const dialog = useRef<HTMLDialogElement>(null);
  const [report, setReport] = useState<OrganizerReport>();
  const [hidden, setHidden] = useState<Project[]>([]);
  const [busy, setBusy] = useState("Looking through your projects…");
  const [error, setError] = useState("");
  const [view, setView] = useState<"duplicates" | "hidden" | "copies">("duplicates");
  const [confirmAll, setConfirmAll] = useState(false);
  const [deleting, setDeleting] = useState("");
  // The daemon looks with a PowerShell script.
  const canScan = machines.some(m => !m.isLocal && m.online && m.os === "Windows");
  const sure = report?.duplicate_clusters.filter(cluster => cluster.same_repository) ?? [];

  async function refresh(signal?: AbortSignal) {
    try {
      const [next, { projects }] = await Promise.all([scan(signal), api.hiddenProjects()]);
      if (!signal?.aborted) {
        setReport(next);
        setHidden(projects);
      }
    } catch (cause) {
      if (!signal?.aborted) {
        setReport(undefined);
        setError(errorText(cause));
      }
    } finally {
      if (!signal?.aborted) setBusy("");
    }
  }

  useEffect(() => {
    const modal = dialog.current!;
    const controller = new AbortController();
    modal.showModal();
    modal.focus();
    void refresh(controller.signal);
    const closed = closeOnBack(onClose);
    return () => {
      closed();
      controller.abort();
      modal.close();
    };
  }, []);

  async function run(label: string, action: () => Promise<string>) {
    if (busy) return;
    setBusy(label);
    setError("");
    setConfirmAll(false);
    setDeleting("");
    try {
      const message = await action();
      onNotify(message);
      try {
        await onChanged();
      } catch {
        setError("The change is saved, but the sidebar could not be refreshed. Reload to see it.");
      }
    } catch (cause) {
      setError(errorText(cause));
    } finally {
      await refresh();
    }
  }

  function merge(body: ConsolidateRequest) {
    void run("Merging…", async () => {
      const { results } = await request<ConsolidateResponse>("organizer/consolidate", body);
      const moved = results.reduce((sum, result) => sum + result.threads_moved, 0);
      return `${count(results.length, "group")} merged, ${count(moved, "thread")} moved`;
    });
  }

  function scanComputers() {
    void run("Checking your computers…", async () => {
      const result = await request<ClusterScanResponse>("organizer/cluster-scan", {});
      if (!result.hosts_probed.length) return "None of your computers is set up for this";
      return `${result.hosts_reachable.length} of ${count(result.hosts_probed.length, "computer")} answered, ${count(result.matched_to_projects, "matching folder")}`;
    });
  }

  return (
    <dialog ref={dialog} tabIndex={-1} aria-labelledby="organizer-title"
      onCancel={event => { event.preventDefault(); if (!cancelInnermost(dialog.current)) onClose(); }}
      onKeyDown={event => event.stopPropagation()}
      className="m-auto w-[min(54rem,95vw)] max-w-none overflow-hidden outline-none rounded-[20px] border border-[var(--border-strong)] bg-[var(--surface)] text-xs text-[var(--fg)] shadow-[var(--shadow-popover)]">
      <div className="flex max-h-[88dvh] flex-col overflow-auto">
        <header className="flex flex-wrap items-center gap-3 border-b border-[var(--border)] px-5 py-3.5">
          <h2 id="organizer-title" className="mr-auto text-[14px] font-semibold tracking-[-0.01em]">Organize projects</h2>
          <span role="status" className="flex items-center gap-2 text-[var(--fg-muted)]">
            {busy && <LoaderCircle size={14} className="motion-safe:animate-spin" />}{busy}
          </span>
          <Tooltip label="Close" side="bottom">
            <button type="button" className="inline-flex items-center justify-center rounded-lg p-1.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]" onClick={onClose}><X size={16} /></button>
          </Tooltip>
        </header>
        <fieldset disabled={!!busy} className="flex min-h-0 min-w-0 flex-1 flex-col">
          <div className="flex flex-wrap items-center gap-3 px-5 py-4">
            {report && <p className="mr-auto text-[13px] tabular-nums">
              <span className="font-semibold">{count(report.total_projects, "project")}</span>
              {report.duplicate_entries_count > 0 && <span className="text-[var(--fg-muted)]"> · {count(report.duplicate_entries_count, "duplicate")}</span>}
            </p>}
            {sure.length > 0 && !confirmAll &&
              <button className={secondary} onClick={() => setConfirmAll(true)}>Merge all repository copies</button>}
          </div>
          {confirmAll && <div className="mx-5 mb-3 flex flex-wrap items-center gap-2 rounded-xl bg-[var(--accent-soft)] p-3">
            <p className="flex-[1_1_18rem]">Merge {count(sure.length, "group")} with the names and main folders suggested below? Only copies of the same repository are merged. {disclosure}</p>
            <button className={secondary} data-escape autoFocus onClick={() => setConfirmAll(false)}>Cancel</button>
            <button className={primary} onClick={() => merge({ all: true })}>Merge {count(sure.length, "group")}</button>
          </div>}
          {error && <div role="alert" className="flex items-center justify-between gap-2 px-5 pb-3 text-[var(--danger)]">
            <span className="break-all">{error}</span>
            {!report && <button className={secondary} onClick={() => {
              setError("");
              setBusy("Looking through your projects…");
              void refresh();
            }}>Retry</button>}
          </div>}
          <div role="group" aria-label="View" className="mx-5 mb-4 grid grid-cols-3 gap-0.5 rounded-xl bg-[var(--bg)]/70 p-1">
            {([["duplicates", "Duplicates"], ["hidden", hidden.length ? `Hidden · ${hidden.length}` : "Hidden"], ["copies", "All copies"]] as const).map(([id, label]) => (
              <button key={id} data-organizer-view={id} aria-pressed={view === id} onClick={() => setView(id)}
                className="inline-flex items-center justify-center rounded-[9px] px-3 py-1.5 text-[12px] font-medium text-[var(--fg-muted)] transition hover:text-[var(--fg)] aria-pressed:bg-[var(--surface-elevated)] aria-pressed:text-[var(--fg)] aria-pressed:shadow-[0_1px_2px_rgba(0,0,0,0.28)]">{label}</button>
            ))}
          </div>
          {report && <div className="min-h-36 flex-auto space-y-3 overflow-y-auto border-t border-[var(--border)] bg-[var(--bg)]/55 p-5">
            <div hidden={view !== "duplicates"} className="space-y-3">
              {!report.duplicate_clusters.length && <div className="flex flex-col items-center justify-center gap-2 py-8 text-center">
                <div className="flex h-10 w-10 items-center justify-center rounded-full bg-[var(--success)]/12 text-[var(--success)]">
                  <CheckCircle2 size={20} />
                </div>
                <div className="text-[13px] font-medium text-[var(--fg)]">No duplicates</div>
                <p className="text-[11.5px] text-[var(--fg-subtle)]">Every folder belongs to one project.</p>
              </div>}
              {report.duplicate_clusters.map(cluster => (
                <ClusterCard key={cluster.canonical_key} cluster={cluster} merge={merge} />
              ))}
              {report.sprawl_paths.length > 0 && <details className={card}>
                <summary className="cursor-pointer px-4 py-3 font-medium">Worktrees, temporary copies and missing folders · {report.sprawl_paths.length}</summary>
                {report.sprawl_paths.map(copy => (
                  <div className={row} key={copy.project_id}>
                    <CopyDetails copy={copy} />
                    <button className={secondary}
                      onClick={() => run("Hiding the project…", async () => {
                        await api.hideProject(copy.project_id, true);
                        return `${copy.title} is hidden. Its files stay on disk.`;
                      })}>Hide</button>
                  </div>
                ))}
              </details>}
            </div>
            {view === "hidden" && (hidden.length > 0 ? <div className={card}>
              {hidden.map(project => (
                <div key={project.id} className={row + " first:border-t-0"}>
                  <div className="min-w-0 flex-[1_1_16rem]">
                    <div className="break-all font-medium">{projectName(project.title)}</div>
                    <div className="mt-0.5 break-all font-mono text-[11px] text-[var(--fg-muted)]">{project.workspace_root}</div>
                  </div>
                  <button className={secondary} data-show-project={project.id}
                    onClick={() => run("Showing the project…", async () => {
                      await api.hideProject(project.id, false);
                      return `${projectName(project.title)} is back in the sidebar`;
                    })}>Show again</button>
                  <button className={secondary} data-delete-project={project.id} aria-expanded={deleting === project.id}
                    onClick={() => setDeleting(project.id)}>Delete…</button>
                  {deleting === project.id && <DeleteHidden project={project} onCancel={() => setDeleting("")}
                    onDelete={(fromDisk) => run("Deleting the project…", () => deleteProject(project, fromDisk))} />}
                </div>
              ))}
            </div> : <div className="flex flex-col items-center gap-2 py-8 text-center">
              <EyeOff size={20} className="text-[var(--fg-subtle)]" />
              <div className="text-[13px] font-medium">No hidden projects</div>
              <p className="text-[11.5px] text-[var(--fg-subtle)]">A project you hide keeps its threads and waits here.</p>
            </div>)}
            {view === "copies" && canScan && <div className="flex flex-wrap items-center gap-3">
              <p className="flex-[1_1_16rem] text-[var(--fg-muted)]">Looks for the same projects on your other Windows computers, over SSH.</p>
              <button className={secondary} onClick={scanComputers}><Network size={14} />Check my computers</button>
            </div>}
            {view === "copies" && <ClusterMap report={report} promote={copy => run("Changing the main folder…", async () => {
              await request("organizer/promote", { project_id: copy.project_id, workspace_root: copy.workspace_root });
              return "Main folder changed";
            })} />}
          </div>}
        </fieldset>
      </div>
    </dialog>
  );
}
