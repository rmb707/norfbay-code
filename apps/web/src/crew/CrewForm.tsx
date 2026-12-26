import { useEffect, useRef, useState, type DragEvent, type FormEvent } from "react";
import { ChevronRight, Copy, Download, FileText, Loader2, RotateCcw, Sparkles, Trash2, X } from "lucide-react";
import { errorText } from "../api";
import { FIELD, LABEL, PRIMARY } from "../components/formStyles";
import { Modal } from "../components/Modal";
import { ModelRouteSelect, type ModelCatalog } from "../components/ModelRouteSelect";
import { Tooltip } from "../components/Tooltip";
import type { ModelRoute } from "../modelChoices";
import { formatModelLabel } from "../modelLabels";
import { saveMarkdown } from "../utils/notifications";
import { commandOf, crewApi, loadCrew, useCrew, type CrewFormStart, type CrewMember, type Filled, type FoundAgent, type Hands, type Lesson, type Proof } from "./crew";
import { PROOF_WORDS, proofsFor, ROLE_WORDS } from "./words";

type Edited = Omit<CrewMember, "id" | "page" | "ready" | "tasks" | "lessons">;

const EMPTY: Edited = { name: "", does: "", job: "", hands: "look", learns: true };
const TEXT = `${FIELD} w-full touch:text-[16px]`;
const PLAIN = "inline-flex h-8 items-center gap-1.5 rounded-lg px-2 text-[var(--fg-muted)] transition hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] disabled:opacity-50 touch:min-h-11";

interface CrewFormProps {
  start: CrewFormStart;
  /** The open project, which an agent can be kept to. */
  project: { id: string; title: string } | null;
  /** The open thread, where a new agent can be tried. */
  threadId: string | null;
  catalog: ModelCatalog;
  onClose: () => void;
  /** One was given a task to try, which goes on in the thread behind the form. */
  onTried: () => void;
  onNotify: (message: string) => void;
}

/** Makes an agent or changes one. A new one begins with a sentence, and everything after that is there to be changed. */
export function CrewForm({ start, ...rest }: CrewFormProps) {
  const [{ from, at }, setFrom] = useState({ from: start, at: 0 });
  const [by, setBy] = useState("");
  const isBlank = !from.member && !from.draft && !from.filled;
  const goOn = (filled: Filled, writtenBy = "") => {
    setBy(writtenBy);
    setFrom({ from: { filled }, at: at + 1 });
  };
  return isBlank ? <Begin {...rest} onFilled={goOn} /> : <Page key={at} {...rest} from={from} writtenBy={by} onCopy={goOn} />;
}

const IDEAS = [
  "Writes the release notes from what changed since the last version, in words a customer understands",
  "Checks every screen for contrast, keyboard use and screen readers, and fixes what it finds",
  "Keeps the README and the docs true to the code",
];

/** The first step for a new agent: say what it should do, or take one that is on this computer already. */
function Begin({ project, threadId, onFilled, onClose }: Pick<CrewFormProps, "project" | "threadId" | "onClose"> & { onFilled: (filled: Filled, writtenBy?: string) => void }) {
  const [what, setWhat] = useState("");
  const [writing, setWriting] = useState(false);
  const [problem, setProblem] = useState("");
  const [found, setFound] = useState<FoundAgent[]>([]);
  const [over, setOver] = useState(false);
  const picker = useRef<HTMLInputElement>(null);
  const open = useRef(true);
  useEffect(() => {
    open.current = true;
    crewApi.found(project?.id).then((answer) => open.current && setFound(answer.found), () => {});
    return () => void (open.current = false);
  }, [project?.id]);

  const read = async (text: string, file: string) => {
    try {
      onFilled((await crewApi.read(text, file)).member);
    } catch (err) {
      setProblem(errorText(err));
    }
  };
  const write = async () => {
    setProblem("");
    // A page that was pasted is one already.
    if (what.trimStart().startsWith("---")) return read(what, "");
    setWriting(true);
    try {
      const { member, written_by } = await crewApi.describe({ what, project_id: project!.id, thread_id: threadId });
      if (open.current) onFilled(member, written_by);
    } catch (err) {
      if (open.current) setProblem(errorText(err));
    } finally {
      if (open.current) setWriting(false);
    }
  };
  const drop = (e: DragEvent) => {
    e.preventDefault();
    setOver(false);
    const file = e.dataTransfer.files[0];
    if (file) void file.text().then((text) => read(text, file.name));
  };
  return (
    <Modal title="New agent" onClose={onClose}>
      <div
        data-crew-begin={writing ? "writing" : "ready"}
        onDragOver={(e) => (e.preventDefault(), setOver(true))}
        onDragLeave={() => setOver(false)}
        onDrop={drop}
        className="space-y-4 text-xs text-[var(--fg)]"
      >
        <form onSubmit={(e) => (e.preventDefault(), void write())} className="space-y-2">
          <label htmlFor="crew-what" className="block text-[13px] font-medium">
            What should it do?
          </label>
          <textarea
            id="crew-what"
            data-autofocus="true"
            data-crew-what="true"
            value={what}
            disabled={writing}
            onChange={(e) => setWhat(e.target.value)}
            onKeyDown={(e) => e.key === "Enter" && (e.metaKey || e.ctrlKey) && what.trim() && project && void write()}
            rows={3}
            placeholder="Say it as you would to a new colleague. One sentence is enough."
            className={`${TEXT} resize-y rounded-xl py-2.5 text-[13px] leading-relaxed ${over ? "border-[var(--accent)]" : ""}`}
          />
          {!what && (
            <ul className="flex flex-wrap gap-1.5">
              {IDEAS.map((idea) => (
                <li key={idea} className="min-w-0">
                  <button type="button" data-crew-idea="true" onClick={() => setWhat(idea)} className="max-w-full rounded-full bg-[var(--glass-pill)] px-2.5 py-1 text-left text-[11.5px] text-[var(--fg-muted)] transition hover:bg-[var(--glass-pill-hover)] hover:text-[var(--fg)] touch:min-h-11">
                    {idea}
                  </button>
                </li>
              ))}
            </ul>
          )}
          <div className="flex items-center justify-between gap-3">
            <p role="status" className="text-[11.5px] leading-snug text-[var(--fg-subtle)]">
              {writing ? "Writing its page. That takes a moment…" : project ? "The model of this thread writes the page, and you read it before anything is saved." : "Open a project first, so that it fits what you work on."}
            </p>
            <button type="submit" data-crew-write="true" disabled={writing || !what.trim() || !project} className={PRIMARY}>
              {writing ? <Loader2 className="h-3.5 w-3.5 animate-spin" /> : <Sparkles className="h-3.5 w-3.5" />}
              Write it
            </button>
          </div>
        </form>
        {problem && (
          <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">
            {problem}
          </p>
        )}

        {found.length > 0 && (
          <section className="space-y-1.5">
            <h3 className={LABEL}>On this computer already</h3>
            <ul data-crew-found={found.length} className="max-h-44 space-y-1 overflow-y-auto">
              {found.map(({ member, whose, file }) => (
                <li key={file + member.name}>
                  <button type="button" data-crew-take={member.name} onClick={() => onFilled(member)} className="flex w-full items-center gap-2.5 rounded-xl bg-[var(--glass-pill)] px-2.5 py-2 text-left transition hover:bg-[var(--glass-pill-hover)]">
                    <span className="min-w-0 flex-1">
                      <span className="block truncate font-medium">{member.name}</span>
                      <span className="block truncate text-[11px] text-[var(--fg-muted)]">{member.does}</span>
                    </span>
                    <span title={file} className="shrink-0 text-[10.5px] text-[var(--fg-subtle)]">
                      {whose === "you" ? "yours" : whose}
                    </span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}

        <div className="-mx-2 flex flex-wrap items-center gap-1 border-t border-[var(--border)] px-2 pt-3">
          <input ref={picker} type="file" accept=".md,text/markdown" hidden onChange={(e) => e.target.files?.[0] && void e.target.files[0].text().then((text) => read(text, e.target.files![0].name))} />
          <button type="button" data-crew-file="true" onClick={() => picker.current?.click()} className={PLAIN}>
            <FileText className="h-3.5 w-3.5" /> From a file
          </button>
          <button type="button" data-crew-blank="true" onClick={() => onFilled({})} className={PLAIN}>
            Fill it in myself
          </button>
          <span className="ml-auto text-[11px] text-[var(--fg-subtle)]">Agents of Claude Code and others can be dropped here.</span>
        </div>
      </div>
    </Modal>
  );
}

/** What a draft of another agent would change, in the words of the form. */
function whatChanges(before: CrewMember, now: CrewMember): string {
  const parts = [
    before.name !== now.name && "its name",
    before.does !== now.does && "what it says it does",
    before.page.trim() !== now.page.trim() && "its job",
    before.hands !== now.hands && "what it may do",
    before.proof !== now.proof && "how its work is checked",
    `${before.provider_id}/${before.model}/${before.effort}` !== `${now.provider_id}/${now.model}/${now.effort}` && "its model",
    (before.project_id ?? null) !== (now.project_id ?? null) && "where it is offered",
  ].filter((part): part is string => Boolean(part));
  return parts.length ? new Intl.ListFormat("en").format(parts) : "nothing";
}

/** All there is to know about one agent. */
function Page({ from, writtenBy, project, threadId, catalog, onCopy, onClose, onTried, onNotify }: Omit<CrewFormProps, "start"> & {
  from: CrewFormStart;
  /** The model that wrote it, for one that was only described. */
  writtenBy: string;
  onCopy: (filled: Filled) => void;
}) {
  const crew = useCrew();
  const { draft } = from;
  const member = from.member ?? crew.find((one) => one.id === draft?.changes) ?? null;
  const shown = draft?.member ?? member;
  const lessons = crew.find((one) => one.id === member?.id)?.lessons ?? [];
  const [edited, setEdited] = useState<Edited>(shown ? { ...shown, job: shown.page } : { ...EMPTY, ...from.filled });
  const [more, setMore] = useState(Boolean(shown?.model || shown?.check || shown?.project_id));
  const [task, setTask] = useState("");
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [removing, setRemoving] = useState(false);
  const patch = (next: Partial<Edited>) => setEdited((now) => ({ ...now, ...next }));
  const route: ModelRoute | null = edited.provider_id && edited.model ? { provider_id: edited.provider_id, model: edited.model, effort: edited.effort ?? "" } : null;
  const proofs = proofsFor(edited.hands);
  const proof = edited.proof && proofs.includes(edited.proof) ? edited.proof : "checks";
  const isReady = Boolean(edited.name && (edited.does.trim() || edited.job.trim() || member?.like));

  const run = async (work: () => Promise<unknown>, said: string, goesToList = true) => {
    setBusy(true);
    setProblem("");
    try {
      await work();
      // It is done, also when the list can't be read right now.
      const list = loadCrew().catch(() => {});
      if (goesToList) await list;
      onNotify(said);
      onClose();
    } catch (err) {
      setProblem(errorText(err));
      setBusy(false);
    }
  };
  const body = () => {
    const { name, does, job, hands, provider_id = null, model = null, effort = null, check, learns, project_id = null } = edited;
    return { ...(member && { id: member.id }), ...(draft && { draft: draft.member.id }), name, does, job, hands, proof, provider_id, model, effort, check: (hands === "change" && check) || null, learns, project_id };
  };
  const save = (e: FormEvent) => {
    e.preventDefault();
    void run(() => crewApi.save(body()), member ? `${edited.name} is saved` : `${edited.name} is ready. Call it with ${commandOf({ ...edited, id: "" })} in any thread.`);
  };
  const tryIt = () =>
    void run(async () => {
      const { draft: kept } = await crewApi.saveDraft({ ...body(), thread_id: threadId! });
      await crewApi.tryDraft(kept.id, threadId!, task);
      onTried();
    }, `${edited.name} tries it in this thread. Save it there when you like what it does.`, false);

  const title = draft ? (member ? `A change to ${member.name}` : `${draft.member.name}, a draft`) : member ? `Edit ${member.name}` : "New agent";
  return (
    <Modal title={title} onClose={onClose}>
      <form data-crew-form={member?.id ?? "new"} data-crew-draft={draft?.member.id} onSubmit={save} className="space-y-4 text-xs text-[var(--fg)]">
        <section className="space-y-1.5">
            <input
              required
              data-autofocus="true"
              aria-label="Name"
              value={edited.name}
              onChange={(e) => patch({ name: e.target.value.toLowerCase().replace(/^@|\s/g, "") })}
              maxLength={24}
              placeholder="Its name, in one word"
              autoCapitalize="off"
              autoCorrect="off"
              spellCheck={false}
              className={`${TEXT} h-8 font-medium touch:h-11`}
            />
            <input
              aria-label="What it does, in a few words"
              value={edited.does}
              onChange={(e) => patch({ does: e.target.value })}
              maxLength={80}
              placeholder="What it does, in a few words"
              className={`${TEXT} h-8 touch:h-11`}
            />
        </section>
        {draft && member && (
          <p data-crew-changes-what="true" className="leading-relaxed text-[var(--fg-muted)]">
            An agent suggests this. It changes {whatChanges(member, draft.member)}. Until you save it, {member.name} stays as it is.
          </p>
        )}
        {draft && member && member.page.trim() !== draft.member.page.trim() && (
          <details data-crew-job-now="true" className="text-[var(--fg-muted)]">
            <summary className="w-fit cursor-pointer rounded-md hover:text-[var(--fg)] touch:min-h-11">Its job as it is now</summary>
            <p className="mt-1.5 max-h-56 overflow-y-auto rounded-xl bg-[var(--glass-pill)] px-3 py-2 leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">{member.page}</p>
          </details>
        )}
        {writtenBy && <p className="leading-relaxed text-[var(--fg-muted)]">{formatModelLabel(writtenBy)} wrote this. Read its job and change what you like.</p>}

        <section className="space-y-1.5">
          <div className="flex items-baseline justify-between gap-2">
            <label htmlFor="crew-job" className={LABEL}>
              Its job
            </label>
            {member?.like && member.job && edited.job && (
              <button type="button" data-crew-original="true" onClick={() => patch({ job: "" })} className="inline-flex items-center gap-1 rounded-md px-1 text-[11px] text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11">
                <RotateCcw className="h-3 w-3" /> Use the one it came with
              </button>
            )}
          </div>
          <textarea
            id="crew-job"
            data-crew-job="true"
            value={edited.job}
            onChange={(e) => patch({ job: e.target.value })}
            maxLength={20000}
            rows={9}
            placeholder={member?.like ? "Empty, it does the job it came with." : "What it owns.\n1. The first step, and how to see that it is right.\n2. The next one…\nWhen it is done, and what its answer contains."}
            className={`${TEXT} resize-y py-2 leading-relaxed`}
          />
        </section>

        <fieldset className="space-y-1.5">
          <legend className={`${LABEL} mb-1.5`}>What it may do</legend>
          <div className="grid gap-1.5 sm:grid-cols-3">
            {(Object.keys(ROLE_WORDS) as Hands[]).map((hands) => (
              <label
                key={hands}
                className="cursor-pointer rounded-xl border border-[var(--border)] p-2.5 transition hover:bg-[var(--surface-hover)] has-checked:border-[var(--accent)]/60 has-checked:bg-[var(--accent-soft)] has-focus-visible:outline-2 has-focus-visible:outline-[var(--accent)]"
              >
                <input type="radio" name="hands" value={hands} checked={edited.hands === hands} onChange={() => patch({ hands })} className="sr-only" />
                <span className="block font-medium">{ROLE_WORDS[hands].label}</span>
                <span className="mt-0.5 block text-[11px] leading-snug text-[var(--fg-muted)]">{ROLE_WORDS[hands].does}</span>
              </label>
            ))}
          </div>
        </fieldset>

        <fieldset className="space-y-0.5">
          <legend className={`${LABEL} mb-1`}>What shows that its work is done</legend>
          {proofs.map((id) => (
            <ProofChoice key={id} id={id} isChosen={proof === id} onChoose={() => patch({ proof: id })} />
          ))}
        </fieldset>

        <section>
          <button type="button" data-crew-more="true" aria-expanded={more} onClick={() => setMore(!more)} className="-ml-1 inline-flex items-center gap-1 rounded-md px-1 py-0.5 text-[11.5px] text-[var(--fg-muted)] hover:text-[var(--fg)] touch:min-h-11">
            <ChevronRight className={`h-3 w-3 transition-transform duration-150 ease-out ${more ? "rotate-90" : ""}`} />
            Model{edited.hands === "change" && ", check"}{project && " and project"}
          </button>
          {more && (
            <div className="nb-reveal mt-2 space-y-3">
              <div className="space-y-1.5">
                <span className={LABEL}>Model</span>
                <ModelRouteSelect
                  catalog={catalog}
                  value={route}
                  emptyLabel="The model of the thread"
                  onChange={(next) => patch({ provider_id: next?.provider_id ?? null, model: next?.model ?? null, effort: next?.effort || null })}
                />
              </div>
              {edited.hands === "change" && (
                <label className="block space-y-1.5">
                  <span className={LABEL}>A command that has to pass as well before it is done</span>
                  <input
                    value={edited.check ?? ""}
                    onChange={(e) => patch({ check: e.target.value })}
                    placeholder="npm test"
                    spellCheck={false}
                    autoCapitalize="off"
                    autoCorrect="off"
                    className={`${TEXT} h-8 font-mono touch:h-11`}
                  />
                </label>
              )}
              {project && (
                <label className="flex items-center gap-2 touch:min-h-11">
                  <input type="checkbox" checked={Boolean(edited.project_id)} onChange={(e) => patch({ project_id: e.target.checked ? (member?.project_id ?? project.id) : null })} className="accent-[var(--accent)]" />
                  <span>{edited.project_id && edited.project_id !== project.id ? "Only in its own project" : `Only in ${project.title}`}</span>
                </label>
              )}
            </div>
          )}
        </section>

        <Lessons lessons={lessons} learns={edited.learns} onLearns={(learns) => patch({ learns })} onProblem={setProblem} />

        {threadId && (
          <section className="space-y-1.5">
            <label htmlFor="crew-try" className={LABEL}>
              Try it before you save it
            </label>
            <div className="flex gap-1.5">
              <input
                id="crew-try"
                data-crew-task-to-try="true"
                value={task}
                onChange={(e) => setTask(e.target.value)}
                onKeyDown={(e) => e.key === "Enter" && (e.preventDefault(), task.trim() && isReady && !busy && tryIt())}
                placeholder="A real task for it"
                className={`${TEXT} h-8 touch:h-11`}
              />
              <button type="button" data-crew-try="true" disabled={busy || !task.trim() || !isReady} onClick={tryIt} className="h-8 shrink-0 rounded-lg bg-[var(--glass-pill)] px-3 font-medium transition hover:bg-[var(--glass-pill-hover)] disabled:opacity-50 touch:min-h-11">
                Try it here
              </button>
            </div>
          </section>
        )}

        {problem && (
          <p role="alert" className="text-[var(--danger)] [overflow-wrap:anywhere]">
            {problem}
          </p>
        )}
        <div className="flex flex-wrap items-center gap-1">
          {draft ? (
            <button type="button" data-crew-throw-away="true" disabled={busy} onClick={() => void run(() => crewApi.throwAway(draft.member.id), `The draft of ${draft.member.name} is gone.`)} className={`${PLAIN} hover:text-[var(--danger)]`}>
              <Trash2 className="h-3.5 w-3.5" /> Throw it away
            </button>
          ) : (
            member &&
            (removing ? (
              <button type="button" data-crew-delete-confirm="true" disabled={busy} onClick={() => void run(() => crewApi.remove(member.id), `${member.name} is gone, with what it learned. Its answers stay in your threads.`)} className="h-8 rounded-lg bg-[var(--danger)] px-3 font-medium text-[var(--danger-fg)] disabled:opacity-50 touch:min-h-11">
                {member.like ? "Take out" : "Delete"} {member.name}
              </button>
            ) : (
              <>
                <button type="button" data-crew-delete="true" onClick={() => setRemoving(true)} className={`${PLAIN} hover:text-[var(--danger)]`}>
                  <Trash2 className="h-3.5 w-3.5" /> {member.like ? "Take out" : "Delete"}
                </button>
                <button type="button" data-crew-copy="true" onClick={() => onCopy({ ...body(), name: `${edited.name.slice(0, 22)}-2`, job: edited.job || member.page })} className={PLAIN}>
                  <Copy className="h-3.5 w-3.5" /> Duplicate
                </button>
                <button type="button" data-crew-export="true" onClick={() => void crewApi.file(member.id).then((text) => saveMarkdown(member.name, text), (err) => setProblem(errorText(err)))} className={PLAIN}>
                  <Download className="h-3.5 w-3.5" /> As a file
                </button>
              </>
            ))
          )}
          <button type="submit" data-crew-save="true" disabled={busy || !isReady} className={`${PRIMARY} ml-auto`}>
            {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
            {member ? "Save" : `Save ${edited.name || "agent"}`}
          </button>
        </div>
      </form>
    </Modal>
  );
}

function ProofChoice({ id, isChosen, onChoose }: { id: Proof; isChosen: boolean; onChoose: () => void }) {
  const { label, does } = PROOF_WORDS[id];
  return (
    <label className="flex cursor-pointer items-start gap-2 rounded-lg px-2 py-1.5 transition hover:bg-[var(--surface-hover)] has-checked:bg-[var(--accent-soft)] has-focus-visible:outline-2 has-focus-visible:outline-[var(--accent)]">
      <input type="radio" name="proof" value={id} checked={isChosen} onChange={onChoose} className="mt-0.5 accent-[var(--accent)]" />
      <span className="min-w-0">
        <span className="font-medium">{label}</span>
        <span className="block text-[11px] leading-snug text-[var(--fg-muted)]">{does}</span>
      </span>
    </label>
  );
}

/** What an agent learned, which the person can take away again. */
function Lessons({ lessons, learns, onLearns, onProblem }: { lessons: Lesson[]; learns: boolean; onLearns: (learns: boolean) => void; onProblem: (problem: string) => void }) {
  const forget = async (lesson: Lesson) => {
    try {
      await crewApi.forget(lesson.id);
      await loadCrew();
    } catch (err) {
      onProblem(errorText(err));
    }
  };
  return (
    <section className="space-y-1.5">
      <label className="flex items-start gap-2 touch:min-h-11 touch:items-center">
        <input type="checkbox" data-crew-learns="true" checked={learns} onChange={(e) => onLearns(e.target.checked)} className="mt-0.5 accent-[var(--accent)]" />
        <span>
          <span className="block font-medium">Learns from its work</span>
          <span className="block text-[11px] leading-snug text-[var(--fg-muted)]">Keeps a note when a check has shown that its work holds, and gets the one that fits its next task.</span>
        </span>
      </label>
      {lessons.length > 0 && (
        <ul data-crew-lessons={lessons.length} className="max-h-52 space-y-1 overflow-y-auto">
          {lessons.map((lesson) => (
            <li key={lesson.id} className="flex items-start gap-2 rounded-xl bg-[var(--glass-pill)] py-2 pr-1.5 pl-3">
              <div className="min-w-0 flex-1 leading-snug [overflow-wrap:anywhere]">
                <p className="text-[var(--fg-muted)]">{lesson.when}</p>
                <p>{lesson.do}</p>
                <p className="text-[11px] text-[var(--fg-subtle)]">{lesson.place}</p>
              </div>
              <Tooltip label="Forget this" side="left">
                <button type="button" data-crew-forget={lesson.id} onClick={() => void forget(lesson)} className="nb-tool-btn shrink-0">
                  <X className="h-3.5 w-3.5" />
                </button>
              </Tooltip>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}
