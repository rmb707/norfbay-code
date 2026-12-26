import { Fragment, useEffect, useState, type ReactNode } from "react";
import { Loader2, Trash2 } from "lucide-react";
import { api, errorText } from "../api";
import { projectName } from "../modelLabels";
import type { Deletion, Project, ProjectFolder, Thread } from "../types";
import { ActionDialog, Code } from "./ActionDialog";
import { orLose } from "./LoseAnyway";
import { NO_PROJECT } from "../noProject";

const count = (n: number, one: string) => `${n.toLocaleString()} ${one}${n === 1 ? "" : "s"}`;

/** What deleting a thread or project takes away, and what is left of it elsewhere. `children` are more points of the list. */
function DeletionDetails({ of, id, children }: { of: "threads" | "projects"; id: string; children?: ReactNode }) {
  const [deletion, setDeletion] = useState<Deletion | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    api.deletion(of, id).then(setDeletion, (e) => setError(errorText(e)));
  }, [of, id]);

  if (error) return <p role="alert" className="text-[var(--danger)]">Could not check what this deletes: {error}</p>;
  // As high as the usual answer, so the buttons don't move when it comes.
  if (!deletion) return <p className="min-h-20 text-[var(--fg-muted)]">Checking what this deletes…</p>;
  const { contents, not_added, backups, kept_for_training } = deletion;
  const parts = [
    of === "projects" && count(contents.threads, "thread"),
    count(contents.messages, "message"),
    contents.automations > 0 && count(contents.automations, "automation"),
    contents.files > 0 && count(contents.files, "attached file"),
  ].filter(Boolean);
  return (
    <>
      <p data-deletion-contents={id} className="font-medium">
        This deletes {new Intl.ListFormat("en").format(parts as string[])}. You can't undo it.
      </p>
      <ul className="list-disc space-y-1 pl-4 text-[var(--fg-muted)]">
        {not_added > 0 && <li data-deletion-not-added={not_added}>What agents changed in {count(not_added, "file")} and you didn't add goes too.</li>}
        {children}
        {backups > 0 && <li>Backups on this computer keep a copy for up to 30 days.</li>}
        {kept_for_training && <li>Files saved for training a model may keep a copy.</li>}
        <li>Claude Code, Codex and other agents keep their own history.</li>
      </ul>
    </>
  );
}

/** The question before that. When it fails, it stays open and says why. */
function DeletionDialog({ title, name, action, ready = true, onDelete, onClose, children }: {
  title: string;
  name: string;
  /** The red button, with the attribute that names it. */
  action: { label: string; [attribute: `data-${string}`]: string };
  ready?: boolean;
  onDelete: () => Promise<void>;
  onClose: () => void;
  children: ReactNode;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const { label, ...named } = action;

  const remove = async () => {
    setBusy(true);
    setError("");
    try {
      await onDelete();
      onClose();
    } catch (e) {
      setError(errorText(e));
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title={title}
      icon={<Trash2 className="h-4 w-4 text-[var(--danger)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="button"
          {...named}
          disabled={busy || !ready}
          onClick={() => void remove()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {busy ? "Deleting…" : label}
        </button>
      }
    >
      <p className="break-words font-medium">{name}</p>
      <fieldset disabled={busy} className="min-w-0 space-y-3">{children}</fieldset>
      {error && <p role="alert" className="whitespace-pre-wrap break-words text-[var(--danger)]">{error}</p>}
    </ActionDialog>
  );
}

export function DeleteThreadDialog({ thread, onDelete, onClose }: { thread: Thread; onDelete: () => Promise<void>; onClose: () => void }) {
  const folder = thread.worktree_path;
  const stays = folder
    ? thread.project_id === NO_PROJECT ? <>Files that were made in it stay in <Code>{folder}</Code>.</> : <>Its worktree stays in <Code>{folder}</Code>.</>
    : thread.project_id !== NO_PROJECT && "The files in your project stay as they are.";
  return (
    <DeletionDialog title="Delete this thread?" name={thread.title} action={{ label: "Delete thread", "data-delete-thread-confirm": thread.id }} onDelete={onDelete} onClose={onClose}>
      <DeletionDetails of="threads" id={thread.id}>{stays && <li>{stays}</li>}</DeletionDetails>
    </DeletionDialog>
  );
}

/** Whether a project's folder is deleted along with it, and what is known about that folder. */
export function useFromDisk(project: Project) {
  const [chosen, setChosen] = useState(false);
  const [folder, setFolder] = useState<ProjectFolder | null>(null);
  const [error, setError] = useState("");
  useEffect(() => {
    api.projectFolder(project.id).then(setFolder, (e) => setError(errorText(e)));
  }, [project.id]);
  const stays = error ? `Could not check the folder: ${error}` : folder?.stays;
  // The answer can come after the choice.
  const fromDisk = chosen && !stays;
  return {
    fromDisk,
    ready: !fromDisk || !!folder,
    label: fromDisk ? "Delete project and folder" : "Remove project",
    question: <ProjectDeletion project={project} fromDisk={fromDisk} onChoose={setChosen} folder={folder} stays={stays} />,
  };
}

function ProjectDeletion({ project, fromDisk, onChoose, folder, stays }: {
  project: Project;
  fromDisk: boolean;
  onChoose: (fromDisk: boolean) => void;
  folder: ProjectFolder | null;
  /** Why the folder can't go. */
  stays?: string | null;
}) {
  const ways = [
    { also: false, name: "Remove from NB Code", note: "Its threads go. The folder stays on the disk." },
    { also: true, name: "Delete from the disk too", note: stays ?? <>Moves <Code>{folder?.folder ?? project.workspace_root}</Code> to the Trash.</> },
  ];
  return (
    <>
      <div role="radiogroup" aria-label="What to delete" className="space-y-1.5">
        {ways.map(({ also, name, note }) => {
          const off = also && !!stays;
          return (
            <label
              key={name}
              className={`flex items-start gap-2.5 rounded-xl border px-3 py-2 ${fromDisk === also ? "border-[var(--accent)]/60 bg-[var(--accent-soft)]" : "border-[var(--border)]"} ${off ? "" : "cursor-pointer hover:bg-[var(--surface-hover)]"}`}
            >
              <input
                type="radio"
                name={`delete-${project.id}`}
                data-delete-from-disk={also}
                checked={fromDisk === also}
                disabled={off}
                onChange={() => onChoose(also)}
                className="mt-0.5 shrink-0 accent-[var(--accent)]"
              />
              <span className="min-w-0">
                <span className={`block font-medium ${off ? "text-[var(--fg-muted)]" : ""}`}>{name}</span>
                <span className="block break-words text-[11.5px] leading-relaxed text-[var(--fg-muted)]">{note}</span>
              </span>
            </label>
          );
        })}
      </div>
      <DeletionDetails of="projects" id={project.id}>
        {!fromDisk ? <li>The project folder and its worktrees stay as they are.</li> : folder ? <LostWithFolder {...folder} /> : <li>Checking the folder…</li>}
      </DeletionDetails>
    </>
  );
}

const and = (parts: (string | false | null)[]) => new Intl.ListFormat("en").format(parts.filter((part) => !!part) as string[]);

/** The first few of them. */
function Some({ of }: { of: string[] }) {
  return <>{of.slice(0, 3).map((it, i) => <Fragment key={it}>{i > 0 && ", "}<Code>{it}</Code></Fragment>)}{of.length > 3 && ` and ${of.length - 3} more`}</>;
}

function LostWithFolder({ git, worktrees }: ProjectFolder) {
  const unsaved = git && and([
    !!git.changes && count(git.changes, "uncommitted change"),
    !!git.stashes && `${git.stashes} git stash${git.stashes === 1 ? "" : "es"}`,
    !!git.commits && `${count(git.commits, "commit")} not pushed anywhere`,
  ]);
  const unknown = git && [git.changes, git.stashes, git.commits].includes(null);
  return (
    <>
      {!git && <li className="text-[var(--danger)]">The folder isn't in Git, so this may be the only copy.</li>}
      {unsaved && <li data-only-here className="text-[var(--danger)]">Only in this folder: {unsaved}.</li>}
      {unknown && <li className="text-[var(--danger)]">Git did not answer, so there may be work that is only in this folder.</li>}
      {!!git?.ignored.length && <li data-ignored-here className="text-[var(--danger)]">Git leaves these out, so they may be nowhere else: <Some of={git.ignored} />.</li>}
      {!!git?.elsewhere.length && <li className="text-[var(--danger)]">Worktrees in other places stop working: <Some of={git.elsewhere} />.</li>}
      {worktrees > 0 && <li>{count(worktrees, "worktree")} of its threads {worktrees === 1 ? "goes" : "go"} to the Trash too.</li>}
      <li>The disk has the space back once you empty the Trash.</li>
    </>
  );
}

/** Deletes it and returns what to tell the person. */
export async function deleteProject(project: Project, fromDisk: boolean) {
  const { left } = await orLose((anyway) => api.deleteProject(project.id, fromDisk, anyway));
  const name = projectName(project.title);
  if (!fromDisk) return `${name} is deleted. Its folder stays on disk.`;
  return `${name} is deleted. Its folder is in the Trash.${left.length ? ` Still on the disk: ${left.join(", ")}` : ""}`;
}

export function DeleteProjectDialog({ project, onDelete, onClose }: { project: Project; onDelete: (fromDisk: boolean) => Promise<void>; onClose: () => void }) {
  const { fromDisk, ready, label, question } = useFromDisk(project);
  return (
    <DeletionDialog title="Delete this project?" name={projectName(project.title)} action={{ label, "data-delete-project-confirm": project.id }} ready={ready} onDelete={() => onDelete(fromDisk)} onClose={onClose}>
      {question}
    </DeletionDialog>
  );
}
