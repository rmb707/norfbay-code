import { useEffect, useRef, useState } from "react";
import { rawUrl, type OpenedFile } from "./fileApi";
import { Message, OpenOutside } from "./previews";
import { readWord } from "./word";

/** A Word file to read. Its own app shows the pages as they print. */
export default function WordPages({ file, scale, onOpen }: { file: OpenedFile; scale: number; onOpen: () => void }) {
  const words = useRef<HTMLDivElement>(null);
  const [state, setState] = useState<"reading" | "shown" | "empty" | "broken">("reading");
  useEffect(() => {
    let current = true;
    setState("reading");
    readWord(rawUrl(file.path, file.version)).then(
      (all) => {
        if (!current) return;
        const isEmpty = !all.textContent?.trim() && !all.querySelector("img");
        words.current?.replaceChildren(all);
        setState(isEmpty ? "empty" : "shown");
      },
      () => current && setState("broken"),
    );
    return () => {
      current = false;
    };
  }, [file.path, file.version]);
  return (
    <>
      {state === "reading" && <Message title={`Opening ${file.name}…`} />}
      {(state === "broken" || state === "empty") && (
        <Message title={state === "empty" ? "This document has no text." : "This document can’t be shown here."}>
          <OpenOutside onOpen={onOpen} />
        </Message>
      )}
      <div tabIndex={0} role="region" aria-label={file.name} hidden={state !== "shown"} className="h-full min-h-0 overflow-y-auto px-4 py-6 focus-visible:outline-none">
        <div ref={words} data-word-document="true" style={{ zoom: scale }} className="nb-word mx-auto max-w-3xl" />
      </div>
    </>
  );
}
