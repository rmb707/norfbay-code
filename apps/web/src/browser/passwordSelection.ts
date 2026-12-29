// Only a matching HTTPS host is eligible. Do not pass parser errors to the UI:
// some of them quote the original row.

export function passwordHost(address: string): string {
  try {
    const url = new URL(address.includes("://") ? address : "https://" + address);
    if (url.protocol !== "https:" || url.port || url.username || url.password || url.hostname.includes("*")) return "";
    if (!url.hostname.includes(".") || url.hostname.endsWith(".") || url.hostname.endsWith(".localhost") || /^[0-9.]+$/.test(url.hostname)) return "";
    return url.hostname;
  } catch {
    return "";
  }
}

/** The file remains with the owner. Only a selected account ever goes to the daemon. */
export async function matchingPasswords(file: File, host: string): Promise<Map<string, string>> {
  if (file.size > 20 * 1024 * 1024) throw new Error("Choose a password file under 20 MB.");
  let header: string[], rows: string[][];
  try {
    const { parse } = await import("csv-parse/browser/esm/sync");
    [header, ...rows] = parse(await file.text(), { bom: true, skip_empty_lines: true });
  } catch {
    throw new Error("This file could not be read as a password CSV.");
  }
  const names = header?.map(value => value.trim().toLowerCase()) ?? [];
  const [url, user, password] = ["url", "username", "password"].map(name => names.indexOf(name));
  if ([url, user, password].includes(-1) || new Set(names).size !== names.length) {
    throw new Error("Choose a Google or Apple password CSV with URL, Username and Password columns.");
  }
  const matches = new Map<string, string>();
  const ambiguous = new Set<string>();
  for (const row of rows) {
    const name = row[user]?.trim();
    if (!name || !row[password] || !host || passwordHost(row[url].trim()) !== host) continue;
    if (matches.has(name) && matches.get(name) !== row[password]) ambiguous.add(name);
    matches.set(name, row[password]);
  }
  if (ambiguous.size) throw new Error("This file has different passwords for the same account. Choose the current one with AutoFill.");
  return matches;
}
