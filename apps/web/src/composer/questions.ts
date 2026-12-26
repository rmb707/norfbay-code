/** Finds what a reply asks the person, and writes their answers as one message. */

export interface Question {
  id: string;
  prompt: string;
  options: string[];
  placeholder?: string | null;
}

const MAX_QUESTIONS = 8;
const MAX_TRAILING_QUESTIONS = 3;
const MAX_OPTIONS = 6;

const FILE_EXT_RE =
  /\.(?:tsx?|jsx?|mjs|cjs|rs|css|scss|html|json|md|mdx|py|sh|zsh|bash|toml|ya?ml|sql|go|swift|kt|java|c|cpp|h|hpp|txt|lock|env|svg|png|jpe?g|webp|pdf)\b/i;
const PATH_SEGMENT_RE =
  /(?:^|\/)(?:apps|packages|src|components|lib|utils|server|web|api|docs|scripts|tests?|dist|build|node_modules|Users|Volumes|tmp)\//i;
const CHOICE_CUE_RE =
  /\b(?:choose|prefer|preferred|select|pick|option(?:s)?|which\s+(?:one|option|theme|mode|approach|path|branch|model|provider|target|style|layout|format)|would\s+you\s+(?:like|prefer)|do\s+you\s+(?:want|prefer)|should\s+(?:we|i)|want\s+me\s+to)\b/i;
const EXPLICIT_Q_LABEL_RE =
  /^(?:\*{1,2}|_{1,2})?(?:Q\s*\d+|Question(?:\s+\d+)?)\s*[:.)\-–—]\s*/i;
const YES_OR_NO_CUE_RE = /\b(?:yes\s+or\s+no|yes\s*\/\s*no|y\s*\/\s*n)\b/i;
const OPEN_QUESTION_START_RE =
  /^(?:(?:also|and|finally|lastly|next|btw|by the way|quick question|one more thing)[,:\s]+)*(?:what|which|where|when|why|who|whose|whom|how|describe|explain|list|tell\s+me|what's|where's|who's|how's)\b/i;
const ACTION_OFFER_BINARY_RE =
  /^(?:(?:also|and|finally|lastly|next|btw|by the way|quick question|one more thing)[,:\s]+)*(?:would\s+you\s+like\s+me\s+to|do\s+you\s+want\s+me\s+to|want\s+me\s+to|should\s+i|shall\s+i|can\s+i|may\s+i)\b/i;
const SIMPLE_BINARY_RE =
  /^(?:(?:also|and|finally|lastly|next|btw|by the way|quick question|one more thing)[,:\s]+)*(?:would\s+you\s+like\s+to|do\s+you\s+want\s+to|should\s+we|shall\s+we)\b/i;

/** Strip fenced markdown code blocks (``` or ~~~) while preserving paragraph breaks. */
function stripFencedCodeBlocks(markdown: string): string {
  const lines = markdown.replace(/\r\n?/g, "\n").split("\n");
  const out: string[] = [];
  let activeFenceChar: "`" | "~" | null = null;
  let activeFenceLen = 0;

  for (const line of lines) {
    if (activeFenceChar === null) {
      const openMatch = line.match(/^\s*(`{3,}|~{3,})/);
      if (openMatch) {
        const marker = openMatch[1] ?? "";
        activeFenceChar = marker[0] === "~" ? "~" : "`";
        activeFenceLen = marker.length;
        out.push("");
        continue;
      }
      out.push(line);
    } else {
      const trimmed = line.trim();
      if (
        trimmed.length >= activeFenceLen &&
        trimmed.startsWith(activeFenceChar.repeat(activeFenceLen)) &&
        new RegExp(`^\\${activeFenceChar}+$`).test(trimmed)
      ) {
        activeFenceChar = null;
        activeFenceLen = 0;
        out.push("");
      }
    }
  }

  return out.join("\n").replace(/<!--[\s\S]*?-->/g, "");
}

/**
 * Produce a same-length masked string where inline code spans and URLs are replaced
 * with safe letters so punctuation checks (`?`, `.`, `or`) never match code or URLs.
 */
function maskNonProseSameLength(text: string): string {
  let masked = text;
  // Mask inline code spans (`...` or ``...``)
  masked = masked.replace(/(`+)([^`]|`(?!\1))*?\1/g, (m) => "C".repeat(m.length));
  // Mask markdown link targets: [label](url) -> [label](UUUU)
  masked = masked.replace(/(\]\()([^)\s]+)(\))/g, (_m, pre: string, url: string, post: string) => {
    return `${pre}${"U".repeat(url.length)}${post}`;
  });
  // Mask bare URLs
  masked = masked.replace(/https?:\/\/[^\s)>\]]+/gi, (m) => "U".repeat(m.length));
  return masked;
}

function hasRealQuestionMark(text: string): boolean {
  const masked = maskNonProseSameLength(text);
  return /\S\?(?:["')\]*_]*)(?:\s|$)/.test(masked);
}

function stripInlineMarkdown(raw: string): string {
  let s = raw.trim();
  // Remove leading blockquote arrows
  s = s.replace(/^(?:>\s*)+/, "");
  // Convert markdown links [label](url) -> label
  s = s.replace(/\[([^\]]+)\]\([^)]+\)/g, "$1");
  // Unwrap inline code ticks cleanly for display
  s = s.replace(/`([^`]+)`/g, "$1");
  // Unwrap bold/italic/strikethrough
  s = s.replace(/\*\*([^*]+)\*\*/g, "$1");
  s = s.replace(/__([^_]+)__/g, "$1");
  s = s.replace(/~~([^~]+)~~/g, "$1");
  s = s.replace(/(^|[\s([{"'])\*([^*\n]+)\*(?=$|[\s.,!?;:)\]}"'])/g, "$1$2");
  s = s.replace(/(^|[\s([{"'])_([^_\n]+)_(?=$|[\s.,!?;:)\]}"'])/g, "$1$2");
  // Strip any leftover unmatched leading/trailing bold markers
  s = s.replace(/^\*{1,2}\s*/, "").replace(/\s*\*{1,2}$/, "");
  return s.replace(/\s+/g, " ").trim();
}

function normalizeOptionText(raw: string): string {
  let text = stripInlineMarkdown(raw);
  // Strip leading option prefix like "Option A:" or "A)" or "(1)"
  text = text.replace(/^(?:Option\s+[A-Za-z0-9]+\s*[:\-–—]\s*)/i, "");
  text = text.replace(/^(?:\([A-Za-z0-9]{1,2}\)|[A-Fa-f][.)]|\d+[.)])\s+/, "");
  // Normalize concise shorthand
  if (/^y$/i.test(text)) return "Yes";
  if (/^n$/i.test(text)) return "No";
  return text.replace(/\s+/g, " ").trim();
}

function dedupeOptions(items: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const item of items) {
    const clean = normalizeOptionText(item);
    if (!clean || clean.length > 110) continue;
    const key = clean.toLowerCase();
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(clean);
    if (out.length >= MAX_OPTIONS) break;
  }
  return out;
}

function looksLikePathOrUrl(segment: string): boolean {
  const trimmed = segment.trim();
  if (!trimmed) return true;
  if (/^https?:\/\//i.test(trimmed)) return true;
  if (trimmed.startsWith("/") || trimmed.startsWith("./") || trimmed.startsWith("../") || trimmed.startsWith("~")) {
    return true;
  }
  if (FILE_EXT_RE.test(trimmed) || PATH_SEGMENT_RE.test(trimmed)) return true;
  return false;
}

/**
 * Extract inline options from a single question prompt:
 * - Parenthesized choices: `(Obsidian / Light / Graphite)` or `(Yes / No)`
 * - Inline lettered choices: `A) Fast B) Thorough C) Skip`
 * Returns cleaned prompt (stripping redundant trailing parenthesized choice lists) + options.
 */
function extractInlineOptions(rawPrompt: string): { prompt: string; options: string[] } {
  const cleanPrompt = stripInlineMarkdown(rawPrompt);

  // 1. Inline lettered choices: `A) ... B) ...` or `(A) ... (B) ...`
  const letteredRe = /(?:^|\s)(?:\(([A-Fa-f])\)|([A-Fa-f])[.)])\s+/g;
  const letterMatches: Array<{ index: number; end: number; letter: string }> = [];
  let lm: RegExpExecArray | null = letteredRe.exec(cleanPrompt);
  while (lm !== null) {
    const letter = (lm[1] ?? lm[2] ?? "").toUpperCase();
    letterMatches.push({
      index: lm.index,
      end: lm.index + lm[0].length,
      letter,
    });
    lm = letteredRe.exec(cleanPrompt);
  }

  if (letterMatches.length >= 2) {
    // Verify letters start at A and ascend cleanly (A, B, [C...])
    const isSequential = letterMatches.every(
      (entry, i) => entry.letter.charCodeAt(0) === 65 + i,
    );
    if (isSequential) {
      const prefix = cleanPrompt.slice(0, letterMatches[0]!.index).replace(/[:\-–—]\s*$/, "").trim();
      const extracted: string[] = [];
      for (let i = 0; i < letterMatches.length; i++) {
        const start = letterMatches[i]!.end;
        const end = i + 1 < letterMatches.length ? letterMatches[i + 1]!.index : cleanPrompt.length;
        const piece = cleanPrompt
          .slice(start, end)
          .replace(/[,;]\s*(?:or\s+)?$/i, "")
          .replace(/\s+\bor\b\s*$/i, "")
          .trim();
        if (piece) extracted.push(piece);
      }
      const options = dedupeOptions(extracted);
      if (options.length >= 2 && prefix.length >= 4) {
        return { prompt: prefix, options };
      }
    }
  }

  // 2. Parenthesized slash/pipe/yes-or-no choices: `Which theme? (Obsidian / Light / Graphite)`
  const parenRe = /\(([^()]{2,120})\)/g;
  let lastValidMatch: { full: string; index: number; options: string[] } | null = null;
  let pm: RegExpExecArray | null = parenRe.exec(cleanPrompt);
  while (pm !== null) {
    const inner = (pm[1] ?? "").trim();
    if (!looksLikePathOrUrl(inner)) {
      if (YES_OR_NO_CUE_RE.test(inner) && inner.length <= 16) {
        lastValidMatch = { full: pm[0], index: pm.index, options: ["Yes", "No"] };
      } else if (/[\/|]/.test(inner)) {
        const sep = inner.includes("|") ? "|" : "/";
        const rawParts = inner.split(sep).map((p) => p.trim()).filter(Boolean);
        const allReasonable =
          rawParts.length >= 2 &&
          rawParts.length <= MAX_OPTIONS &&
          rawParts.every((p) => p.length <= 42 && !looksLikePathOrUrl(p));
        if (allReasonable) {
          const options = dedupeOptions(rawParts);
          if (options.length >= 2) {
            lastValidMatch = { full: pm[0], index: pm.index, options };
          }
        }
      }
    }
    pm = parenRe.exec(cleanPrompt);
  }

  if (lastValidMatch) {
    // Strip the parenthesized choice group if it's at the tail (or right before `?`)
    const afterParen = cleanPrompt.slice(lastValidMatch.index + lastValidMatch.full.length).trim();
    if (afterParen === "" || afterParen === "?") {
      const beforeParen = cleanPrompt.slice(0, lastValidMatch.index).trim();
      const needsQMark =
        afterParen === "?" || (cleanPrompt.endsWith("?") && !beforeParen.endsWith("?"));
      const stripped = needsQMark && !beforeParen.endsWith("?")
        ? `${beforeParen}?`
        : beforeParen;
      if (stripped.length >= 6) {
        return { prompt: stripped, options: lastValidMatch.options };
      }
    }
    return { prompt: cleanPrompt, options: lastValidMatch.options };
  }

  // 3. Colon-followed explicit slash/pipe choices: `Choose mode: Fast / Thorough / Dry run` or `Theme: Option A / Option B`
  const colonIdx = cleanPrompt.indexOf(":");
  if (colonIdx >= 3 && colonIdx < cleanPrompt.length - 3) {
    const lhs = cleanPrompt.slice(0, colonIdx).trim();
    const rhs = cleanPrompt.slice(colonIdx + 1).trim();
    const hasSpacedSep = /\s+[\/|]\s+/.test(rhs);
    if (
      lhs.length <= 120 &&
      rhs.length <= 120 &&
      hasSpacedSep &&
      !looksLikePathOrUrl(rhs) &&
      (CHOICE_CUE_RE.test(lhs) || /\boption\s+[a-z0-9]/i.test(rhs))
    ) {
      const sep = rhs.includes("|") ? "|" : "/";
      const rawParts = rhs.split(sep).map((p) => p.trim()).filter(Boolean);
      const validParts =
        rawParts.length >= 2 &&
        rawParts.length <= MAX_OPTIONS &&
        rawParts.every(
          (p) => p.length <= 42 && !/^\d+$/.test(p) && !looksLikePathOrUrl(p),
        );
      if (validParts) {
        const options = dedupeOptions(rawParts);
        if (options.length >= 2) {
          return { prompt: lhs, options };
        }
      }
    }
  }

  return { prompt: cleanPrompt, options: [] };
}

/** Detect clear binary choice cues only when the question has no explicit options yet. */
function inferBinaryOptions(prompt: string): string[] {
  const masked = maskNonProseSameLength(prompt);
  if (YES_OR_NO_CUE_RE.test(masked)) {
    return ["Yes", "No"];
  }
  if (OPEN_QUESTION_START_RE.test(masked)) {
    return [];
  }
  // If the question offers an explicit "X or Y" choice, keep it open rather than forcing Yes/No
  if (/\bor\b/i.test(masked)) {
    return [];
  }
  if (ACTION_OFFER_BINARY_RE.test(masked)) {
    return ["Yes, go ahead", "No, skip this"];
  }
  if (SIMPLE_BINARY_RE.test(masked)) {
    return ["Yes", "No"];
  }
  return [];
}

function cleanQuestionPrompt(raw: string): string {
  let prompt = stripInlineMarkdown(raw);
  // Strip explicit leading Q1: / Question 2: labels for clean presentation
  prompt = prompt.replace(EXPLICIT_Q_LABEL_RE, "").trim();
  // Strip trailing colon when options are shown separately
  prompt = prompt.replace(/\s+/g, " ").trim();
  return prompt;
}

type StarterKind = "numbered" | "qlabel" | "bullet" | "heading";

interface ParsedStarter {
  kind: StarterKind;
  indent: number;
  body: string;
  explicitQLabel: boolean;
}

function parseQuestionStarter(line: string): ParsedStarter | null {
  const indentMatch = line.match(/^(\s*)/);
  const indent = indentMatch ? indentMatch[1]!.length : 0;
  const trimmed = line.trim();
  if (!trimmed) return null;

  // 1. Explicit Q-label line: `**Q1:** ...`, `Q2) ...`, `- **Q1:** ...`
  const qLabelLine = trimmed.replace(/^[-*•]\s+/, "");
  if (EXPLICIT_Q_LABEL_RE.test(qLabelLine)) {
    return {
      kind: "qlabel",
      indent,
      body: qLabelLine,
      explicitQLabel: true,
    };
  }

  // 2. Numbered list item: `1. ...`, `2) ...`, `**1.** ...`, `**1. ...**`
  const numberedMatch = trimmed.match(/^(?:\*{1,2})?(\d{1,2})[.)](?:\*{1,2})?\s+(.+)$/);
  if (numberedMatch) {
    const body = numberedMatch[2]!.trim();
    return {
      kind: "numbered",
      indent,
      body,
      explicitQLabel: EXPLICIT_Q_LABEL_RE.test(body),
    };
  }

  // 3. Bulleted list item: `- ...`, `* ...`, `• ...`
  const bulletMatch = trimmed.match(/^[-*•]\s+(.+)$/);
  if (bulletMatch) {
    const body = bulletMatch[1]!.trim();
    return {
      kind: "bullet",
      indent,
      body,
      explicitQLabel: EXPLICIT_Q_LABEL_RE.test(body),
    };
  }

  // 4. Standalone bolded or heading question: `**Which theme?**` or `### Should we push?`
  const headingMatch = trimmed.match(/^#{1,4}\s+(.+)$/);
  if (headingMatch && hasRealQuestionMark(headingMatch[1]!)) {
    return {
      kind: "heading",
      indent,
      body: headingMatch[1]!.trim(),
      explicitQLabel: EXPLICIT_Q_LABEL_RE.test(headingMatch[1]!.trim()),
    };
  }

  const boldQuestionMatch = trimmed.match(/^\*\*([^*\n]+?\?)\*\*(.*)$/);
  if (boldQuestionMatch) {
    const combined = `${boldQuestionMatch[1]!} ${boldQuestionMatch[2] ?? ""}`.trim();
    return {
      kind: "heading",
      indent,
      body: combined,
      explicitQLabel: EXPLICIT_Q_LABEL_RE.test(combined),
    };
  }

  return null;
}

function parseSubOptionLine(line: string, parent: ParsedStarter): string | null {
  const indentMatch = line.match(/^(\s*)/);
  const indent = indentMatch ? indentMatch[1]!.length : 0;
  const trimmed = line.trim();
  if (!trimmed) return null;

  // Never swallow a new explicit Q-label as a sub-option
  if (EXPLICIT_Q_LABEL_RE.test(trimmed.replace(/^[-*•]\s+/, ""))) return null;

  // Lettered sub-option: `a) Fast`, `B. Thorough`, `(a) Local`
  const lettered = trimmed.match(/^(?:[-*•]\s+)?(?:\([a-fA-F]\)|[a-fA-F][.)])\s+(.+)$/);
  if (lettered) {
    return lettered[1]!.trim();
  }

  // Parenthesized sub-number: `(1) Local`
  const parenNum = trimmed.match(/^(?:[-*•]\s+)?\(\d{1,2}\)\s+(.+)$/);
  if (parenNum) {
    return parenNum[1]!.trim();
  }

  // Explicit `Option A: ...` / `**Option 1** — ...`
  const explicitOpt = trimmed.match(/^(?:[-*•]\s+)?(?:\*{1,2})?Option\s+[A-Za-z0-9]+(?:\*{1,2})?\s*[:\-–—]\s*(.+)$/i);
  if (explicitOpt) {
    return explicitOpt[1]!.trim();
  }

  // Indented numbered sub-item under a bullet/qlabel/numbered parent
  if (indent > parent.indent) {
    const subNum = trimmed.match(/^\d{1,2}[.)]\s+(.+)$/);
    if (subNum) {
      return subNum[1]!.trim();
    }
  }

  // Bullet sub-option:
  // - Always accepted if indented deeper than the parent
  // - Also accepted at same/base indent if parent is numbered/qlabel/heading AND the bullet is NOT itself a question
  const bullet = trimmed.match(/^[-*•+]\s+(.+)$/);
  if (bullet) {
    const body = bullet[1]!.trim();
    if (indent > parent.indent) {
      return body;
    }
    if (parent.kind !== "bullet" && !hasRealQuestionMark(body)) {
      return body;
    }
  }

  return null;
}

interface ListQuestion extends Question {
  /** Nothing answers it. A heading such as "What changed?" is answered by what comes below it. */
  open: boolean;
}

/** Case A: Extract numbered / bulleted / bolded multi-question lists with sub-options, and the text after them. */
function extractListQuestions(cleanedMarkdown: string): { questions: ListQuestion[]; rest: string } {
  const lines = cleanedMarkdown.split("\n");
  const results: ListQuestion[] = [];
  const seenPrompts = new Set<string>();
  let end = 0;

  let i = 0;
  while (i < lines.length && results.length < MAX_QUESTIONS) {
    const line = lines[i] ?? "";
    const starter = parseQuestionStarter(line);
    if (!starter) {
      i += 1;
      continue;
    }

    let rawBody = starter.body;
    const rawSubOptions: string[] = [];
    let j = i + 1;

    while (j < lines.length) {
      const nextLine = lines[j] ?? "";
      const nextTrimmed = nextLine.trim();

      // Handle blank line: allow skipping a single blank line ONLY if immediately followed by a clear sub-option
      if (!nextTrimmed) {
        if (j + 1 < lines.length && parseSubOptionLine(lines[j + 1] ?? "", starter) !== null) {
          j += 1;
          continue;
        }
        break;
      }

      // Check if this line is a sub-option for the current starter
      const subOpt = parseSubOptionLine(nextLine, starter);
      if (subOpt !== null) {
        rawSubOptions.push(subOpt);
        j += 1;
        continue;
      }

      // Check if this line begins a new sibling/top-level starter
      const nextStarter = parseQuestionStarter(nextLine);
      if (nextStarter !== null) {
        break;
      }

      // Allow wrapped continuation line for the question prompt (only before sub-options begin)
      const nextIndent = (nextLine.match(/^(\s*)/)?.[1] ?? "").length;
      const endsWithSentencePunct = /[.!?:]["')\]*_]*$/.test(rawBody.trim());
      const canWrapSameIndent = !hasRealQuestionMark(rawBody) && !endsWithSentencePunct;
      if (rawSubOptions.length === 0 && (nextIndent > starter.indent || canWrapSameIndent)) {
        // Stop on horizontal rules or markdown headings
        if (/^(?:---+|\*\*\*+|#{1,6}\s)/.test(nextTrimmed)) break;
        rawBody = `${rawBody} ${nextTrimmed}`;
        j += 1;
        continue;
      }

      break;
    }

    // Decide whether this item is a genuine actionable question
    const inline = extractInlineOptions(rawBody);
    const cleanedPrompt = cleanQuestionPrompt(inline.prompt);
    const hasQMark = hasRealQuestionMark(rawBody);
    const hasChoice =
      CHOICE_CUE_RE.test(maskNonProseSameLength(rawBody)) ||
      /\boption\s+[a-z0-9]/i.test(maskNonProseSameLength(rawBody));
    const collectedOptions = dedupeOptions(
      rawSubOptions.length > 0 ? rawSubOptions : inline.options,
    );

    const below = lines.slice(j).find((l) => l.trim());
    const explainedBelow =
      starter.kind === "heading" && collectedOptions.length === 0 && below !== undefined && !parseQuestionStarter(below);
    const isGenuineQuestion =
      !explainedBelow &&
      (hasQMark || starter.explicitQLabel || (hasChoice && collectedOptions.length >= 2));

    if (isGenuineQuestion && cleanedPrompt.length >= 4) {
      // Strip trailing colon cleanly if we have explicit options
      const finalPrompt =
        collectedOptions.length > 0 && !cleanedPrompt.endsWith("?")
          ? cleanedPrompt.replace(/[:\-–—]\s*$/, "").trim()
          : cleanedPrompt;
      const dedupeKey = finalPrompt.toLowerCase();
      if (!seenPrompts.has(dedupeKey)) {
        seenPrompts.add(dedupeKey);
        const options =
          collectedOptions.length > 0 ? collectedOptions : inferBinaryOptions(finalPrompt);
        results.push({
          id: `q-${results.length + 1}`,
          prompt: finalPrompt,
          options,
          open:
            starter.explicitQLabel ||
            (starter.kind !== "heading" && (collectedOptions.length > 0 || /\?["')\]*_]*$/.test(rawBody.trim()))),
        });
        end = j;
      }
    }

    i = j;
  }

  return { questions: results, rest: lines.slice(end).join("\n") };
}

const ABBREVIATION_END_RE = /\b(?:e\.g|i\.e|etc|vs|mr|mrs|ms|dr|prof|st|jr|sr|inc|ltd|no)$/i;

/** Split a paragraph into sentence spans while protecting inline code, URLs, decimals, and abbreviations. */
function splitParagraphSentences(paragraph: string): string[] {
  const flat = paragraph.replace(/\s*\n\s*/g, " ").trim();
  if (!flat) return [];
  const masked = maskNonProseSameLength(flat);
  const sentences: string[] = [];
  let start = 0;

  for (let idx = 0; idx < masked.length; idx++) {
    const ch = masked[idx];
    if (ch !== "." && ch !== "!" && ch !== "?") continue;

    // Skip decimal numbers like `0.5` or version numbers `v1.2.3`
    if (ch === "." && idx > 0 && idx + 1 < masked.length && /\d/.test(masked[idx - 1]!) && /\d/.test(masked[idx + 1]!)) {
      continue;
    }

    // Consume any closing quotes/parens/emphasis attached to the punctuation
    let end = idx + 1;
    while (end < masked.length && /["')\]*_]/.test(masked[end]!)) {
      end += 1;
    }

    // Must be followed by whitespace or end-of-string to be a real sentence boundary
    if (end < masked.length && !/\s/.test(masked[end]!)) {
      continue;
    }

    // Skip common abbreviations ending with `.`
    if (ch === ".") {
      const beforeDot = masked.slice(start, idx);
      if (ABBREVIATION_END_RE.test(beforeDot)) {
        continue;
      }
    }

    const slice = flat.slice(start, end).trim();
    if (slice) sentences.push(slice);

    // Advance past whitespace
    let nextStart = end;
    while (nextStart < masked.length && /\s/.test(masked[nextStart]!)) {
      nextStart += 1;
    }
    start = nextStart;
    idx = Math.max(idx, nextStart - 1);
  }

  if (start < flat.length) {
    const tail = flat.slice(start).trim();
    if (tail) sentences.push(tail);
  }

  return sentences;
}

/** Case B: Extract trailing question sentence(s) when no structured list exists. */
function extractTrailingQuestions(cleanedMarkdown: string): Question[] {
  const paragraphs = cleanedMarkdown
    .split(/\n{2,}/)
    .map((p) => p.trim())
    .filter((p) => p.length > 0 && !/^(?:---+|\*\*\*+|___+)$/.test(p));

  if (paragraphs.length === 0) return [];

  const collectedReversed: Question[] = [];
  const seenPrompts = new Set<string>();

  for (let pIdx = paragraphs.length - 1; pIdx >= 0; pIdx--) {
    if (collectedReversed.length >= MAX_TRAILING_QUESTIONS) break;
    const para = paragraphs[pIdx]!;
    const sentences = splitParagraphSentences(para);
    if (sentences.length === 0) continue;

    // Only consider trailing paragraphs whose final sentence is a real question
    const lastSentence = sentences[sentences.length - 1]!;
    if (!hasRealQuestionMark(lastSentence)) {
      break;
    }

    // Walk backward within this paragraph while sentences are real questions
    for (let sIdx = sentences.length - 1; sIdx >= 0; sIdx--) {
      if (collectedReversed.length >= MAX_TRAILING_QUESTIONS) break;
      const sentence = sentences[sIdx]!;
      if (!hasRealQuestionMark(sentence)) break;

      const inline = extractInlineOptions(sentence);
      const prompt = cleanQuestionPrompt(inline.prompt);
      if (prompt.length < 4) continue;
      const key = prompt.toLowerCase();
      if (seenPrompts.has(key)) continue;
      seenPrompts.add(key);

      const options =
        inline.options.length > 0 ? inline.options : inferBinaryOptions(prompt);
      collectedReversed.push({
        id: "pending",
        prompt,
        options,
      });
    }
  }

  // Restore chronological order and assign clean sequential IDs
  const ordered = collectedReversed.reverse();
  return ordered.map((q, idx) => ({
    ...q,
    id: `q-${idx + 1}`,
  }));
}

/**
 * Extract actionable questions from an assistant markdown message without false positives
 * inside fenced code blocks, inline code spans, or URL query strings.
 */
export function extractQuestionsFromMessage(markdown: string): Question[] {
  if (!markdown || !markdown.trim()) return [];
  const withoutCode = stripFencedCodeBlocks(markdown);
  if (!withoutCode.trim()) return [];

  // When the message ends by asking something, the questions it answered itself on the way are not for the reader.
  const { questions, rest } = extractListQuestions(withoutCode);
  const last = extractTrailingQuestions(rest);
  const asked = last.length > 0 ? [...questions.filter((q) => q.open), ...last] : questions;
  return asked.slice(-MAX_QUESTIONS).map(({ prompt, options }, i) => ({ id: `q-${i + 1}`, prompt: withoutFiles(prompt), options: options.map(withoutFiles) }));
}

/**
 * The words of an agent, so that they point to no file any more. NB Code attaches the pictures and PDFs that a message of the
 * person points to, and an answer can hold these words.
 */
function withoutFiles(words: string): string {
  return words.replace(/(\([<`]?|file:)(?=\/|[A-Za-z]:[\\/])/g, "$1 ");
}

function summarizePromptForReply(prompt: string): string {
  const flat = prompt.replace(/\s+/g, " ").trim();
  if (flat.length <= 140) return flat;
  const slice = flat.slice(0, 137);
  const lastSpace = slice.lastIndexOf(" ");
  const cut = lastSpace > 80 ? slice.slice(0, lastSpace) : slice;
  return `${cut.replace(/[,;:\s]+$/, "")}…`;
}

/** One answer as it is, several with their questions, in order. */
export function formatAnswers(questions: Question[], answers: Record<string, string>): string {
  if (questions.length === 1) return answers[questions[0].id] ?? "";
  return questions
    .filter((q) => answers[q.id])
    .map((q, i) => `${i + 1}. ${summarizePromptForReply(q.prompt)}\n   Answer: ${answers[q.id].replace(/\r?\n/g, "\n   ")}`)
    .join("\n");
}
