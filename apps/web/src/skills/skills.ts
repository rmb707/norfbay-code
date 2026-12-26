import { jsonFetch } from "../api";

/** Where a skill came from, and which version it is. */
export interface SkillOrigin {
  url: string;
  branch: string | null;
  path: string;
}

export interface Skill {
  name: string;
  description: string;
  on: boolean;
  /** Whose folders it is in. */
  agents: string[];
  folder: string;
  from: SkillOrigin | null;
}

export interface FoundSkill {
  /** Whether a skill of this name is there already. */
  have: boolean;
  skill: { name: string; description: string; path: string };
}

/** A text, and how many characters of it are left out because it is too long. */
export interface Shown {
  text: string;
  left: number;
}

/** A repository someone is choosing from, or the newer version of a skill with what it changes. */
export interface SkillLook {
  id: string;
  from: string;
  found: FoundSkill[];
  changes: Shown | null;
}

const post = <T,>(path: string, body: unknown) => jsonFetch<T>(`/api/skills/${path}`, { method: "POST", body: JSON.stringify(body) });
type List = { skills: Skill[] };

export const skillsApi = {
  mine: () => jsonFetch<List>("/api/skills/mine"),
  turn: (name: string, on: boolean) => post<List>("switch", { name, on }),
  look: (what: { address: string } | { update: string }) => post<SkillLook>("look", what),
  /** Exactly those that are installed. */
  files: (id: string, skill: string) => jsonFetch<{ files: string[] }>(`/api/skills/look/${encodeURIComponent(id)}/files?skill=${encodeURIComponent(skill)}`),
  file: (id: string, skill: string, file: string) =>
    jsonFetch<Shown>(`/api/skills/look/${encodeURIComponent(id)}/file?skill=${encodeURIComponent(skill)}&file=${encodeURIComponent(file)}`),
  install: (id: string, names: string[]) => post<List>("install", { id, names }),
  /** The names of those with a newer version, and the repositories that didn't answer. */
  check: () => post<{ newer: string[]; silent: string[] }>("check", {}),
  remove: (name: string) => jsonFetch<List>(`/api/skills/mine/${encodeURIComponent(name)}`, { method: "DELETE" }),
};

/** What Git says about a file apart from its lines, in plain words. */
export function aboutFile(lines: string[]): string[] {
  const end = lines.findIndex((line) => line.startsWith("@@ "));
  const says = (start: string) => (end < 0 ? lines : lines.slice(0, end)).some((line) => line.startsWith(start));
  const said: string[] = [];
  if (says("new file mode")) said.push("New file");
  if (says("deleted file mode")) said.push("The file goes away");
  if (says("Binary files ")) said.push("It isn't text, so its content can't be shown");
  if (says("new file mode 100755") || says("new mode 100755")) said.push("It can be run as a program");
  return said.length || end >= 0 ? said : ["Only its details change"];
}

const FILE = "diff --git ";

/**
 * The files of `git diff` text, with all that it says about each. Only `\n` ends a line: a text can have other signs that
 * look like one, and pretend with them that another file begins.
 */
export function filesOf(patch: string): { name: string; lines: string[] }[] {
  const files: { name: string; lines: string[] }[] = [];
  for (const line of patch.split("\n")) {
    if (line.startsWith(FILE)) {
      // `a/name b/name`, with the same name twice.
      const both = line.slice(FILE.length);
      const half = (both.length - 1) / 2;
      const isPlain = both.startsWith("a/") && both.slice(2, half) === both.slice(half + 3);
      files.push({ name: isPlain ? both.slice(2, half) : both, lines: [] });
    }
    files.at(-1)?.lines.push(line);
  }
  return files;
}

/** Signs that nobody sees, but an agent reads. They are shown by their number, except where an emoji needs them. */
export function withHidden(text: string): string {
  const hidden = /[\p{Cf}\p{Cc}\p{Co}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/gu;
  return text.replace(hidden, (sign, at: number) => {
    const [before, after] = [text.slice(Math.max(0, at - 3), at), text.slice(at + sign.length, at + sign.length + 2)];
    const isUsual =
      sign === "\n" || sign === "\t" ||
      (sign === "\r" && (after === "" || after.startsWith("\n"))) ||
      (sign === "\uFE0F" && /[\p{Extended_Pictographic}\d#*]$/u.test(before)) ||
      (sign === "\u200D" && /[\p{Extended_Pictographic}\p{Emoji_Modifier}\uFE0F]$/u.test(before) && /^\p{Extended_Pictographic}/u.test(after));
    return isUsual ? sign : `⟨U+${sign.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}⟩`;
  });
}

export const leftOut = (left: number) => `${left.toLocaleString("en-US")} more characters aren't shown here`;

/** `github.com/acme/skills`, as people say it. */
export const shortAddress = (url: string) => url.replace(/^https:\/\//, "").replace(/\.git$/, "");

/** Every word somewhere in the name or the description, those with the name first. */
export function findSkills(skills: Skill[], query: string): Skill[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return skills;
  const inName = (skill: Skill) => words.every((word) => skill.name.toLowerCase().includes(word));
  const found = skills.filter((skill) => words.every((word) => `${skill.name} ${skill.description}`.toLowerCase().includes(word)));
  return [...found.filter(inName), ...found.filter((skill) => !inName(skill))];
}

/** `Claude Code, Codex, Cursor and others` */
export function agentWords(agents: string[]): string {
  const names = agents.filter((agent) => agent !== "others").sort();
  return names.join(", ") + (agents.includes("others") ? " and others" : "");
}
