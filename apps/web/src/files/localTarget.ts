export interface ParsedLocalRef {
  path: string;
  lineStart?: number;
  lineEnd?: number;
}

/** The file a link points to, or null when it points somewhere else. */
export function parseLocalTarget(href: string, root: string | null): ParsedLocalRef | null {
  if (root === null) return null;
  let path = href.trim().replace(/^file:\/\/(?:\/(?=[a-z]:))?/i, "");
  const onDrive = /^[a-z]:[\\/]/i.test(path);
  if (!path || path.startsWith("#") || (!onDrive && /^[a-z][\w+.-]*:(?!\d)/i.test(path))) return null;
  const lines = /(?:#L(\d+)(?:-L?(\d+))?|:(\d+)(?:-(\d+))?(?::\d+)?)$/i.exec(path);
  if (lines) path = path.slice(0, lines.index);
  try {
    path = decodeURIComponent(path);
  } catch {
    // A plain "%" in a file name.
  }
  // Another website, and for Windows another computer, where it would sign in just to show a picture.
  if (/^[\\/]{2}/.test(path)) return null;
  if (!onDrive && !/^(?:\/|~\/)/.test(path)) {
    if (!root) return null;
    path = `${root}/${path.replace(/^\.\//, "")}`;
  }
  const start = lines ? Number(lines[1] ?? lines[3]) : undefined;
  return { path, lineStart: start, lineEnd: lines ? Number(lines[2] ?? lines[4] ?? start) : undefined };
}
