/** Reads a table of commas, semicolons, tabs or bars, with fields in quotes where they need them. */
export function readTable(text: string, ext: string): string[][] {
  const separator = ext === "tsv" ? "\t" : separatorOf(text);
  const rows: string[][] = [];
  let row: string[] = [];
  let at = 0;
  while (at < text.length) {
    let field = "";
    if (text[at] === '"') {
      at++;
      for (;;) {
        const end = text.indexOf('"', at);
        if (end < 0) {
          field += text.slice(at);
          at = text.length;
          break;
        }
        field += text.slice(at, end);
        at = end + 1;
        if (text[at] !== '"') break;
        field += '"'; // Two quotes inside a field mean one.
        at++;
      }
    }
    const from = at;
    while (at < text.length && text[at] !== separator && text[at] !== "\n") at++;
    row.push(field + text.slice(from, at));
    if (text[at] === separator) {
      at++;
      if (at === text.length || text[at] === "\n") row.push("");
    }
    if (at >= text.length || text[at] === "\n") {
      if (row.length > 1 || row[0] !== "") rows.push(row);
      row = [];
      at++;
    }
  }
  return rows;
}

/** The sign that splits the first line into the most parts. */
function separatorOf(text: string): string {
  const first = text.slice(0, 20_000).split("\n").find((line) => line.trim())?.replace(/"[^"]*"/g, "") ?? "";
  const parts = (sign: string) => first.split(sign).length;
  return [",", ";", "\t", "|"].reduce((best, sign) => (parts(sign) > parts(best) ? sign : best));
}
