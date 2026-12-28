import { useEffect, useId, useImperativeHandle, useLayoutEffect, useRef, useState, type ReactNode, type Ref } from "react";
import { ArrowUpRight, Search, Star } from "lucide-react";
import { api } from "../api";
import { MAC } from "../shortcuts";
import type { Place } from "../types";
import { shortAddress, toUrl } from "./address";
import { completion } from "./completion";
import type { PageTab } from "./PageTabs";
import { SiteIcon } from "./SiteIcon";

interface Choice {
  key: string;
  icon: ReactNode;
  title: string;
  about?: string;
  /** What the box shows while it is chosen. */
  text: string;
  run: () => void;
}

/** Where the address of a page stands, and where someone types another one or what they look for. */
export function AddressBox({ url, account, tabs, kept, onGo, onLeave, onShowTab, onKeep, ref }: {
  /** Of the page, or where it is on its way to. */
  url: string;
  account: string;
  /** The other open tabs. */
  tabs: PageTab[];
  /** The page is a bookmark. */
  kept: boolean;
  /** Both take the keyboard from here. */
  onGo: (url: string) => void;
  onLeave: () => void;
  onShowTab: (tab: PageTab) => void;
  onKeep: () => void;
  ref?: Ref<{ focus: () => void }>;
}) {
  const [editing, setEditing] = useState(false);
  const [typed, setTyped] = useState("");
  /** Filled in behind what was typed, and selected, so that the next key replaces it. */
  const [fill, setFill] = useState<{ rest: string; url: string } | null>(null);
  const [places, setPlaces] = useState<Place[] | null>(null);
  const [at, setAt] = useState(0);
  const box = useRef<HTMLInputElement>(null);
  const turn = useRef(0);
  const list = useId();
  useImperativeHandle(ref, () => ({ focus: () => box.current?.focus() }));

  const begin = () => {
    setEditing(true);
    setTyped(url);
  };
  const end = () => {
    turn.current++;
    setEditing(false);
    setFill(null);
    setPlaces(null);
  };
  // Focusing swaps in the full address, so select it once that is on screen.
  useEffect(() => {
    if (editing) box.current?.select();
  }, [editing]);
  useLayoutEffect(() => {
    if (fill) box.current?.setSelectionRange(typed.length, typed.length + fill.rest.length);
  }, [fill]);

  const type = (text: string, grew: boolean) => {
    const mine = ++turn.current;
    setTyped(text);
    setFill(null);
    setAt(0);
    if (!text.trim()) return setPlaces(null);
    api.browserPlaces(account, text).then(
      ({ places }) => {
        if (mine !== turn.current) return;
        setPlaces(places);
        if (grew) setFill(completion(text, places));
      },
      () => mine === turn.current && setPlaces([]),
    );
  };

  const meant = fill ? fill.url : toUrl(typed);
  const text = typed + (fill?.rest ?? "");
  const open: Choice[] = tabs
    .filter((tab) => tab.url && typed.trim().toLowerCase().split(/\s+/).every((word) => `${tab.url} ${tab.name}`.toLowerCase().includes(word)))
    .slice(0, 2)
    .map((tab) => ({ key: tab.key, icon: <ArrowUpRight className="h-3.5 w-3.5 shrink-0 text-[var(--accent)]" />, title: tab.name, about: "Go to this tab", text: tab.url, run: () => onShowTab(tab) }));
  const searches = !fill && toUrl(typed) !== typed.trim() && toUrl(typed).startsWith(toUrl("a b").slice(0, 20));
  const choices: Choice[] = places
    ? [
        {
          key: "typed",
          icon: searches ? <Search className="h-3.5 w-3.5 shrink-0 text-[var(--fg-muted)]" /> : <SiteIcon of={meant} />,
          title: text,
          about: searches ? "Search with Google" : undefined,
          text,
          run: () => onGo(meant),
        },
        ...open,
        ...places
          .filter((place) => place.url !== meant && !open.some((one) => one.text === place.url))
          .slice(0, 6)
          .map((place) => ({
            key: place.url,
            icon: <SiteIcon of={place.url} />,
            title: place.title || shortAddress(place.url),
            about: shortAddress(place.url),
            text: place.url,
            run: () => onGo(place.url),
          })),
      ]
    : [];

  return (
    <form
      onSubmit={(e) => {
        e.preventDefault();
        if (choices[at]) choices[at].run();
        else if (meant) onGo(meant);
      }}
      className="relative mx-1 min-w-0 flex-1 pointer-coarse:order-first pointer-coarse:mx-0 pointer-coarse:basis-full"
    >
      <input
        ref={box}
        role="combobox"
        aria-expanded={choices.length > 0}
        aria-controls={list}
        aria-activedescendant={choices.length > 0 ? `${list}-${at}` : undefined}
        aria-autocomplete="both"
        inputMode="url"
        autoCapitalize="off"
        autoComplete="off"
        autoCorrect="off"
        spellCheck={false}
        onFocus={begin}
        onBlur={end}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            e.stopPropagation();
            onLeave();
          } else if (choices.length > 0 && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
            e.preventDefault();
            setAt((at + (e.key === "ArrowDown" ? 1 : -1) + choices.length) % choices.length);
          }
        }}
        value={!editing ? shortAddress(url) : at > 0 ? choices[at].text : text}
        onChange={(e) => type(e.target.value, e.target.value.length > typed.length && !(e.nativeEvent as InputEvent).inputType?.startsWith("delete"))}
        aria-label="Address"
        placeholder="Search or enter an address"
        className={`h-7 w-full rounded-lg border border-[var(--border)] bg-[var(--bg)] pl-2.5 text-[12px] text-[var(--fg)] placeholder:text-[var(--fg-subtle)] focus:border-[var(--border-strong)] focus:outline-none pointer-coarse:h-10 ${url ? "pr-8" : "pr-2.5"}`}
      />
      {url && (
        <button
          type="button"
          aria-pressed={kept}
          aria-label="Bookmark this page"
          title={`${kept ? "Remove the bookmark" : "Bookmark this page"} (${MAC ? "⌘D" : "Ctrl+D"})`}
          onClick={onKeep}
          className="absolute right-1 top-1/2 flex h-5 w-5 -translate-y-1/2 items-center justify-center rounded text-[var(--fg-subtle)] hover:bg-[var(--surface-hover)] hover:text-[var(--fg)] pointer-coarse:h-9 pointer-coarse:w-9"
        >
          <Star className={`h-3.5 w-3.5 ${kept ? "fill-[var(--accent)] text-[var(--accent)]" : ""}`} />
        </button>
      )}
      {choices.length > 0 && (
        <ul id={list} role="listbox" aria-label="What you may mean" className="nb-glass-popover absolute left-0 top-full z-50 mt-1.5 w-full min-w-[min(320px,80vw)] rounded-2xl p-1.5 text-[12px] text-[var(--fg)]">
          {choices.map((choice, i) => (
            <li
              key={choice.key}
              id={`${list}-${i}`}
              role="option"
              aria-selected={i === at}
              // The keyboard stays in the box until the choice is made.
              onPointerDown={(e) => e.preventDefault()}
              onClick={choice.run}
              className={`flex cursor-default items-center gap-2.5 rounded-xl px-2.5 py-1.5 hover:bg-[var(--surface-hover)] touch:min-h-11 ${i === at ? "bg-[var(--surface-hover)]" : ""}`}
            >
              {choice.icon}
              <span className="min-w-0 max-w-[65%] shrink-0 truncate">{choice.title}</span>
              {choice.about && <span className="min-w-0 flex-1 truncate text-[11px] text-[var(--fg-subtle)]">{choice.about}</span>}
            </li>
          ))}
        </ul>
      )}
    </form>
  );
}
