import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from "react";
import { AlertTriangle, Box, Check, ChevronDown, Laptop, Loader2, Server, ShieldAlert, Square } from "lucide-react";
import { errorText, jsonFetch } from "../api";
import { keepOnScreen, useMenu } from "../hooks/useMenu";
import type { Thread } from "../types";
import type { SshHost } from "../machines";
import type { Shown } from "./LoseAnyway";
import { FIELD, PRIMARY, SECONDARY, Segmented, SettingsGroup, SettingsRow } from "./SettingsRows";
import { factsOf, SshHosts, useKnownHosts } from "./SshHosts";
import { Switch } from "./Switch";
import { Tooltip } from "./Tooltip";

/** Where a thread works. All but the project folder come with a copy of the project. */
export type Environment =
  | { kind: "local" | "worktree" | "boat" }
  | { kind: "container"; image?: string; offline?: boolean }
  | { kind: "ssh"; host: string; port?: number; folder?: string };

/** What a project's own file for its container wants, before the person agreed to that. */
interface Asks {
  path: string;
  wants: string[];
  digest: string;
}

interface Devcontainer {
  path: string;
  name: string | null;
  image: string | null;
  wants: string[];
  left_out: string[];
  asks: Asks | null;
  error?: undefined;
}

interface Places {
  default: Environment;
  /** Why chats can only work in this computer's own folders, if that is so. */
  not_here: string | null;
  docker: { running: boolean; version: string | null; error: string | null };
  default_image: string;
  devcontainer: Devcontainer | { error: string } | null;
  ssh_hosts: SshHost[];
  boat: boolean;
}

interface Now {
  environment: Environment;
  status: "off" | "starting" | "running" | "asks" | "error";
  detail: string;
}

const ofProject = (id: string) => `/api/projects/${encodeURIComponent(id)}/environments`;
const ofThread = (id: string) => `/api/threads/${encodeURIComponent(id)}/environment`;
const send = <T,>(method: string, path: string, body?: unknown) => jsonFetch<T>(path, { method, body: JSON.stringify(body ?? {}) });

export const chooseEnvironment = (threadId: string, environment: Environment, anyway: boolean, goesOn: Shown[]) =>
  send<{ thread: Thread }>("PUT", ofThread(threadId), { environment, anyway, goes_on: goesOn });

const CHANGED = "nb-environment-changed";
/** Said by the app when the daemon reports something about where a thread works. */
export const environmentChanged = (threadId: string) => window.dispatchEvent(new CustomEvent(CHANGED, { detail: threadId }));

export function environmentOf(thread: Thread | null | undefined): Environment {
  if (thread?.execution_env) {
    try {
      return JSON.parse(thread.execution_env) as Environment;
    } catch {
      // Written by a newer version. The rest of the thread says enough.
    }
  }
  if (thread?.runs_on === "boat") return { kind: "boat" };
  return { kind: thread?.worktree_path ? "worktree" : "local" };
}

export const environmentName = (place: Environment) =>
  place.kind === "ssh" ? place.host : place.kind === "container" ? "Container" : null;

/** Chooses a container or a computer reached with SSH. The other places have buttons of their own. */
export function EnvironmentPicker({
  projectId,
  threadId,
  value,
  onChoose,
  className,
  below = false,
  trouble,
  children,
}: {
  projectId: string;
  threadId?: string;
  value: Environment;
  onChoose: (place: Environment) => Promise<void>;
  className: string;
  /** Opens downwards. */
  below?: boolean;
  /** Why the thread could not start where it works now. */
  trouble?: string;
  children?: ReactNode;
}) {
  const { open, setOpen, wrapRef, triggerRef, menuRef } = useMenu();
  const [places, setPlaces] = useState<Places | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [host, setHost] = useState("");
  const [image, setImage] = useState("");
  const [offline, setOffline] = useState(false);
  const known = useKnownHosts(open);

  const look = () => jsonFetch<Places>(ofProject(projectId) + (threadId ? `?thread_id=${encodeURIComponent(threadId)}` : "")).then(setPlaces);
  useEffect(() => {
    if (!open) return;
    setError("");
    setHost(value.kind === "ssh" ? value.host : "");
    setImage((value.kind === "container" && value.image) || "");
    setOffline(value.kind === "container" && Boolean(value.offline));
    look().catch((e) => setError(errorText(e)));
  }, [open]);

  // The menu can be longer than what fits, and why a choice didn't count stands at its end. What loads above it later
  // must not push it out of sight.
  const whyRef = useRef<HTMLParagraphElement>(null);
  useLayoutEffect(() => {
    whyRef.current?.scrollIntoView({ block: "nearest" });
  }, [error, places, known]);

  const doing = async (work: () => Promise<unknown>) => {
    setBusy(true);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
    }
    setBusy(false);
  };
  const choose = (place: Environment) =>
    void doing(async () => {
      await onChoose(place);
      setOpen(false);
    });
  const container = (alone = offline) => choose({ kind: "container", ...(image.trim() && { image: image.trim() }), ...(alone && { offline: alone }) });

  const name = environmentName(value);
  const file = places?.devcontainer && places.devcontainer.error === undefined ? places.devcontainer : null;
  const row = (is: boolean) => ({ role: "menuitemradio", "aria-checked": is, disabled: busy, className: "nb-menu-row" }) as const;
  const chosen = <Check className="size-3.5 shrink-0 text-[var(--accent)]" />;

  return (
    <div ref={wrapRef} className="relative inline-flex">
      <Tooltip label="Container or SSH" hint="Runs the work in a Docker container, or on another computer of yours" side={below ? "bottom" : "top"} disabled={open}>
        <button
          ref={triggerRef}
          type="button"
          aria-haspopup="menu"
          aria-expanded={open}
          aria-label={children ? undefined : `Container or SSH${name ? `: ${name}` : ""}`}
          data-environment-picker={value.kind}
          onClick={() => setOpen(!open)}
          className={className}
        >
          {children ?? (
            <>
              {value.kind === "ssh" ? <Server className="h-3 w-3 shrink-0" /> : <Box className="h-3 w-3 shrink-0" />}
              <span className="max-w-36 truncate max-sm:hidden">{name ?? "Container or SSH"}</span>
              <ChevronDown className={`size-2.5 shrink-0 opacity-60 transition-transform ${open ? "rotate-180" : ""}`} />
            </>
          )}
        </button>
      </Tooltip>
      {open && (
        <div
          ref={(el) => {
            menuRef.current = el;
            keepOnScreen(el);
          }}
          role="menu"
          aria-label="Container or SSH"
          data-environment-menu="true"
          className={`nb-pop nb-glass-popover absolute left-0 z-50 max-h-[min(520px,65vh)] w-[320px] max-w-[calc(100vw/var(--nb-zoom,1)-16px)] overflow-y-auto rounded-2xl p-1.5 text-left text-xs ${below ? "top-full mt-2" : "bottom-full mb-2"}`}
        >
          {places?.not_here ? (
            <p data-environment-not-here="true" className="flex items-start gap-1.5 px-2.5 py-1.5 text-[11px] text-[var(--fg-muted)]">
              <AlertTriangle className="mt-0.5 size-3 shrink-0" />
              {places.not_here}
            </p>
          ) : (
            <>
              {trouble && (
                <p data-environment-trouble="true" className="mx-1.5 mb-1 flex items-start gap-1.5 rounded-lg bg-[var(--danger)]/10 px-2 py-1.5 text-[11px] text-[var(--danger)]">
                  <AlertTriangle className="mt-0.5 size-3 shrink-0" />
                  <span className="min-w-0 break-words">{trouble}</span>
                </p>
              )}
              <button type="button" {...row(value.kind === "container")} data-environment-option="container" onClick={() => container()}>
                <Box className="size-4 shrink-0 text-[var(--fg-muted)]" />
                <span className="min-w-0 flex-1">
                  <span className="flex items-center gap-1.5 font-medium text-[var(--fg)]">
                    Container
                    {places?.devcontainer && (
                      <span data-environment-devcontainer="true" className="rounded-full bg-[var(--accent-soft)] px-1.5 text-[10px] text-[var(--accent)]">
                        .devcontainer
                      </span>
                    )}
                  </span>
                  <span className="line-clamp-2 text-[11px] text-[var(--fg-muted)]">
                    {image.trim() || (file ? (file.name ?? file.image ?? `Set up by ${file.path}`) : places?.default_image) || "Looking for Docker…"}
                  </span>
                </span>
                {value.kind === "container" && chosen}
              </button>
              {places && (
                <p data-environment-docker={places.docker.running} className={`flex items-start gap-1.5 px-2.5 pb-1.5 text-[11px] ${places.docker.running ? "text-[var(--fg-subtle)]" : "text-[var(--warning)]"}`}>
                  {!places.docker.running && <AlertTriangle className="mt-0.5 size-3 shrink-0" />}
                  {places.docker.error ?? `Docker ${places.docker.version} is running`}
                </p>
              )}
              <p data-environment-stays="true" className="px-2.5 pb-1.5 text-[11px] text-[var(--fg-subtle)]">
                In a container an agent has no web search, no helpers, and neither NB Code's browser nor connected servers.
              </p>
              {places?.devcontainer?.error !== undefined && <p className="px-2.5 pb-1.5 text-[11px] text-[var(--warning)]">{places.devcontainer.error}</p>}
              {!image.trim() && file?.asks && (
                <div data-environment-asks="true" className="mx-1.5 mb-2 rounded-lg border border-[var(--warning)]/40 bg-[var(--warning)]/10 p-2 text-[11px]">
                  <p className="flex items-start gap-1.5 font-medium text-[var(--fg)]">
                    <ShieldAlert className="mt-px size-3.5 shrink-0 text-[var(--warning)]" />
                    <span className="min-w-0 break-words">{file.path} wants to:</span>
                  </p>
                  <ul className="my-1.5 space-y-1">
                    {file.asks.wants.map((want) => (
                      <li key={want} className="max-h-24 overflow-y-auto whitespace-pre-wrap break-all rounded bg-[var(--bg)] px-1.5 py-1 font-mono text-[10.5px] text-[var(--fg-muted)]">
                        {want}
                      </li>
                    ))}
                  </ul>
                  <p data-environment-yes-means="true" className="mb-2 text-[var(--fg-muted)]">
                    This runs in the container, which sees this chat's copy of the project and the folders above. Your yes also counts when the scripts behind these commands change.
                  </p>
                  <button
                    type="button"
                    data-environment-agree="true"
                    disabled={busy}
                    className={PRIMARY}
                    onClick={() =>
                      void doing(async () => {
                        await send("POST", `${ofProject(projectId)}/devcontainer/agree`, { digest: file.asks?.digest, thread_id: threadId });
                        await look();
                      })
                    }
                  >
                    Allow
                  </button>
                </div>
              )}
              {file && !image.trim() && file.left_out.length > 0 && (
                <p className="px-2.5 pb-1.5 text-[11px] text-[var(--fg-subtle)]">Not used here: {file.left_out.join(", ")}</p>
              )}
              <form
                className="flex items-center gap-1.5 px-2.5 pb-2"
                onSubmit={(e) => {
                  e.preventDefault();
                  container();
                }}
              >
                <input aria-label="Another image" placeholder="Another image" value={image} onChange={(e) => setImage(e.target.value)} className={`${FIELD} flex-1 font-mono`} />
                <button type="submit" disabled={busy || !image.trim()} className={SECONDARY}>
                  Use
                </button>
              </form>
              <div className="flex items-center justify-between gap-2 px-2.5 pb-2 text-[11px] text-[var(--fg-muted)]">
                <span>
                  Without a network
                  <span className="block text-[var(--fg-subtle)]">Getting its image still uses one.</span>
                </span>
                <Switch label="Without a network" value={offline} onChange={(on) => (value.kind === "container" ? container(on) : setOffline(on))} />
              </div>

              <SshHosts
                hosts={places?.ssh_hosts ?? []}
                known={known}
                current={value.kind === "ssh" ? value.host : null}
                busy={busy}
                // The one it works on keeps its port and folder.
                onChoose={(host) => choose(value.kind === "ssh" && value.host === host ? value : { kind: "ssh", host })}
              />
              <form
                className="flex items-center gap-1.5 px-2.5 pt-1 pb-1.5"
                onSubmit={(e) => {
                  e.preventDefault();
                  choose({ kind: "ssh", host: host.trim() });
                }}
              >
                <input aria-label="SSH host" placeholder="user@host" value={host} onChange={(e) => setHost(e.target.value)} className={`${FIELD} flex-1 font-mono`} />
                <button type="submit" disabled={busy || !host.trim()} className={SECONDARY}>
                  Use
                </button>
              </form>
              {error && (
                <p ref={whyRef} role="alert" className="mx-1.5 mb-1 rounded-lg bg-[var(--danger)]/10 px-2 py-1.5 text-[11px] text-[var(--danger)]">
                  {error}
                </p>
              )}
            </>
          )}
        </div>
      )}
    </div>
  );
}

const SAID: Record<Now["status"], string> = {
  off: "Starts with your next message",
  starting: "Starting…",
  running: "Running",
  asks: "Needs your approval",
  error: "Could not start",
};

/** How it goes with the container or the computer of a thread, and what the person can do about it. */
export function EnvironmentPlace({
  thread,
  onChoose,
  onError,
}: {
  thread: Thread;
  onChoose: (place: Environment) => Promise<void>;
  onError: (error: string) => void;
}) {
  const place = environmentOf(thread);
  const name = environmentName(place);
  const [now, setNow] = useState<Now | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setNow(null);
    if (!name) return;
    let gone = false;
    const look = () => void jsonFetch<Now>(ofThread(thread.id)).then((it) => !gone && setNow(it), () => {});
    const heard = (e: Event) => (e as CustomEvent).detail === thread.id && look();
    look();
    window.addEventListener(CHANGED, heard);
    return () => {
      gone = true;
      window.removeEventListener(CHANGED, heard);
    };
  }, [thread.id, thread.execution_env]);

  const act = async (work: () => Promise<unknown>) => {
    setBusy(true);
    await work().catch((e) => onError(errorText(e)));
    setBusy(false);
  };
  if (!name) {
    return place.kind === "boat" ? null : <EnvironmentPicker projectId={thread.project_id} threadId={thread.id} value={place} onChoose={onChoose} below className="nb-tool-btn" />;
  }
  const status = now?.status ?? "off";
  const color = { asks: "warning", error: "danger" }[status as string] ?? "accent";
  return (
    <>
      <EnvironmentPicker
        projectId={thread.project_id}
        threadId={thread.id}
        value={place}
        onChoose={onChoose}
        below
        trouble={status === "error" ? now?.detail : undefined}
        className="inline-flex h-6 items-center gap-1.5 rounded-full border px-2.5 text-[11px] font-medium touch:h-10"
      >
        <span data-environment-status={status} title={now?.detail || SAID[status]} style={{ color: `var(--${color})` }} className="inline-flex min-w-0 items-center gap-1.5">
          {status === "starting" ? (
            <Loader2 className="h-3 w-3 shrink-0 animate-spin" />
          ) : place.kind === "ssh" ? (
            <Server className="h-3 w-3 shrink-0" />
          ) : (
            <Box className="h-3 w-3 shrink-0" />
          )}
          <span className="max-w-36 truncate">{name}</span>
          <span className="font-normal opacity-80">{SAID[status]}</span>
        </span>
      </EnvironmentPicker>
      {status === "running" && (
        <Tooltip label="Stop it" hint="Your next message starts it again" side="bottom">
          <button type="button" data-environment-stop="true" disabled={busy} onClick={() => void act(() => send("POST", `${ofThread(thread.id)}/stop`))} className="nb-tool-btn">
            <Square className="h-3 w-3" />
            Stop
          </button>
        </Tooltip>
      )}
      <Tooltip label="Work on this computer" hint="From the next message on" side="bottom">
        <button type="button" data-environment-leave="true" disabled={busy} onClick={() => void act(() => onChoose({ kind: "worktree" }))} className="nb-tool-btn">
          <Laptop className="h-3.5 w-3.5" />
          Move here
        </button>
      </Tooltip>
    </>
  );
}

const KINDS = { local: "This folder", worktree: "Separate copy", container: "Container", ssh: "SSH", boat: "Boat" } as const;

/** Where the new threads of a project work. */
export function EnvironmentSettings({ projects }: { projects: { id: string; title: string }[] }) {
  const [chosen, setChosen] = useState(projects[0]?.id ?? "");
  const [places, setPlaces] = useState<Places | null>(null);
  /** What was picked but needs a host before it can be saved. */
  const [kind, setKind] = useState<Environment["kind"]>("local");
  const [detail, setDetail] = useState("");
  const [error, setError] = useState("");
  const known = useKnownHosts(kind === "ssh");
  const show = (found: Places) => {
    const now = found.default;
    setPlaces(found);
    setKind(now.kind);
    setDetail(now.kind === "ssh" ? now.host : (now.kind === "container" && now.image) || "");
  };
  useEffect(() => {
    let gone = false;
    setPlaces(null);
    setError("");
    if (chosen) jsonFetch<Places>(ofProject(chosen)).then((found) => !gone && show(found), (e) => !gone && setError(errorText(e)));
    return () => {
      gone = true;
    };
  }, [chosen]);
  if (!chosen) return null;

  const save = async (environment: Environment) => {
    setError("");
    try {
      await send("PUT", `${ofProject(chosen)}/default`, { environment });
      show(await jsonFetch<Places>(ofProject(chosen)));
    } catch (e) {
      setError(errorText(e));
    }
  };
  const pick = (next: Environment["kind"]) => {
    setKind(next);
    setDetail("");
    if (next !== "ssh") void save({ kind: next });
  };
  const offline = places?.default.kind === "container" && Boolean(places.default.offline);
  const container = (image: string, offline: boolean) => save({ kind: "container", ...(image && { image }), ...(offline && { offline }) });
  const notHere = places?.not_here;
  const typed = detail.trim();
  const host = kind === "ssh" && typed ? factsOf(places?.ssh_hosts.find((one) => one.name === typed) ?? { name: typed, address: null, user: null }, known) : null;
  const hostIs = host && [host.os, host.online !== null && (host.online ? "Online" : "Offline")].filter(Boolean).join(" · ");
  const hostSays = host && [hostIs && hostIs + (host.unmet.length ? "." : ""), ...host.unmet].filter(Boolean).join(" ");
  const kinds = (Object.keys(KINDS) as Environment["kind"][]).filter((it) => (notHere ? it === "local" || it === "worktree" : it !== "boat" || places?.boat));
  return (
    <SettingsGroup title="Where new threads work" hint={error ? <span className="text-[var(--danger)]">{error}</span> : "You can choose another place for each new thread."}>
      <SettingsRow label="Project">
        <select aria-label="Project" value={chosen} onChange={(e) => setChosen(e.target.value)} className={`${FIELD} max-w-56`}>
          {projects.map((project) => (
            <option key={project.id} value={project.id}>
              {project.title}
            </option>
          ))}
        </select>
      </SettingsRow>
      <SettingsRow label="New threads work in" hint={notHere ?? (kind === "container" ? places?.docker.error : undefined)}>
        <div data-environment-default={places?.default.kind}>
          <Segmented label="New threads work in" value={kind} options={kinds.map((it) => [it, KINDS[it]] as const)} disabled={!places} onChange={pick} />
        </div>
      </SettingsRow>
      {(kind === "ssh" || kind === "container") && (
        <SettingsRow label={kind === "ssh" ? "Computer" : "Image"} hint={kind === "ssh" ? hostSays || "A name from ~/.ssh/config, or user@host" : "Empty for what the project's devcontainer.json says"}>
          <form
            className="flex items-center gap-2"
            onSubmit={(e) => {
              e.preventDefault();
              void (kind === "ssh" ? save({ kind, host: detail.trim() }) : container(detail.trim(), offline));
            }}
          >
            <input
              aria-label={kind === "ssh" ? "Computer" : "Image"}
              list={kind === "ssh" ? "nb-ssh-hosts" : undefined}
              placeholder={kind === "ssh" ? "user@host" : places?.default_image}
              value={detail}
              onChange={(e) => setDetail(e.target.value)}
              className={`${FIELD} w-44 font-mono`}
            />
            <datalist id="nb-ssh-hosts">{places?.ssh_hosts.map((host) => <option key={host.name} value={host.name} />)}</datalist>
            <button type="submit" disabled={kind === "ssh" && !detail.trim()} className={SECONDARY}>
              Save
            </button>
          </form>
        </SettingsRow>
      )}
      {kind === "container" && (
        <SettingsRow label="Without a network" hint="Getting its image still uses one.">
          <Switch label="Without a network" value={offline} onChange={(on) => void container(detail.trim(), on)} />
        </SettingsRow>
      )}
    </SettingsGroup>
  );
}
