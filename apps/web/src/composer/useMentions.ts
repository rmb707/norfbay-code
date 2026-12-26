import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { errorText } from "../api";
import type { Draft } from "./drafts";
import { findMentions, TRIGGERS, type Found, type MentionContext } from "./mentions";
import { activeMention } from "./text";
import { applyEdit } from "./typing";

/** The list that opens after `@`, with agents, files, threads, models and saved prompts, and after `#`, with pull requests, issues and Linear. */
export function useMentions({
  draft,
  caret,
  context,
  change,
  box,
}: {
  draft: Draft;
  caret: number;
  context: MentionContext;
  change: (next: (draft: Draft) => Partial<Draft>) => void;
  box: React.RefObject<HTMLTextAreaElement | null>;
}) {
  const active = useMemo(() => activeMention(draft.text, caret, TRIGGERS), [draft.text, caret]);
  const [dismissed, setDismissed] = useState<number | null>(null);
  const [found, setFound] = useState<{ for: string; picks: Found[]; error?: string } | null>(null);
  const contextRef = useRef(context);
  contextRef.current = context;
  /** What was typed when Enter came before the list. */
  const hurried = useRef<string | null>(null);

  const looking = active !== null && active.start !== dismissed;
  const wanted = looking ? `${context.root}\n${active.trigger}${active.query}` : null;
  const number = active?.trigger === "#";
  // `#` is also a heading, so nothing is said where nothing is found. The list of pull requests says why GitHub can't be asked.
  const isOpen = looking && (!number || Boolean(found?.picks.length));
  useEffect(() => {
    hurried.current = null;
    if (!wanted || !active) {
      setFound(null);
      if (!active) setDismissed(null);
      return;
    }
    let current = true;
    const timer = window.setTimeout(() => {
      findMentions(active.trigger, active.query, contextRef.current).then(
        (picks) => current && setFound({ for: wanted, picks }),
        (e) => current && setFound({ for: wanted, picks: [], error: errorText(e) }),
      );
    }, number && active.query ? 220 : 65);
    return () => {
      current = false;
      window.clearTimeout(timer);
    };
  }, [wanted, active === null]);

  const pick = useCallback(
    ({ text: words, mention, caret: at, prompt }: Found) => {
      const el = box.current;
      if (!el || !active) return;
      let text = words;
      if (mention) {
        // Two threads can have the same title.
        let label = mention.label;
        for (let n = 2; draft.mentions.some((m) => m.label === label && m.href !== mention.href); n++) label = `${mention.label} ${n}`;
        text = `@${label}`;
        change(({ mentions }) => ({ mentions: [...mentions.filter((m) => m.label !== label), { ...mention, label }] }));
      }
      const space = prompt || /^\s/.test(draft.text.slice(active.end)) ? "" : " ";
      applyEdit(el, { start: active.start, end: active.end, text: `${text}${space}`, select: active.start + (at ?? text.length + 1) });
      // Text that begins like a mention itself doesn't open the list again.
      setDismissed(active.start);
    },
    [active, box, change, draft],
  );

  useEffect(() => {
    if (!found || found.for !== hurried.current) return;
    hurried.current = null;
    if (found.picks.length > 0) pick(found.picks[0]);
  }, [found]);

  return {
    isOpen,
    /** The list still belongs to what was typed before. */
    busy: isOpen && found?.for !== wanted,
    /** A number typed in full, after which Enter sends the message. */
    finished: number && /^(?:[a-z]\w*-)?\d+$/i.test(active.query),
    picks: isOpen ? (found?.picks ?? []) : [],
    empty: found?.error ? `Could not look: ${found.error}` : "Nothing matches",
    label: number ? "Pull requests and issues" : "Agents, files, threads, models and prompts",
    pick,
    /** Takes the best match as soon as there is one, for someone who types faster than the list. */
    pickWhenFound: () => (hurried.current = wanted),
    close: () => setDismissed(active?.start ?? null),
    drop: (key: string) => setFound((cur) => cur && { ...cur, picks: cur.picks.filter((it) => it.key !== key) }),
  };
}
