import { useEffect, useState } from "react";
import { ArrowRight, Check, Folder, KeyRound, Loader2, RefreshCw, X } from "lucide-react";
import { api, errorText } from "../api";
import { agentsApi } from "../codingAgents";
import { firstModel, memoryNote } from "../localModels";
import { useModalDialog } from "../hooks/useModalDialog";
import type { ComputerSetup, FsListPayload, ImportPreview, SetupAgent, SetupServer, ThemeId } from "../types";
import { FolderList } from "./FolderList";
import { MakerMark, makerOf } from "./MakerMark";
import { NorfBayMonogram } from "./NBCodeLogo";
import { FIRST_KEYS } from "./providerPresets";
import { SandboxOffer, useSandboxOffer } from "./SandboxOffer";
import { SetUpAgent } from "./SetUpAgent";

const THEMES: [ThemeId, string][] = [
  ["system", "System"], ["obsidian", "Obsidian"], ["graphite", "Graphite"], ["t3-rose", "Rose Quartz"], ["midnight", "Midnight"], ["light", "Light"],
];
const ADD = "flex items-center gap-1.5 rounded-lg border border-[var(--border-strong)] px-2.5 py-1.5 text-[12px] font-medium hover:bg-[var(--surface-hover)]";
const NEW_FOLDER = "~/Projects/my-first-project";

const ready = (agent: SetupAgent) => agent.installed && agent.signed_in !== false;
const ACCOUNTS: Record<string, string> = { "claude-code": "Claude", codex: "ChatGPT", cursor: "Cursor", "grok-cli": "Grok" };
const folderName = (path: string) => path.replace(/[\\/]+$/, "").split(/[\\/]/).pop() ?? "";

/** One choice in a list: a radio button with the whole row as its label. */
function Choice({ name, checked, onPick, title, note }: {
  name: string;
  checked: boolean;
  onPick: () => void;
  title: string;
  note?: string;
}) {
  return (
    <label
      className={`flex min-h-11 cursor-pointer items-start gap-3 rounded-xl border px-3 py-2.5 has-[:focus-visible]:outline-2 has-[:focus-visible]:outline-[var(--accent)] ${
        checked
          ? "border-[var(--accent)]/50 bg-[var(--accent-soft)]"
          : "border-[var(--border)] hover:border-[var(--border-strong)] hover:bg-[var(--surface-hover)]"
      }`}
    >
      <input type="radio" name={name} checked={checked} onChange={onPick} className="sr-only" />
      <span
        aria-hidden
        className={`mt-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-full border ${
          checked ? "border-[var(--accent)] bg-[var(--accent)] text-[var(--accent-fg)]" : "border-[var(--border-strong)]"
        }`}
      >
        {checked && <Check className="h-3 w-3" strokeWidth={3} />}
      </span>
      <span className="min-w-0 flex-1">
        <span className="block text-[13px] font-medium text-[var(--fg)]">{title}</span>
        {note && <span className="block break-words text-[11.5px] text-[var(--fg-muted)]">{note}</span>}
      </span>
    </label>
  );
}

/** First run: choose who does the work, choose a folder, and land in a new thread with a first message to send. */
export function OnboardingWizard({
  theme, onSelectTheme, onImported, onOpenProviders, onStart, onNotify, onComplete,
}: {
  theme: ThemeId;
  onSelectTheme: (theme: ThemeId) => void;
  onImported: () => Promise<void>;
  /** With the name of a provider, its form is open. */
  onOpenProviders: (preset?: string) => void;
  /** Opens the project with `firstMessage` waiting in the message box. */
  onStart: (projectId: string, firstMessage: string) => Promise<void>;
  onNotify: (msg: string) => void;
  onComplete: () => void;
}) {
  const [step, setStep] = useState<"agent" | "project">("agent");
  const [setup, setSetup] = useState<ComputerSetup | null>(null);
  const [preview, setPreview] = useState<ImportPreview | null>(null);
  const [looking, setLooking] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  /** An agent id, or a local server's address. */
  const [agent, setAgent] = useState("");
  /** A folder's path, "new" for a new one, or "other" for the typed one. */
  const [folder, setFolder] = useState("");
  const [typed, setTyped] = useState("");
  const [listing, setListing] = useState<FsListPayload | null>(null);
  const [listError, setListError] = useState("");
  const sandbox = useSandboxOffer();

  const look = async () => {
    setLooking(true);
    setError("");
    try {
      const found = await api.setup();
      setSetup(found);
      const usable = [...found.agents.filter(ready).map((a) => a.id), ...found.servers.map((s) => s.base_url)];
      // One that is sure to answer goes before one that may still need a sign-in.
      const best = found.agents.find((a) => a.signed_in || (ready(a) && !a.sign_in && !a.to_add))?.id ?? found.servers[0]?.base_url ?? usable[0] ?? "";
      setAgent((current) => (usable.includes(current) ? current : best));
      setFolder((current) => current || (found.folders[0]?.path ?? "new"));
    } catch (e) {
      setError(`Could not check this computer: ${errorText(e)}`);
    } finally {
      setLooking(false);
    }
  };

  useEffect(() => {
    void look();
    api.importPreview().then(setPreview, () => {});
  }, []);

  useEffect(() => {
    if (folder !== "other") return;
    let stale = false;
    const timer = window.setTimeout(() => {
      api.listDir(typed.trim() || "~").then(
        (found) => {
          if (stale) return;
          setListing(found);
          setListError("");
        },
        (e) => {
          if (stale) return;
          setListing(null);
          setListError(errorText(e));
        },
      );
    }, 150);
    return () => {
      stale = true;
      window.clearTimeout(timer);
    };
  }, [folder, typed]);

  const finish = async () => {
    await api.setOnboardingCompleted(true).catch(() => onNotify("Could not save that setup is done. It may open again."));
    onComplete();
  };
  const dialogRef = useModalDialog<HTMLDivElement>({ onClose: () => void finish() });

  /** Saves a local server as a provider the first time it is chosen, and returns the provider and model to use. */
  const chosenAgent = async (): Promise<{ default_provider?: string; default_model?: string }> => {
    const server = setup?.servers.find((s) => s.base_url === agent);
    if (!server) {
      if (setup?.agents.find((a) => a.id === agent)?.to_add) {
        await agentsApi.add({ listed: agent });
        // The folder can still be wrong, and then this runs again.
        setSetup((now) => now && { ...now, agents: now.agents.map((a) => (a.id === agent ? { ...a, to_add: false } : a)) });
      }
      return agent ? { default_provider: agent } : {};
    }
    const model = firstModel(server.models, server.memory);
    const id = `local-${server.name.toLowerCase().replace(/\W+/g, "-")}`;
    await api.saveProvider({
      id,
      display_name: server.name,
      driver: "openai_compat",
      base_url: server.base_url,
      default_model: model,
      allowed_models: server.models,
      provider_tier: "local",
      is_open_weight: true,
    });
    return { default_provider: id, default_model: model };
  };

  const start = async () => {
    setBusy(true);
    setError("");
    try {
      const isNew = folder === "new";
      const wanted = isNew ? NEW_FOLDER : folder === "other" ? typed.trim() : folder;
      if (!wanted) throw new Error("Pick a folder from the list, or type its path.");
      const { project } = await api.createProject({
        ...(await chosenAgent()),
        title: isNew ? "My first project" : folderName(wanted),
        workspace_root: wanted,
        create_dir: isNew,
        init_git: isNew && setup?.git_problem === null,
        sandbox_mode: sandbox.chosen,
      });
      await onStart(
        project.id,
        isNew
          ? "Make a small web page that shows the time in five cities, and tell me how to open it."
          : "Explain what this project does and how to run it. Don't change anything yet.",
      );
      await finish();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };

  const importEverything = async () => {
    setBusy(true);
    setError("");
    try {
      await api.importRun({ projects: true, deduplicate_projects: true, chats: true, max_chats_per_project: 12, mcps: true, subscriptions: true });
      await onImported();
      onNotify("Projects, chats, connectors and accounts imported. The originals were not changed.");
      await finish();
    } catch (e) {
      setError(`The import failed: ${errorText(e)}`);
    } finally {
      setBusy(false);
    }
  };

  const serverNote = (server: SetupServer) => {
    const model = firstModel(server.models, server.memory);
    const memory = memoryNote(server.memory[model] ?? { fit: "unknown", size: null, all: null });
    return `Running on this computer, ${server.models.length} model${server.models.length === 1 ? "" : "s"}. Free, and works offline. Starts with ${model}. ${memory[0].toUpperCase()}${memory.slice(1)}.`;
  };
  const usable = setup?.agents.filter(ready) ?? [];
  const others = setup?.agents.filter((a) => !ready(a)) ?? [];
  // One that was chosen in an earlier setup is among the agents.
  const servers = setup?.servers.filter((s) => !usable.some((a) => a.name === s.name)) ?? [];
  const nothing = setup !== null && usable.length === 0 && servers.length === 0;

  return (
    <div className="nb-overlay flex items-center justify-center p-4">
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-labelledby="onboarding-title"
        data-onboarding={step}
        tabIndex={-1}
        style={{ boxShadow: "var(--shadow-popover)" }}
        className="nb-pop flex max-h-full w-full max-w-[540px] flex-col overflow-hidden rounded-[20px] border border-[var(--border-strong)] bg-[var(--surface-modal,var(--surface))] text-[var(--fg)] focus:outline-none"
      >
        <div className="flex items-start gap-3 border-b border-[var(--border)] px-5 py-4">
          <NorfBayMonogram className="mt-0.5 h-5 w-8 shrink-0" />
          <div className="min-w-0 flex-1" aria-live="polite">
            <h2 id="onboarding-title" className="text-[15px] font-semibold tracking-[-0.01em]">
              {step === "agent" ? "Who should do the work?" : "Where is your project?"}
            </h2>
            <p className="text-[12px] text-[var(--fg-muted)]">
              {step === "agent"
                ? "Welcome to NB Code. You say what you want done, and a coding agent does it on this computer, with your own account."
                : "Agents read and change the files in this folder. They ask you before risky steps. You can change that below the message box."}
            </p>
          </div>
          <button
            type="button"
            onClick={() => void finish()}
            aria-label="Close setup"
            title="Close setup"
            className="-mr-1.5 shrink-0 rounded-lg p-1.5 text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]"
          >
            <X className="h-4 w-4" />
          </button>
        </div>

        <div className="min-h-0 flex-1 space-y-4 overflow-y-auto p-5">
          {!setup && looking && (
            <p role="status" className="flex items-center gap-2 text-[12.5px] text-[var(--fg-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" /> Looking for agents on this computer…
            </p>
          )}

          {setup && step === "agent" && (
            <>
              {nothing && (
                <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
                  No agent is ready on this computer yet. Set up one of these, and it can start right away. You can also
                  continue and do this later.
                </p>
              )}
              {!nothing && (
                <p className="text-[12px] text-[var(--fg-muted)]">Choose the one to start with. The others stay a click away in every thread.</p>
              )}
              {!nothing && (
                <div role="radiogroup" aria-label="Agent" className="space-y-2">
                  {usable.map((a) => (
                    <Choice
                      key={a.id}
                      name="agent"
                      checked={agent === a.id}
                      onPick={() => setAgent(a.id)}
                      title={a.name}
                      note={a.signed_in ? "Installed and signed in" : a.sign_in || a.to_add ? "Installed. You may still need to sign in." : "Added in Settings"}
                    />
                  ))}
                  {servers.map((s) => (
                    <Choice
                      key={s.base_url}
                      name="agent"
                      checked={agent === s.base_url}
                      onPick={() => setAgent(s.base_url)}
                      title={s.name}
                      note={serverNote(s)}
                    />
                  ))}
                </div>
              )}

              <details open={nothing} className="rounded-xl border border-[var(--border)] px-3 py-1">
                <summary className="cursor-pointer py-2 text-[12.5px] font-medium">
                  {nothing ? "Set up an agent" : "Connect more agents and accounts"}
                </summary>
                <ul className="space-y-3 pb-3">
                  {others.map((a) => (
                    <li key={a.id}>
                      <span className="text-[12.5px] font-medium">{a.name}</span>
                      <span className="text-[11.5px] text-[var(--fg-muted)]">
                        {a.installed ? " is installed but not signed in." : " is not installed."}
                        {ACCOUNTS[a.id] && ` It works with your ${ACCOUNTS[a.id]} account.`}
                      </span>
                      <SetUpAgent
                        key={String(a.installed)}
                        id={a.id}
                        name={a.name}
                        step={a.installed ? "sign_in" : "install"}
                        command={(a.installed ? a.sign_in : a.install) ?? ""}
                        onDone={look}
                      />
                    </li>
                  ))}
                  <li>
                    <span className="text-[12.5px] font-medium">An API key</span>
                    <span className="text-[11.5px] text-[var(--fg-muted)]"> from Kimi, GLM, DeepSeek, Mistral, Anthropic, OpenAI and others, a second account, or a server of your own works too.</span>
                    <div className="mt-1.5 flex flex-wrap gap-1.5">
                      {FIRST_KEYS.map((name) => {
                        const maker = makerOf(name);
                        return (
                          <button key={name} type="button" onClick={() => onOpenProviders(name)} className={ADD}>
                            {maker && <MakerMark maker={maker} className="h-3.5 w-3.5" />} {name}
                          </button>
                        );
                      })}
                      <button type="button" onClick={() => onOpenProviders()} className={ADD}>
                        <KeyRound className="h-3.5 w-3.5" /> Another key or account
                      </button>
                    </div>
                  </li>
                  {setup.servers.length === 0 && (
                    <li className="text-[11.5px] text-[var(--fg-muted)]">
                      Models on this computer: start Ollama, LM Studio, llama.cpp, vLLM or MLX with a model, and it shows up
                      here. This also works without the internet.
                    </li>
                  )}
                </ul>
              </details>

              <button
                type="button"
                onClick={() => void look()}
                disabled={looking}
                className="flex items-center gap-1.5 rounded-lg px-2 py-1.5 text-[12px] font-medium text-[var(--accent)] hover:bg-[var(--accent-soft)] disabled:opacity-60"
              >
                <RefreshCw className={`h-3.5 w-3.5 ${looking ? "animate-spin" : ""}`} /> {looking ? "Looking…" : "Look again"}
              </button>
            </>
          )}

          {setup && step === "project" && (
            <>
              <div role="radiogroup" aria-label="Project folder" className="space-y-2">
                {setup.folders.map((f) => (
                  <Choice key={f.path} name="folder" checked={folder === f.path} onPick={() => setFolder(f.path)} title={f.name} note={f.path} />
                ))}
                <Choice name="folder" checked={folder === "other"} onPick={() => setFolder("other")} title="Another folder on this computer" />
                {folder === "other" && (
                  <div className="space-y-2 pl-4">
                    <input
                      autoFocus
                      value={typed}
                      onChange={(e) => setTyped(e.target.value)}
                      onKeyDown={(e) => {
                        if (e.key === "Enter" && !busy) void start();
                      }}
                      placeholder="Pick below, or type a path"
                      aria-label="Folder path"
                      spellCheck={false}
                      autoCapitalize="off"
                      className="w-full rounded-lg border border-[var(--border-strong)] bg-[var(--bg)] px-3 py-2 font-mono text-[12px] focus:border-[var(--accent)] focus:outline-none"
                    />
                    <FolderList listing={listing} error={listError} onPick={setTyped} />
                  </div>
                )}
                <Choice name="folder" checked={folder === "new"} onPick={() => setFolder("new")} title="Start something new" note={`Makes ${NEW_FOLDER}`} />
              </div>
              <SandboxOffer offer={sandbox} />
              {setup.git_problem && (
                <p className="text-[11.5px] text-[var(--fg-muted)]">
                  Agents work without Git, but you can't see or undo their changes here. {setup.git_problem.what}{" "}
                  <code className="font-mono text-[11px] text-[var(--fg)] [overflow-wrap:anywhere] select-all">{setup.git_problem.command}</code>
                </p>
              )}
              {preview && preview.projects_available > 0 && (
                <div className="flex items-center gap-3 rounded-xl border border-[var(--border)] px-3 py-2.5">
                  <Folder className="h-4 w-4 shrink-0 text-[var(--fg-muted)]" />
                  <span className="min-w-0 flex-1 text-[12px] tabular-nums text-[var(--fg-muted)]">
                    T3 Code has {preview.projects_available} project{preview.projects_available === 1 ? "" : "s"} here. NB Code can copy them
                    with their recent chats, connectors and accounts. T3 Code keeps its own.
                  </span>
                  <button
                    type="button"
                    disabled={busy}
                    onClick={() => void importEverything()}
                    className="shrink-0 rounded-lg border border-[var(--border-strong)] px-2.5 py-1.5 text-[12px] font-medium hover:bg-[var(--surface-hover)] disabled:opacity-60"
                  >
                    Import
                  </button>
                </div>
              )}
            </>
          )}

          {error && <p role="alert" className="text-[12px] text-[var(--danger)]">{error}</p>}
          {!setup && !looking && (
            <button type="button" onClick={() => void look()} className="text-[12px] font-medium text-[var(--accent)]">
              Try again
            </button>
          )}

          {step === "agent" && (
            <div role="radiogroup" aria-label="Theme" className="flex flex-wrap items-center gap-1.5 border-t border-[var(--border)] pt-4">
              <span className="mr-1 text-[12px] text-[var(--fg-muted)]">Theme</span>
              {THEMES.map(([id, label]) => (
                <button
                  key={id}
                  type="button"
                  role="radio"
                  aria-checked={theme === id}
                  onClick={() => onSelectTheme(id)}
                  className={`rounded-full border px-2.5 py-1 text-[11.5px] font-medium ${
                    theme === id
                      ? "border-[var(--accent)]/50 bg-[var(--accent-soft)] text-[var(--fg)]"
                      : "border-[var(--border)] text-[var(--fg-muted)] hover:text-[var(--fg)]"
                  }`}
                >
                  {label}
                </button>
              ))}
            </div>
          )}
        </div>

        <div className="flex items-center gap-2 border-t border-[var(--border)] px-5 py-3">
          {step === "agent" ? (
            <button type="button" onClick={() => void finish()} className="mr-auto rounded-lg px-2.5 py-2 text-[12.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
              Skip setup
            </button>
          ) : (
            <button type="button" onClick={() => { setStep("agent"); setError(""); }} className="mr-auto rounded-lg px-2.5 py-2 text-[12.5px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)]">
              Back
            </button>
          )}
          <button
            type="button"
            data-onboarding-next
            disabled={busy || looking || !setup}
            onClick={() => (step === "agent" ? setStep("project") : void start())}
            className="flex items-center gap-1.5 rounded-lg bg-[var(--accent)] px-4 py-2 text-[12.5px] font-semibold text-[var(--accent-fg)] hover:brightness-110 disabled:opacity-60"
          >
            {step === "agent" ? (nothing ? "Continue without one" : "Continue") : busy ? "Opening…" : "Open project"}
            <ArrowRight className="h-3.5 w-3.5" />
          </button>
        </div>
      </div>
    </div>
  );
}
