import { useEffect, useRef, useState, type ReactNode } from "react";
import { FolderOpen, FolderPlus, GitBranch, Laptop, Loader2, Monitor, X } from "lucide-react";
import { api, errorText } from "../api";
import { useModalDialog } from "../hooks/useModalDialog";
import { threadMachines, type Machine } from "../machines";
import type { FsListPayload, Project, Thread, WorkspaceProfile } from "../types";
import { FolderList } from "./FolderList";
import { ProfileIcon } from "./ProfilesSettingsSection";
import { SandboxOffer, useSandboxOffer } from "./SandboxOffer";
import { Toggle } from "./Toggle";
import { Tooltip } from "./Tooltip";

export type NewProjectMode = "create" | "open" | "clone";

const MODES = [
  { id: "create", label: "New folder", title: "Start a new project", Icon: FolderPlus, submit: "Create project", busy: "Creating…" },
  { id: "open", label: "Existing folder", title: "Open a folder as a project", Icon: FolderOpen, submit: "Open project", busy: "Opening…" },
  { id: "clone", label: "Clone", title: "Clone a repository", Icon: GitBranch, submit: "Clone project", busy: "Cloning…" },
] as const;

/** Where people keep their projects. The ones that exist are offered. */
const COMMON_FOLDERS = ["Developer", "Projects", "projects", "Code", "code", "dev", "src", "workspace", "Documents"];

const HERE: Machine = { id: "mac", label: "This computer", os: "", online: true, isLocal: true };
const isWindows = (machine: Machine) => /^win/i.test(machine.os);

function folderName(raw: string): string {
  return raw
    .trim()
    .toLowerCase()
    .replace(/[^\p{L}\p{N}._-]+/gu, "-")
    .replace(/^-+|-+$/g, "");
}

function joinPath(parent: string, child: string, separator: string): string {
  return `${parent.trim().replace(/[\\/]+$/, "")}${separator}${child}`;
}

const lastPart = (path: string) => path.replace(/[\\/]+$/, "").split(/[\\/:]/).pop() ?? "";

const FIELD =
  "w-full min-w-0 rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 text-[13px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--accent)] focus:outline-none";
const CHOICE = "inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1 text-[11.5px] font-medium transition";
const CHOICE_ON = "border-[var(--accent)]/50 bg-[var(--accent-soft)] text-[var(--fg)]";
const CHOICE_OFF = "border-[var(--border)] text-[var(--fg-muted)] hover:border-[var(--border-strong)] hover:text-[var(--fg)]";

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="block space-y-1">
      <span className="text-[11.5px] font-medium text-[var(--fg-muted)]">{label}</span>
      {children}
    </label>
  );
}

export function CreateProjectModal({
  initialMode,
  thread,
  profiles,
  activeProfileId,
  onCreated,
  onNotify,
  onClose,
}: {
  initialMode: NewProjectMode;
  /** A thread without a project that is to become this one. */
  thread?: Thread | null;
  profiles: WorkspaceProfile[];
  activeProfileId: string | null;
  onCreated: (project: Project) => Promise<void> | void;
  onNotify: (msg: string) => void;
  onClose: () => void;
}) {
  const [mode, setMode] = useState<NewProjectMode>(initialMode);
  const [machines, setMachines] = useState<Machine[]>([HERE]);
  const [machineId, setMachineId] = useState(HERE.id);
  const [title, setTitle] = useState(thread?.title ?? "");
  const [url, setUrl] = useState("");
  const [parent, setParent] = useState("~/Developer");
  const [places, setPlaces] = useState<string[]>([]);
  const [folder, setFolder] = useState("");
  const [path, setPath] = useState("");
  /** Where browsing starts, and the folders that hold projects rather than being one. */
  const [start, setStart] = useState("");
  const [containers, setContainers] = useState<string[]>([]);
  const [listing, setListing] = useState<FsListPayload | null>(null);
  const [listError, setListError] = useState("");
  const [initGit, setInitGit] = useState(true);
  const [withMaster, setWithMaster] = useState(true);
  const [profileId, setProfileId] = useState(activeProfileId);
  const sandbox = useSandboxOffer();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = useRef<AbortController>(null);
  const dialogRef = useModalDialog({ onClose });

  // Git runs here, so a clone always lands on this computer.
  const machine = (mode !== "clone" && machines.find((m) => m.id === machineId)) || machines[0];
  const text = MODES.find(({ id }) => id === mode)!;
  const newFolder = folder.trim() || (mode === "clone" ? lastPart(url.trim().replace(/\.git\/?$/, "")) : folderName(title));
  // A folder's name can end in a space.
  const target = mode === "open" ? path.trim() && path : newFolder && joinPath(parent, newFolder, isWindows(machine) ? "\\" : "/");
  const shownFolder = path.trim() ? path : start;
  // Git in a home folder would track everything the user has.
  const offerGit = mode === "create" || (mode === "open" && listing?.is_git === false && !containers.includes(listing.path));
  const ready = mode === "clone" ? Boolean(url.trim() && target) : mode === "create" ? Boolean(title.trim() && target) : Boolean(target);

  // Closing the dialog stops a clone, and the daemon removes what it had so far.
  useEffect(() => () => request.current?.abort(), []);

  useEffect(() => {
    // The files of a thread are on this computer, so its project is too.
    if (thread) return;
    api
      .tailscaleStatus(false)
      .then((status) => setMachines(threadMachines(status).filter((m) => m.online)))
      .catch(() => {});
    api
      .listDir("~")
      .then((home) => {
        const holders = COMMON_FOLDERS.flatMap((name) => home.dirs.filter((dir) => dir.name === name));
        const found = holders.map((dir) => `~/${dir.name}`);
        setPlaces(found);
        if (found[0]) setParent(found[0]);
        setStart(holders[0]?.path ?? home.path);
        setContainers([home.path, ...holders.map((dir) => dir.path)]);
      })
      .catch(() => {});
  }, []);

  useEffect(() => {
    setListing(null);
    setListError("");
    if (mode !== "open" || !machine.isLocal || !shownFolder) return;
    let stale = false;
    const timer = window.setTimeout(() => {
      api
        .listDir(shownFolder)
        .then((res) => !stale && setListing(res))
        .catch((e) => !stale && setListError(errorText(e)));
    }, 150);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [mode, shownFolder, machine.isLocal]);

  const chooseMachine = (next: Machine) => {
    setMachineId(next.id);
    setParent(isWindows(next) ? "C:\\dev" : next.isLocal ? places[0] ?? "~/Developer" : "~/dev");
    setPath("");
    setError("");
  };

  const submit = async () => {
    if (busy || !ready) return;
    setError("");
    setBusy(true);
    request.current = new AbortController();
    try {
      const res = await api.createProject(
        {
          title: title.trim() || lastPart(target),
          workspace_root: target,
          master_enabled: withMaster,
          pinned: true,
          profile_id: profileId,
          sandbox_mode: machine.isLocal ? sandbox.chosen : undefined,
          create_dir: mode === "create",
          init_git: offerGit && initGit,
          clone_url: mode === "clone" ? url.trim() : undefined,
          target_host: machine.id,
        },
        request.current.signal,
      );
      const name = res.project.title;
      onNotify(
        res.git_error ? `${name} was added without Git: ${res.git_error}`
        : res.existing ? `${name} was already a project. It is open again with its own settings.`
        : `${name} was added`,
      );
      await onCreated(res.project);
      onClose();
    } catch (e) {
      if (!request.current?.signal.aborted) setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div className="nb-overlay flex items-center justify-center p-4 touch:p-2" onMouseDown={(e) => e.target === e.currentTarget && !busy && onClose()}>
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label="Add a project"
        data-create-project-modal="true"
        tabIndex={-1}
        className="nb-pop nb-glass-popover flex max-h-full w-full max-w-[520px] flex-col overflow-hidden rounded-[20px] text-xs text-[var(--fg)] focus:outline-none"
      >
        <div className="flex shrink-0 items-center justify-between gap-2 px-5 pb-3 pt-4">
          <h2 className="text-[14px] font-semibold tracking-[-0.01em]">{thread ? "Turn this thread into a project" : text.title}</h2>
          <Tooltip label="Close" side="bottom">
            <button type="button" onClick={onClose} className="inline-flex items-center justify-center rounded-lg p-1.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
              <X className="h-4 w-4" />
            </button>
          </Tooltip>
        </div>

        <form
          onSubmit={(e) => {
            e.preventDefault();
            void submit();
          }}
          className="flex min-h-0 flex-1 flex-col"
        >
          {/* Browsers don't scroll a fieldset that is a flex item. */}
          <div className="min-h-0 flex-1 overflow-y-auto px-5 pb-4">
          <fieldset disabled={busy} className="space-y-4 disabled:opacity-70">
            {thread && (
              <p className="text-[12px] leading-relaxed text-[var(--fg-muted)]">
                The conversation moves there, with the files that were made in it.
              </p>
            )}
            <div role="group" aria-label="Kind of project" className="nb-segmented-glass grid grid-cols-3 gap-0.5 rounded-xl p-1">
              {MODES.map(({ id, label, Icon }) => (
                <button
                  key={id}
                  type="button"
                  data-project-mode={id}
                  aria-pressed={mode === id}
                  onClick={() => {
                    setMode(id);
                    setError("");
                  }}
                  className={`inline-flex items-center justify-center gap-1.5 rounded-[9px] py-1.5 text-[12px] font-medium transition ${
                    mode === id ? "nb-segmented-pill-active text-[var(--fg)]" : "text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  <Icon className="h-3.5 w-3.5 max-sm:hidden" />
                  {label}
                </button>
              ))}
            </div>

            {machines.length > 1 && mode !== "clone" && (
              <div role="group" aria-label="Computer" className="flex flex-wrap gap-1.5">
                {machines.map((m) => (
                  <button key={m.id} type="button" aria-pressed={m.id === machine.id} onClick={() => chooseMachine(m)} className={`${CHOICE} ${m.id === machine.id ? CHOICE_ON : CHOICE_OFF}`}>
                    {m.isLocal ? <Laptop className="h-3 w-3" /> : <Monitor className="h-3 w-3" />}
                    {m.label}
                  </button>
                ))}
              </div>
            )}

            {mode === "create" && (
              <Field label="Project name">
                <input autoFocus data-create-project-title="true" value={title} onChange={(e) => setTitle(e.target.value)} placeholder="My app" className={FIELD} />
              </Field>
            )}
            {mode === "clone" && (
              <Field label="Repository address">
                <input
                  autoFocus
                  data-clone-url="true"
                  value={url}
                  onChange={(e) => setUrl(e.target.value)}
                  autoCapitalize="off"
                  autoCorrect="off"
                  spellCheck={false}
                  placeholder="https://github.com/name/repository"
                  className={`${FIELD} font-mono text-[12px]`}
                />
              </Field>
            )}

            {mode === "open" ? (
              <>
                <Field label="Folder">
                  <input
                    autoFocus
                    data-open-folder-path="true"
                    value={path}
                    onChange={(e) => setPath(e.target.value)}
                    autoCapitalize="off"
                    autoCorrect="off"
                    spellCheck={false}
                    placeholder={isWindows(machine) ? "C:\\dev\\my-app" : machine.isLocal ? "Pick a folder below, or type its path" : "~/dev/my-app"}
                    className={`${FIELD} font-mono text-[12px]`}
                  />
                </Field>
                {machine.isLocal && shownFolder && (
                  <FolderList listing={listing} error={listError} onPick={setPath} />
                )}
              </>
            ) : (
              <div className="space-y-1.5">
                <div className="grid grid-cols-[1.2fr_1fr] gap-2">
                  <Field label="Location">
                    <input value={parent} onChange={(e) => setParent(e.target.value)} autoCapitalize="off" autoCorrect="off" spellCheck={false} className={`${FIELD} font-mono text-[12px]`} />
                  </Field>
                  <Field label="Folder name">
                    <input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder={newFolder || "my-app"} autoCapitalize="off" autoCorrect="off" spellCheck={false} className={`${FIELD} font-mono text-[12px]`} />
                  </Field>
                </div>
                {machine.isLocal && places.length > 1 && (
                  <div className="flex flex-wrap gap-1">
                    {places.map((place) => (
                      <button key={place} type="button" aria-pressed={parent === place} onClick={() => setParent(place)} className={`${CHOICE} font-mono text-[11px] ${parent === place ? CHOICE_ON : CHOICE_OFF}`}>
                        {place}
                      </button>
                    ))}
                  </div>
                )}
                {target && (
                  <p className="break-all text-[11px] text-[var(--fg-subtle)]">
                    {mode === "clone" ? "Clones into" : "Makes the folder"} <span className="font-mono text-[var(--fg-muted)]">{target}</span>
                  </p>
                )}
              </div>
            )}

            {profiles.length > 0 && (
              <div className="space-y-1.5">
                <div className="text-[11.5px] font-medium text-[var(--fg-muted)]">Profile</div>
                <div role="group" aria-label="Profile" className="flex flex-wrap gap-1.5">
                  <button type="button" aria-pressed={profileId === null} onClick={() => setProfileId(null)} className={`${CHOICE} ${profileId === null ? CHOICE_ON : CHOICE_OFF}`}>
                    Automatic
                  </button>
                  {profiles.map((profile) => (
                    <button key={profile.id} type="button" aria-pressed={profileId === profile.id} onClick={() => setProfileId(profile.id)} className={`${CHOICE} ${profileId === profile.id ? CHOICE_ON : CHOICE_OFF}`}>
                      <ProfileIcon icon={profile.icon} color={profile.color} size={11} />
                      {profile.name}
                    </button>
                  ))}
                </div>
              </div>
            )}

            <div className="space-y-2">
              {offerGit && (
                <Toggle checked={initGit} onChange={setInitGit} label="Start a git repository" hint="Needed to see changes and to undo what an agent did" />
              )}
              {machine.isLocal && <SandboxOffer offer={sandbox} />}
              <Toggle checked={withMaster} onChange={setWithMaster} label="Add a master agent" hint="One thread that plans the project and hands out the work" />
            </div>
          </fieldset>
          </div>

          <div className="flex shrink-0 flex-wrap items-center justify-end gap-2 border-t border-[var(--border)] px-5 py-3">
            {error && (
              <p role="alert" className="w-full break-words rounded-lg bg-[var(--danger)]/10 px-3 py-2 text-[11.5px] text-[var(--danger)]">
                {error}
              </p>
            )}
            {busy && mode === "clone" && <p className="mr-auto text-[11.5px] text-[var(--fg-subtle)]">A large repository can take minutes. Cancel removes what was fetched.</p>}
            <button type="button" onClick={onClose} className="rounded-lg px-3.5 py-2 text-[12px] font-medium text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
              Cancel
            </button>
            <button
              type="submit"
              disabled={busy || !ready}
              data-create-project-submit="true"
              className="inline-flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-4 py-2 text-[12px] font-semibold text-[var(--accent-fg)] transition hover:brightness-110 active:scale-95 disabled:opacity-45"
            >
              {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              {busy ? text.busy : text.submit}
            </button>
          </div>
        </form>
      </div>
    </div>
  );
}
