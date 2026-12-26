import { ChevronDown, FileText } from "lucide-react";
import { useEffect, useRef, useState, type FormEvent } from "react";
import { errorText } from "../api";
import { FIELD, PRIMARY, SECONDARY } from "./look";
import { SkillCatalog } from "./SkillCatalog";
import { leftOut, shortAddress, skillsApi, withHidden, type FoundSkill, type SkillLook } from "./skills";

const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** Shows what a repository has, to read before anything of it is installed. */
export function AddSkills({ onInstall, onClose }: { onInstall: (look: SkillLook, names: string[]) => Promise<void>; onClose: () => void }) {
  const [address, setAddress] = useState("");
  const [look, setLook] = useState<SkillLook | null>(null);
  const [chosen, setChosen] = useState<string[]>([]);
  const [busy, setBusy] = useState("");
  const [problem, setProblem] = useState("");
  const run = async (what: string, work: () => Promise<void>) => {
    setBusy(what);
    setProblem("");
    try {
      await work();
    } catch (err) {
      setProblem(errorText(err));
    } finally {
      setBusy("");
    }
  };
  const open = (from: string) => run("look", async () => {
    setLook(null);
    const found = await skillsApi.look({ address: from });
    setLook(found);
    const free = found.found.filter((one) => !one.have);
    setChosen(free.length === 1 ? [free[0].skill.name] : []);
  });
  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (address.trim()) void open(address);
  };
  const free = look?.found.filter((one) => !one.have) ?? [];

  return (
    <section aria-label="Add skills" data-add-skills="true" className="space-y-3 rounded-xl border border-[var(--border)] bg-[var(--surface)] p-3">
      <form onSubmit={submit} className="flex flex-wrap gap-2">
        <input autoFocus value={address} onChange={(event) => setAddress(event.target.value)} aria-label="Address of a repository"
          placeholder="github.com/owner/repository, or the install command from a page" autoCapitalize="off" autoCorrect="off" spellCheck={false}
          className={`${FIELD} flex-[1_1_16rem]`} />
        <button type="submit" disabled={!address.trim() || Boolean(busy)} className={PRIMARY}>{busy === "look" ? "Looking…" : "Look inside"}</button>
        <button type="button" onClick={onClose} className={SECONDARY}>Cancel</button>
      </form>
      {!look && !busy && !problem && (
        <div className="space-y-3">
          <p className="text-[var(--fg-muted)]">
            You see what is inside before anything is installed. To look around, open one of these.
          </p>
          <SkillCatalog onOpen={(repo) => { setAddress(`github.com/${repo}`); void open(repo); }} />
        </div>
      )}
      {problem && <p role="alert" className="text-[var(--danger)]">{problem}</p>}
      {look && (
        <>
          <p className="text-[var(--fg-muted)]">
            {count(look.found.length, "skill")} in {shortAddress(look.from)}. Agents do what a skill says and may run its scripts, so read it first.
          </p>
          <ul className="max-h-[46vh] divide-y divide-[var(--border)] overflow-y-auto rounded-lg border border-[var(--border)]">
            {look.found.map((one) => (
              <Found key={one.skill.name} look={look} one={one} chosen={chosen.includes(one.skill.name)}
                onChoose={(on) => setChosen((now) => (on ? [...now, one.skill.name] : now.filter((name) => name !== one.skill.name)))} />
            ))}
          </ul>
          <div className="flex flex-wrap items-center justify-end gap-2">
            {free.length > 1 && (
              <button type="button" onClick={() => setChosen(chosen.length === free.length ? [] : free.map((one) => one.skill.name))} className={SECONDARY}>
                {chosen.length === free.length ? "Choose none" : "Choose all"}
              </button>
            )}
            <button type="button" disabled={!chosen.length || Boolean(busy)} onClick={() => run("install", () => onInstall(look, chosen))} className={PRIMARY}>
              {busy === "install" ? "Installing…" : chosen.length > 1 ? `Install ${count(chosen.length, "skill")}` : "Install"}
            </button>
          </div>
        </>
      )}
    </section>
  );
}

function Found({ look, one: { skill, have }, chosen, onChoose }: { look: SkillLook; one: FoundSkill; chosen: boolean; onChoose: (on: boolean) => void }) {
  const [open, setOpen] = useState(false);
  return (
    <li data-found-skill={skill.name}>
      <div className="flex items-start gap-1 pr-2">
        <label className={`flex min-w-0 flex-1 items-start gap-2.5 py-2.5 pl-3 ${have ? "opacity-60" : "cursor-pointer"}`}>
          <input type="checkbox" checked={chosen} disabled={have} onChange={(event) => onChoose(event.target.checked)} className="mt-0.5 size-3.5 shrink-0 accent-[var(--accent)]" />
          <span className="min-w-0">
            <span className="block text-[13px] font-medium">{skill.name}{have && <span className="ml-2 text-[11px] font-normal text-[var(--fg-muted)]">You have it</span>}</span>
            <span className={`block leading-[1.45] text-[var(--fg-muted)] ${open ? "" : "line-clamp-2"}`}>{withHidden(skill.description) || "It has no description."}</span>
          </span>
        </label>
        <button type="button" aria-expanded={open} aria-label={`Read ${skill.name}`} onClick={() => setOpen(!open)}
          className="mt-1.5 flex h-7 shrink-0 items-center gap-1 rounded-md px-2 text-[11px] text-[var(--fg-muted)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] touch:h-11">
          Read<ChevronDown aria-hidden="true" size={13} className={`motion-safe:transition-transform ${open ? "rotate-180" : ""}`} />
        </button>
      </div>
      {open && <Files look={look} skill={skill.name} />}
    </li>
  );
}

/** The files of a skill as they are installed, with the text of one of them. */
function Files({ look, skill }: { look: SkillLook; skill: string }) {
  const [files, setFiles] = useState<string[]>([]);
  const [file, setFile] = useState("");
  const [text, setText] = useState<string | null>(null);
  const asked = useRef("");
  useEffect(() => {
    let isOpen = true;
    skillsApi.files(look.id, skill).then(
      (answer) => {
        if (!isOpen) return;
        setFiles(answer.files);
        setFile(answer.files[0]);
      },
      (err) => isOpen && setText(errorText(err)),
    );
    return () => void (isOpen = false);
  }, [look.id, skill]);
  useEffect(() => {
    if (!file) return;
    asked.current = file;
    setText(null);
    const show = (words: string) => asked.current === file && setText(withHidden(words));
    skillsApi.file(look.id, skill, file).then((answer) => show(answer.left ? `${answer.text}\n\n… ${leftOut(answer.left)}` : answer.text), (err) => show(errorText(err)));
  }, [look.id, skill, file]);
  return (
    <div className="space-y-2 border-t border-[var(--border)] bg-[var(--bg)] p-3">
      {files.length > 1 && (
        <div role="group" aria-label="Files" className="flex max-h-24 flex-wrap gap-1 overflow-y-auto">
          {files.map((name) => (
            <button key={name} type="button" aria-pressed={name === file} onClick={() => setFile(name)}
              className={`flex items-center gap-1 rounded-md px-1.5 py-0.5 font-mono text-[11px] touch:min-h-11 ${name === file ? "bg-[var(--accent-soft)] text-[var(--accent)]" : "text-[var(--fg-muted)] hover:bg-[var(--surface-hover)]"}`}>
              <FileText aria-hidden="true" size={11} />{withHidden(name)}
            </button>
          ))}
        </div>
      )}
      <pre tabIndex={0} aria-label={file || skill} data-skill-text="true" className="max-h-72 overflow-auto whitespace-pre-wrap break-words font-mono text-[11.5px] leading-[1.55] text-[var(--fg)]">
        {text ?? "Loading…"}
      </pre>
    </div>
  );
}
