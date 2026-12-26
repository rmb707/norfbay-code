import type { Project } from "./client";

/** Code as Markdown. The fence is longer than any in the code, or the code could end it. */
export function fenced(code: string, language: string): string {
  const longest = Math.max(2, ...Array.from(code.matchAll(/`+/g), ([ticks]) => ticks.length));
  const fence = "`".repeat(longest + 1);
  return `${fence}${language}\n${code.replace(/\n$/, "")}\n${fence}`;
}

/** The closest project around a folder. */
export function projectAround(projects: Project[], folder: string): Project | undefined {
  const plain = (path: string) => {
    const same = path.replace(/^\\\\\?\\/, "").replace(/\\/g, "/").replace(/\/+$/, "");
    // Windows doesn't tell upper case from lower case, and the editor writes the drive in lower case.
    return /^[a-z]:/i.test(same) ? same.toLowerCase() : same;
  };
  const here = `${plain(folder)}/`;
  return projects
    .filter((project) => project.workspace_root && here.startsWith(`${plain(project.workspace_root)}/`))
    .sort((a, b) => b.workspace_root.length - a.workspace_root.length)[0];
}
