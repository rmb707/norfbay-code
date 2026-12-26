import { inlineText, parseInline, parseMarkdown, type Block, type Inline, type MarkdownDocument } from "./markdown.ts";

/** The daemon speaks at most 1,200 characters at a time. */
const LONGEST_PART = 1100;

/** Addresses are noise when read aloud: a link says its words, a bare one its site. */
function spoken(nodes: Inline[]): string {
  return nodes
    .map((node) => {
      if (node.kind === "note") return "";
      if (node.kind === "link" && /^https?:/i.test(inlineText(node.children))) return URL.canParse(node.href) ? new URL(node.href).hostname : "";
      return "children" in node ? spoken(node.children) : inlineText([node]);
    })
    .join("");
}

function sentences(blocks: Block[], doc: MarkdownDocument): string[] {
  const say = (text: string) => spoken(parseInline(text, doc));
  return blocks.flatMap((block) => {
    switch (block.kind) {
      case "rule":
        return [];
      case "code":
        return ["Code left out."];
      case "table":
        return [block.header, ...block.rows].map((row) => row.map(say).filter(Boolean).join(", "));
      case "list":
        return block.items.flatMap((item) => sentences(item.blocks, doc));
      case "quote":
        return sentences(block.blocks, doc);
      case "details":
        return [say(block.summary), ...sentences(block.blocks, doc)];
      default:
        return [say(block.text)];
    }
  });
}

/** A message as plain sentences, in parts short enough to speak one after the other. */
export function speechParts(markdown: string): string[] {
  const doc = parseMarkdown(markdown);
  const lines = sentences(doc.blocks.map((entry) => entry.block), doc)
    .map((line) => line.replace(/\s+/g, " ").trim())
    .filter((line) => /[\p{L}\p{N}]/u.test(line))
    .map((line) => (/[.!?:;,。！？]$/.test(line) ? line : `${line}.`));
  const parts: string[] = [];
  for (const line of lines) {
    // A sentence longer than a part is cut between words, and a word longer than that anywhere.
    for (const sentence of line.match(/[^.!?。！？]+(?:[.!?。！？]+\s*|$)|[.!?。！？]+\s*/g) ?? []) {
      for (const piece of sentence.length > LONGEST_PART ? (sentence.match(new RegExp(`.{1,${LONGEST_PART}}(?:\\s|$)|.{1,${LONGEST_PART}}`, "gu")) ?? []) : [sentence]) {
        const last = parts.at(-1);
        if (last !== undefined && last.length + piece.length < LONGEST_PART) parts[parts.length - 1] = last + piece;
        else parts.push(piece);
      }
    }
    parts[parts.length - 1] = `${parts.at(-1)!.trimEnd()} `;
  }
  return parts.map((part) => part.trim());
}
