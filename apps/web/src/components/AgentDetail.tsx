import { useState } from "react";
import { ChevronRight, ExternalLink } from "lucide-react";
import { errorText } from "../api";
import { agentsApi, isBusy, openAgents, useSignedIn, type AgentEdit, type AgentSetting, type CodingAgent } from "../codingAgents";
import { AgentForm, FIELD, PRIMARY, SECONDARY } from "./AgentForm";
import { AgentLogo } from "./AgentLogo";
import { AgentSignIn, AgentSigningIn } from "./AgentSignIn";
import { CopyButton } from "./CopyButton";
import { ConfirmButton, SettingsGroup, SettingsRow } from "./SettingsRows";
import { Switch } from "./Switch";

const LINK = "font-medium text-[var(--accent)] hover:underline";

/** One agent: what it is, the next step to get it working, and its settings once it does. */
export function AgentDetail({ agent, reload, onChanged, onUse }: {
  agent: CodingAgent;
  reload: () => Promise<void>;
  onChanged: () => void;
  onUse: (provider: string, model: string) => void;
}) {
  const { added, job, install } = agent;
  const [problem, setProblem] = useState("");
  const [sending, setSending] = useState(false);

  /** Asks for something and shows what comes of it. */
  const act = async (request: () => Promise<unknown>) => {
    setSending(true);
    setProblem("");
    try {
      await request();
      await reload();
    } catch (e) {
      setProblem(errorText(e));
    } finally {
      setSending(false);
    }
  };
  const edit = (change: AgentEdit) =>
    void act(async () => {
      await agentsApi.edit(agent.id, change);
      onChanged();
    });

  const busy = isBusy(agent);
  const failed = problem || job?.error;
  // The one that is here already may be older than the one on the list.
  const version = added ? added.said.version || added.installed : agent.found ? "" : agent.version;

  return (
    <div className="space-y-4">
      <header className="flex items-start gap-3.5">
        <span className="grid size-11 shrink-0 place-items-center rounded-xl border border-[var(--border)] bg-[var(--surface-elevated)]">
          <AgentLogo id={agent.id} name={agent.name} has={agent.logo} className="size-6" />
        </span>
        <div className="min-w-0">
          <h3 className="text-[15px] font-semibold tracking-[-0.01em]">{agent.name}</h3>
          {!agent.built_in && <p className="mt-0.5 flex flex-wrap gap-x-2.5 text-[11px] text-[var(--fg-muted)]">
            {version && <span className="tabular-nums">Version {version}</span>}
            {agent.license && <span>{agent.license === "proprietary" ? "Closed source" : agent.license}</span>}
            {agent.homepage && (
              <a href={agent.homepage} target="_blank" rel="noreferrer" className={`inline-flex items-center gap-1 ${LINK}`}>
                Website <ExternalLink aria-hidden className="size-3" />
              </a>
            )}
          </p>}
          {agent.description && <p className="mt-1 leading-relaxed text-[var(--fg-muted)]">{agent.description}</p>}
        </div>
      </header>

      {failed && (
        <p role="alert" className="rounded-xl border border-[var(--danger)]/35 bg-[var(--danger)]/8 px-3 py-2 leading-relaxed text-[var(--danger)] select-text [overflow-wrap:anywhere]">
          {failed}
        </p>
      )}

      {busy && job ? (
        job.doing === "signing_in" ? (
          <AgentSigningIn agent={agent} job={job} onStop={() => void act(() => agentsApi.stop(agent.id))} />
        ) : (
          <Working agent={agent} onStop={() => void act(() => agentsApi.stop(agent.id))} />
        )
      ) : agent.built_in ? (
        <BuiltIn agent={agent} sending={sending} onLook={() => void act(async () => onChanged())} onSignIn={() => void act(() => agentsApi.signIn(agent.id, "", {}))} onUse={onUse} />
      ) : !added ? (
        agent.found ? (
          <div className="space-y-3">
            <p className="leading-relaxed text-[var(--fg-muted)]">
              It is on this computer already, at <code className="font-mono text-[11.5px] [overflow-wrap:anywhere] text-[var(--fg)]">{agent.found}</code>.
            </p>
            <button type="button" disabled={sending} onClick={() => void act(() => agentsApi.add({ listed: agent.id }))} className={PRIMARY}>Add it</button>
          </div>
        ) : (
          <NotInstalled agent={agent} sending={sending} onInstall={() => void act(() => agentsApi.install(agent.id))} onLook={() => void act(reload)} />
        )
      ) : added.said.signed_in === false ? (
        <AgentSignIn agent={agent} added={added} sending={sending} onSignIn={(way, values) => void act(() => agentsApi.signIn(agent.id, way, values))} />
      ) : added.said.problem || added.said.signed_in === null ? (
        <div className="space-y-3">
          <p className="leading-relaxed">{added.said.problem ? "It can’t be used yet. It said:" : "It was not tried yet."}</p>
          {added.said.problem && <p className="text-[11.5px] leading-relaxed text-[var(--fg-muted)] [overflow-wrap:anywhere] select-text">{added.said.problem}</p>}
          {added.said.sign_ins.length > 0 ? (
            <AgentSignIn agent={agent} added={added} sending={sending} onSignIn={(way, values) => void act(() => agentsApi.signIn(agent.id, way, values))} />
          ) : (
            <button type="button" disabled={sending} onClick={() => void act(() => agentsApi.check(agent.id))} className={PRIMARY}>Try again</button>
          )}
        </div>
      ) : (
        <Ready agent={agent} sending={sending} onUse={onUse} onCheck={() => void act(() => agentsApi.check(agent.id))} />
      )}

      {added && !busy && (
        <>
          {added.said.signed_in && (added.said.models.length > 1 || added.said.settings.length > 0) && (
            <SettingsGroup title="Settings">
              {added.said.models.length > 1 && (
                <SettingsRow label="Model for new chats">
                  <select
                    aria-label="Model for new chats"
                    value={added.default_model || added.said.model}
                    onChange={(e) => edit({ default_model: e.target.value })}
                    className={`${FIELD} max-w-[min(260px,50vw)]`}
                  >
                    {added.said.models.map((model) => <option key={model.id} value={model.id}>{model.name}</option>)}
                  </select>
                </SettingsRow>
              )}
              {added.said.settings.map((setting) => (
                <Setting
                  key={setting.id}
                  setting={setting}
                  value={added.choices[setting.id] ?? setting.current}
                  onChange={(value) => edit({ choices: { ...added.choices, [setting.id]: value } })}
                />
              ))}
            </SettingsGroup>
          )}
          <details className="group/start">
            <summary className="flex w-fit cursor-pointer list-none items-center gap-1 rounded-md px-1 py-0.5 text-[12px] text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11">
              <ChevronRight aria-hidden className="size-3.5 transition-transform group-open/start:rotate-90" /> How it starts
            </summary>
            <div className="mt-2 rounded-xl border border-[var(--border)] p-3.5">
              <AgentForm key={added.command} name={agent.name} agent={added} save="Save" onSave={async (change) => {
                await agentsApi.edit(agent.id, change);
                await reload();
                onChanged();
              }} />
            </div>
          </details>
          <div className="flex flex-wrap items-center gap-2">
            {install?.update && (
              <button type="button" disabled={sending} onClick={() => void act(() => agentsApi.install(agent.id))} className={SECONDARY}>Update to {agent.version}</button>
            )}
            {added.said.signed_in && (added.said.can_sign_out || added.secrets.length > 0) && (
              <button type="button" disabled={sending} onClick={() => void act(() => agentsApi.signOut(agent.id))} className={SECONDARY}>Sign out</button>
            )}
            <ConfirmButton
              label={`Remove ${agent.name}`}
              question={added.installed ? "Remove it and its files? Your chats stay." : "Remove it from NB Code? It stays on the computer."}
              disabled={sending}
              onConfirm={() => void act(async () => {
                await agentsApi.remove(agent.id);
                openAgents("");
                onChanged();
              })}
              className={`${SECONDARY} text-[var(--danger)]`}
            >
              Remove
            </ConfirmButton>
          </div>
        </>
      )}
    </div>
  );
}

const megabytes = (bytes: number) => Math.round(bytes / 1024 / 1024);

function Working({ agent, onStop }: { agent: CodingAgent; onStop: () => void }) {
  const { doing, progress } = agent.job!;
  const part = progress?.total ? Math.min(100, Math.round((progress.done / progress.total) * 100)) : null;
  const text = {
    installing: progress ? (part === 100 ? "Unpacking…" : `Downloading, ${megabytes(progress.done)}${progress.total ? ` of ${megabytes(progress.total)}` : ""} MB`) : "Installing. This can take a few minutes…",
    checking: "Starting it to see what it can do…",
    signing_in: "Signing in…",
    signing_out: "Signing out…",
  }[doing];
  return (
    <div className="space-y-2.5">
      <div className="flex items-center justify-between gap-3">
        <p role="status" className="tabular-nums text-[var(--fg-muted)]">{text}</p>
        <button type="button" onClick={onStop} className={SECONDARY}>Stop</button>
      </div>
      <div role="progressbar" aria-label={text} aria-valuenow={part ?? undefined} aria-valuemin={0} aria-valuemax={100} className="h-1 overflow-hidden rounded-full bg-[var(--surface-active)]">
        <div className={`h-full rounded-full bg-[var(--accent)] ${part === null ? "animate-pulse" : "transition-[width] duration-200"}`} style={part === null ? undefined : { width: `${part}%` }} />
      </div>
    </div>
  );
}

function Command({ text }: { text: string }) {
  return (
    <span className="flex items-center gap-1 rounded-lg bg-[var(--code-bg)] py-1 pr-1 pl-2.5">
      <code className="min-w-0 flex-1 py-0.5 font-mono text-[11px] [overflow-wrap:anywhere] select-all">{text}</code>
      <CopyButton text={text} iconOnly title="Copy" />
    </span>
  );
}

function NotInstalled({ agent, sending, onInstall, onLook }: { agent: CodingAgent; sending: boolean; onInstall: () => void; onLook: () => void }) {
  const install = agent.install;
  if (!install) {
    return (
      <p className="leading-relaxed text-[var(--fg-muted)]">
        Its maker has no version for this computer.{agent.homepage && <> <a href={agent.homepage} target="_blank" rel="noreferrer" className={LINK}>Its website</a> may know another way. Once it is installed, it shows up here.</>}
      </p>
    );
  }
  const isDownload = install.command.startsWith("http");
  if (install.needs) {
    return (
      <div className="space-y-3">
        <p className="leading-relaxed text-[var(--fg-muted)]">
          It needs <a href={install.needs.page} target="_blank" rel="noreferrer" className={LINK}>{install.needs.name}</a>, which is not on this computer. Install that first, then look again.
        </p>
        <button type="button" disabled={sending} onClick={onLook} className={PRIMARY}>Look again</button>
      </div>
    );
  }
  return (
    <div className="space-y-3">
      <button type="button" disabled={sending} onClick={onInstall} className={PRIMARY}>Install</button>
      <div className="space-y-1.5 text-[11.5px] leading-relaxed text-[var(--fg-muted)]">
        <p>
          {isDownload ? <>Comes from {new URL(install.command).host} and goes into NB Code’s own folder.</> : <>Goes into NB Code’s own folder. To have it everywhere on this computer, run this in a terminal instead:</>}
        </p>
        {!isDownload && <Command text={install.command} />}
      </div>
    </div>
  );
}

function BuiltIn({ agent, sending, onLook, onSignIn, onUse }: {
  agent: CodingAgent;
  sending: boolean;
  onLook: () => void;
  onSignIn: () => void;
  onUse: (provider: string, model: string) => void;
}) {
  const { provider_id, installed, install, sign_in } = agent.built_in!;
  const signedIn = useSignedIn()[provider_id];
  if (installed) {
    const signIn = `Opens ${agent.name} in a terminal here, which asks you the rest.`;
    return signedIn === false ? (
      <div className="space-y-3">
        <h4 className="font-semibold">Sign in to use it</h4>
        <p className="leading-relaxed text-[var(--fg-muted)]">{signIn}</p>
        <button type="button" disabled={sending} onClick={onSignIn} className={PRIMARY}>Sign in</button>
      </div>
    ) : (
      <div className="space-y-3">
        <p className="leading-relaxed text-[var(--fg-muted)]">
          {signedIn ? "It is on this computer and signed in." : "It is on this computer. It doesn’t say whether it is signed in."}
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => onUse(provider_id, "")} className={PRIMARY}>Use it</button>
          {!signedIn && <button type="button" disabled={sending} title={signIn} onClick={onSignIn} className={SECONDARY}>Sign in</button>}
        </div>
      </div>
    );
  }
  return (
    <div className="space-y-3">
      <div className="space-y-1.5 leading-relaxed text-[var(--fg-muted)]">
        <p>
          {install ? "Run these in a terminal to install it and to sign in:" : <>Install it from <a href={agent.homepage ?? undefined} target="_blank" rel="noreferrer" className={LINK}>its website</a>, then sign in with this in a terminal:</>}
        </p>
        {install && <Command text={install} />}
        {sign_in && <Command text={sign_in} />}
      </div>
      <button type="button" disabled={sending} onClick={onLook} className={PRIMARY}>Look again</button>
    </div>
  );
}

function Ready({ agent, sending, onUse, onCheck }: { agent: CodingAgent; sending: boolean; onUse: (provider: string, model: string) => void; onCheck: () => void }) {
  const { said } = agent.added!;
  const { length } = said.models;
  const only = length === 1 && said.models[0].id !== "default" ? said.models[0].name : null;
  return (
    <div className="space-y-3">
      <p className="leading-relaxed text-[var(--fg-muted)]">
        It works. {length > 1 ? `You can choose between ${length} models.` : only ? `Its model is ${only}.` : "It chooses its model by itself."}
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" onClick={() => onUse(agent.id, agent.added!.default_model || said.model || "default")} className={PRIMARY}>Use it</button>
        <button type="button" disabled={sending} onClick={onCheck} className={SECONDARY}>Test</button>
      </div>
    </div>
  );
}

function Setting({ setting, value, onChange }: { setting: AgentSetting; value: string | boolean; onChange: (value: string | boolean) => void }) {
  return (
    <SettingsRow label={setting.name} hint={setting.description}>
      {setting.values.length === 0 ? (
        <Switch label={setting.name} value={value === true} onChange={onChange} />
      ) : (
        <select aria-label={setting.name} value={String(value)} onChange={(e) => onChange(e.target.value)} className={`${FIELD} max-w-[min(240px,45vw)]`}>
          {setting.values.map((choice) => <option key={choice.value} value={choice.value} title={choice.description}>{choice.name}</option>)}
        </select>
      )}
    </SettingsRow>
  );
}
