import { ChevronDown, FolderOpen, Plus, RefreshCw, Search, Trash2 } from "lucide-react";
import { useEffect, useMemo, useRef, useState } from "react";
import { api, errorText } from "../api";
import { LINE_TONE, parsePatch } from "../components/DiffFileBody";
import { Switch } from "../components/Switch";
import { AddSkills } from "./AddSkills";
import { FIELD, PRIMARY, SECONDARY } from "./look";
import { aboutFile, agentWords, filesOf, findSkills, withHidden, shortAddress, skillsApi, type Skill, type SkillLook, leftOut } from "./skills";

/** Every skill on this computer in one list, whichever agent's folder it is in. */
export function SkillsSection({ onNotify }: { onNotify: (text: string) => void }) {
  const [skills, setSkills] = useState<Skill[] | null>(null);
  const [problem, setProblem] = useState("");
  const [query, setQuery] = useState("");
  const [open, setOpen] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState("");
  const [newer, setNewer] = useState<string[]>([]);
  const [checked, setChecked] = useState("");
  const addButton = useRef<HTMLButtonElement>(null);

  const check = async (asked: boolean) => {
    setChecked("Looking for updates…");
    try {
      const found = await skillsApi.check();
      setNewer(found.newer);
      const silent = found.silent.length ? `${found.silent.map(shortAddress).join(", ")} didn't answer` : "";
      setChecked(silent || (asked && !found.newer.length ? "Everything is up to date" : ""));
    } catch (err) {
      setChecked(asked ? errorText(err) : "");
    }
  };
  const load = () => {
    setProblem("");
    skillsApi.mine().then(
      (answer) => {
        setSkills(answer.skills);
        if (answer.skills.some((skill) => skill.from)) void check(false);
      },
      (err) => setProblem(errorText(err)),
    );
  };
  useEffect(load, []);

  /** Makes a change, shows the list after it, and says what went wrong. */
  const change = async (name: string, work: () => Promise<{ skills: Skill[] }>, done?: string) => {
    setBusy(name);
    try {
      setSkills((await work()).skills);
      if (done) onNotify(done);
      return true;
    } catch (err) {
      onNotify(errorText(err));
      return false;
    } finally {
      setBusy("");
    }
  };
  const turn = (skill: Skill, on: boolean) => {
    // The switch follows the finger. A refused change brings it back.
    const before = skills;
    setSkills((now) => now?.map((other) => (other.name === skill.name ? { ...other, on } : other)) ?? null);
    void change(skill.name, () => skillsApi.turn(skill.name, on)).then((ok) => ok || setSkills(before));
  };
  const closeAdd = () => {
    setAdding(false);
    addButton.current?.focus();
  };

  const found = useMemo(() => findSkills(skills ?? [], query), [skills, query]);
  const groups = [
    { title: "Update available", rows: found.filter((skill) => newer.includes(skill.name)) },
    { title: "On", rows: found.filter((skill) => skill.on && !newer.includes(skill.name)) },
    { title: "Off", rows: found.filter((skill) => !skill.on && !newer.includes(skill.name)) },
  ].filter((group) => group.rows.length > 0);

  return (
    <section aria-label="Skills" className="space-y-3 text-xs text-[var(--fg)]">
      <div className="flex flex-wrap items-center gap-2">
        <label className="relative min-w-0 flex-[1_1_12rem] max-sm:basis-full">
          <Search aria-hidden="true" size={14} className="absolute left-2.5 top-1/2 -translate-y-1/2 text-[var(--fg-subtle)]" />
          <input type="search" value={query} onChange={(event) => setQuery(event.target.value)} aria-label="Find a skill" placeholder="Find a skill" className={`${FIELD} w-full pl-8`} />
        </label>
        <span role="status" className="min-w-0 text-[var(--fg-muted)] empty:absolute">{checked}</span>
        {skills?.some((skill) => skill.from) && (
          <button type="button" onClick={() => void check(true)} disabled={checked.startsWith("Looking")} className={SECONDARY}>
            <RefreshCw aria-hidden="true" size={13} />Check for updates
          </button>
        )}
        <button ref={addButton} type="button" aria-expanded={adding} onClick={() => setAdding(!adding)} className={PRIMARY}>
          <Plus aria-hidden="true" size={14} />Add skills
        </button>
      </div>
      {adding && (
        <AddSkills
          onClose={closeAdd}
          onInstall={async (look, names) => {
            setSkills((await skillsApi.install(look.id, names)).skills);
            onNotify(names.length === 1 ? `${names[0]} is installed. Type /${names[0]} to use it` : `${names.length} skills are installed`);
            closeAdd();
          }}
        />
      )}
      {problem ? (
        <p role="alert" className="py-6 text-center text-[var(--fg-muted)]">
          {problem} <button type="button" onClick={load} className="text-[var(--accent)] hover:underline">Try again</button>
        </p>
      ) : !skills ? (
        <p data-nb-loading="true" className="py-6 text-center text-[var(--fg-muted)]">Loading…</p>
      ) : groups.length === 0 ? (
        <p className="py-6 text-center text-[var(--fg-muted)]">
          {skills.length ? "No skill matches" : "A skill teaches your agents how to do something, such as reviewing a change your way. Add some from a repository."}
        </p>
      ) : (
        groups.map(({ title, rows }) => (
          <div key={title}>
            <h3 className="px-1 pb-1.5 pt-1 text-xs font-medium tabular-nums text-[var(--fg-muted)]">{title} · {rows.length}</h3>
            <div className="divide-y divide-[var(--border)] overflow-hidden rounded-xl border border-[var(--border)] bg-[var(--surface)]">
              {rows.map((skill) => (
                <article key={skill.name} data-skill={skill.name} className="min-w-0">
                  <div className={`flex items-center gap-3 pr-3 transition-colors hover:bg-[var(--surface-hover)] ${open === skill.name ? "bg-[var(--surface-hover)]" : ""}`}>
                    <button type="button" aria-expanded={open === skill.name} onClick={() => setOpen(open === skill.name ? null : skill.name)} className="flex min-w-0 flex-1 items-center gap-3 py-2.5 pl-3 text-left">
                      <span className="min-w-0 flex-1">
                        <span className="block truncate text-[13px] font-medium">{skill.name}</span>
                        <span className="block truncate text-[11.5px] leading-[1.4] text-[var(--fg-muted)]">{withHidden(skill.description) || "It has no description"}</span>
                      </span>
                      <ChevronDown aria-hidden="true" size={14} className={`shrink-0 text-[var(--fg-subtle)] motion-safe:transition-transform ${open === skill.name ? "rotate-180" : ""}`} />
                    </button>
                    <Switch label={skill.name} value={skill.on} disabled={Boolean(busy)} onChange={(on) => turn(skill, on)} />
                  </div>
                  {open === skill.name && (
                    <Details
                      skill={skill}
                      isNewer={newer.includes(skill.name)}
                      busy={Boolean(busy)}
                      onUpdate={async (look) => {
                        if (!(await change(skill.name, () => skillsApi.install(look.id, [skill.name]), `${skill.name} is up to date`))) return;
                        setNewer((now) => now.filter((name) => name !== skill.name));
                      }}
                      onRemove={() => void change(skill.name, () => skillsApi.remove(skill.name), `${skill.name} was removed`)}
                      onNotify={onNotify}
                    />
                  )}
                </article>
              ))}
            </div>
          </div>
        ))
      )}
    </section>
  );
}

function Details({ skill, isNewer, busy, onUpdate, onRemove, onNotify }: {
  skill: Skill;
  isNewer: boolean;
  busy: boolean;
  onUpdate: (look: SkillLook) => Promise<void>;
  onRemove: () => void;
  onNotify: (text: string) => void;
}) {
  const [look, setLook] = useState<SkillLook | null>(null);
  const [looking, setLooking] = useState(false);
  const [asks, setAsks] = useState(false);
  const see = async () => {
    setLooking(true);
    try {
      setLook(await skillsApi.look({ update: skill.name }));
    } catch (err) {
      onNotify(errorText(err));
    } finally {
      setLooking(false);
    }
  };
  return (
    <div className="space-y-3 border-t border-[var(--border)] bg-[var(--bg)] px-3 py-3">
      <p className="max-w-[72ch] leading-[1.55] text-[var(--fg)]">{withHidden(skill.description) || "It has no description."}</p>
      <dl className="grid grid-cols-[auto_1fr] gap-x-4 gap-y-1 text-[var(--fg-muted)]">
        <dt>{skill.on ? "Used by" : "Was used by"}</dt>
        <dd className="text-[var(--fg)]">{agentWords(skill.agents)}</dd>
        <dt>Folder</dt>
        <dd className="min-w-0 break-words font-mono text-[11px] text-[var(--fg)]">{skill.folder}</dd>
        {skill.from && (
          <>
            <dt>From</dt>
            <dd className="min-w-0 truncate"><a href={skill.from.url} target="_blank" rel="noreferrer" className="text-[var(--accent)] hover:underline">{shortAddress(skill.from.url)}</a></dd>
          </>
        )}
      </dl>
      {look?.changes && <Changes patch={look.changes.text} left={look.changes.left} />}
      <div className="flex flex-wrap items-center gap-2">
        {isNewer && !look && (
          <button type="button" disabled={looking || busy} onClick={() => void see()} className={PRIMARY}>{looking ? "Fetching…" : "See what changes"}</button>
        )}
        {look && <button type="button" disabled={busy} onClick={() => void onUpdate(look)} className={PRIMARY}>Update</button>}
        <button type="button" onClick={() => api.openPath(skill.folder, true).catch((err) => onNotify(errorText(err)))} className={SECONDARY}>
          <FolderOpen aria-hidden="true" size={13} />Show its folder
        </button>
        {skill.from && (asks ? (
          <>
            <span className="text-[var(--fg-muted)]">Remove it for all agents?</span>
            <button type="button" autoFocus disabled={busy} onClick={onRemove} className={`${SECONDARY} text-[var(--danger)]`}>Remove</button>
            <button type="button" onClick={() => setAsks(false)} className={SECONDARY}>Keep</button>
          </>
        ) : (
          <button type="button" onClick={() => setAsks(true)} className={SECONDARY}><Trash2 aria-hidden="true" size={13} />Remove</button>
        ))}
      </div>
    </div>
  );
}

/** What the newer version adds and takes away. What you changed yourself shows as taken away. */
function Changes({ patch, left }: { patch: string; left: number }) {
  const files = filesOf(patch);
  if (!files.length) return <p className="text-[var(--fg-muted)]">Your copy is the same already.</p>;
  return (
    <div data-skill-changes="true" tabIndex={0} aria-label="What changes" role="region" className="max-h-80 overflow-auto rounded-lg border border-[var(--border)]">
      {files.map((file, at) => (
        <div key={at}>
          <p className="sticky top-0 border-b border-[var(--border)] bg-[var(--surface)] px-2.5 py-1 font-mono text-[11px] text-[var(--fg-muted)]">
            {withHidden(file.name)}
          </p>
          {aboutFile(file.lines).map((said) => <p key={said} className="px-2.5 py-1 text-[11px] text-[var(--fg-muted)]">{said}</p>)}
          <pre className="font-mono text-[11.5px] leading-[1.55]">
            {parsePatch(file.lines.join("\n")).map((line, n) => (
              <span key={n} className={`flex px-2.5 ${LINE_TONE[line.kind]}`}>
                <span className="w-4 shrink-0 select-none text-[var(--fg-muted)]">{line.kind === "add" ? "+" : line.kind === "del" ? "−" : ""}</span>
                <span className="min-w-0 whitespace-pre-wrap break-words">{line.kind === "hunk" ? "…" : withHidden(line.body) || " "}</span>
              </span>
            ))}
          </pre>
        </div>
      ))}
      {left > 0 && <p role="note" className="px-2.5 py-1.5 text-[11px] text-[var(--warning)]">{leftOut(left)}. Read them in the repository before you update.</p>}
    </div>
  );
}
