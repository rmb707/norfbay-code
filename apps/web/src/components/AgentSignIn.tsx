import { lazy, Suspense, useState } from "react";
import { ExternalLink, Loader2 } from "lucide-react";
import type { AddedAgent, AgentJob, CodingAgent, SignInWay } from "../codingAgents";
import { FIELD, PRIMARY, SECONDARY } from "./AgentForm";
import { CopyButton } from "./CopyButton";

// The terminal is a large part of the app, and most agents never need it.
const AgentTerminal = lazy(() => import("./AgentTerminal"));

/** What signing in this way does, so nothing comes as a surprise. */
function whatHappens(agent: CodingAgent, way: SignInWay): string {
  if (way.kind === "terminal") return `Opens ${agent.name} in a terminal here, which asks you the rest.`;
  return way.description || (way.kind === "agent" ? `${agent.name} opens a page in the browser of the computer it runs on.` : "");
}

/** The ways to sign in to an agent, and what each of them needs. */
export function AgentSignIn({ agent, added, sending, onSignIn }: {
  agent: CodingAgent;
  added: AddedAgent;
  sending: boolean;
  onSignIn: (way: string, values: Record<string, string>) => void;
}) {
  const ways = added.said.sign_ins;
  // Some agents only say what is missing, which may be more than an account.
  const signedOut = added.said.signed_in === false;
  const [chosen, setChosen] = useState(ways[0]?.id ?? "");
  const [values, setValues] = useState<Record<string, string>>({});
  const way = ways.find((w) => w.id === chosen) ?? ways[0];
  if (!way) {
    return (
      <p className="leading-relaxed text-[var(--fg-muted)]">
        It is signed out and doesn’t say how to sign in. Start <code className="font-mono text-[11.5px]">{added.program.split("/").at(-1)}</code> once in a terminal, sign in there, then try it again.
      </p>
    );
  }
  const missing = way.kind === "key" && way.keys.some((key) => !key.optional && !values[key.name]?.trim());
  return (
    <form
      data-agent-sign-in={way.kind}
      onSubmit={(e) => {
        e.preventDefault();
        onSignIn(way.id, values);
      }}
      className="space-y-3"
    >
      {signedOut && <h4 className="font-semibold">Sign in to use it</h4>}
      {ways.length > 1 && (
        <div role="radiogroup" aria-label="How to sign in" className="space-y-1.5">
          {ways.map((w) => (
            <label key={w.id} className={`flex cursor-pointer items-start gap-2.5 rounded-xl border px-3 py-2 ${w === way ? "border-[var(--accent)]/60 bg-[var(--accent-soft)]" : "border-[var(--border)] hover:bg-[var(--surface-hover)]"}`}>
              <input type="radio" name="way" checked={w === way} onChange={() => setChosen(w.id)} className="mt-0.5 accent-[var(--accent)]" />
              <span className="min-w-0">
                <span className="block font-medium">{w.name}</span>
                <span className="block text-[11px] leading-relaxed text-[var(--fg-muted)]">{whatHappens(agent, w)}</span>
              </span>
            </label>
          ))}
        </div>
      )}
      {ways.length === 1 && <p className="leading-relaxed text-[var(--fg-muted)]">{whatHappens(agent, way)}</p>}
      {way.kind === "key" && way.keys.map((key) => (
        <label key={key.name} className="block space-y-1">
          <span className="text-[11.5px] text-[var(--fg-muted)]">{key.label}{key.optional && " (optional)"}</span>
          <input
            type={key.secret ? "password" : "text"}
            autoComplete="off"
            spellCheck={false}
            value={values[key.name] ?? ""}
            onChange={(e) => setValues((all) => ({ ...all, [key.name]: e.target.value }))}
            className={`${FIELD} w-full font-mono text-[11.5px]`}
          />
        </label>
      ))}
      <button type="submit" disabled={sending || missing} className={PRIMARY}>{signedOut ? "Sign in" : "Set it up"}</button>
      {way.kind === "key" && way.keys.some((key) => key.secret) && <p className="text-[11px] text-[var(--fg-subtle)]">Keys are saved with the other secrets of this computer, and only this agent gets them.</p>}
    </form>
  );
}

export function AgentSigningIn({ agent, job, onStop }: { agent: CodingAgent; job: AgentJob; onStop: () => void }) {
  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between gap-3">
        <p role="status" className="flex items-center gap-2 text-[var(--fg-muted)]">
          {!job.terminal && <Loader2 aria-hidden className="size-3.5 animate-spin" />}
          {job.terminal ? "Answer its questions here. It is done when the program ends." : job.link ? "Waiting for you to finish on that page…" : "Waiting for the page to open…"}
        </p>
        <button type="button" onClick={onStop} className={SECONDARY}>Stop</button>
      </div>
      {job.terminal && (
        <Suspense fallback={<div className="h-56 rounded-xl border border-[var(--border)] bg-[var(--code-bg)]" />}>
          <AgentTerminal id={agent.id} />
        </Suspense>
      )}
      {job.link && (
        <div className="space-y-1.5">
          <p className="text-[11.5px] text-[var(--fg-muted)]">If no page opened, open this one:</p>
          <span className="flex items-center gap-1 rounded-lg bg-[var(--code-bg)] py-1 pr-1 pl-2.5">
            <a href={job.link} target="_blank" rel="noreferrer" className="inline-flex min-w-0 flex-1 items-center gap-1.5 py-0.5 font-mono text-[11px] text-[var(--accent)] hover:underline">
              <span className="[overflow-wrap:anywhere]">{job.link}</span>
              <ExternalLink aria-hidden className="size-3 shrink-0" />
            </a>
            <CopyButton text={job.link} iconOnly title="Copy" />
          </span>
        </div>
      )}
    </div>
  );
}
