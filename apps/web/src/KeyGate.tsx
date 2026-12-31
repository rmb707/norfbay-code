import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import { ApiError, errorText, jsonFetch } from "./api";
import { NorfBayMonogram } from "./components/NBCodeLogo";
import { PRIMARY, SECONDARY } from "./components/SettingsRows";
import { isHostedWebOrigin } from "./daemonTransport";
import { KEY_REFUSED, keepKey, key, onOtherTab } from "./key";

const ASK_AGAIN_MS = 2000;
/** From the code that a phone scans, or from `nb open`. */
const CODE = /^#allow=([0-9a-f]{32})$/;

/** Shows the app to a browser with a key, and to any other one how to get in. */
export function KeyGate({ children }: { children: ReactNode }) {
  const [isIn, setIsIn] = useState(() => isHostedWebOrigin() || (!!key() && !CODE.test(window.location.hash)));
  const wasIn = useRef(isIn);
  useEffect(() => {
    if (isHostedWebOrigin()) return;
    const onRefused = () => setIsIn(false);
    // The address of a tab that is open already changes without loading it.
    const onHash = () => CODE.test(window.location.hash) && window.location.reload();
    window.addEventListener(KEY_REFUSED, onRefused);
    window.addEventListener("hashchange", onHash);
    return () => {
      window.removeEventListener(KEY_REFUSED, onRefused);
      window.removeEventListener("hashchange", onHash);
    };
  }, []);
  const enter = useCallback(() => {
    // What the app had open is of no use any more.
    if (wasIn.current) window.location.reload();
    else {
      wasIn.current = true;
      setIsIn(true);
    }
  }, []);
  return isIn ? children : <GetIn onIn={enter} />;
}

interface Asked {
  state: "allowed" | "waiting" | "refused";
  key: string;
  number: string;
  /** This browser's device, as the computer calls it. */
  name: string;
  is_here: boolean;
}

const post = <T,>(path: string, body: object = {}) => jsonFetch<T>(path, { method: "POST", body: JSON.stringify(body) });

let taking: Promise<boolean> | undefined;

/** A Programs grant admits the app but does not approve this browser. */
async function admittedByPrograms() {
  try {
    const review = await jsonFetch<{ own_programs?: boolean | null }>("/api/device-requests", { cache: "no-store" });
    return review.own_programs === null;
  } catch (e) {
    // The local owner window does not have a remote browser grant.
    if (e instanceof ApiError && (e.status === 403 || e.status === 404)) return false;
    throw e;
  }
}

/** Keep an explicit approval, but redeem a link when admission is only automatic. */
const takeCode = () =>
  (taking ??= (async () => {
    const code = CODE.exec(window.location.hash)?.[1];
    if (!code) return false;
    window.history.replaceState(null, "", window.location.pathname + window.location.search);
    const health = key() ? await jsonFetch<{ allowed?: boolean; trusted_by_owner?: boolean }>("/api/health") : null;
    if (!health?.allowed || health.trusted_by_owner || await admittedByPrograms()) keepKey((await post<{ key: string }>("/api/key/redeem", { code })).key);
    if (health?.trusted_by_owner) {
      void import("./notices/device").then(m => m.refreshApprovedNotices())
        .catch(e => console.warn("Could not refresh notifications after approval", e));
    }
    return true;
  })());

function GetIn({ onIn }: { onIn: () => void }) {
  const [asked, setAsked] = useState<Asked | null>(null);
  const [problem, setProblem] = useState("");
  const [opened, setOpened] = useState(false);
  const [round, setRound] = useState(0);

  useEffect(() => {
    let over = false;
    let timer = 0;
    const ask = async () => {
      window.clearTimeout(timer);
      try {
        const next = await post<Asked>("/api/key/ask", { key: key() });
        if (over) return;
        if (next.state === "allowed") {
          if (next.key && next.key !== key()) keepKey(next.key);
          return onIn();
        }
        setAsked(next);
        // After a no, only someone who wants it asks again.
        if (next.state === "refused") return;
        // It works as soon as someone says yes.
        if (next.key !== key()) keepKey(next.key);
      } catch (e) {
        if (over) return;
        setProblem(errorText(e));
      }
      timer = window.setTimeout(ask, ASK_AGAIN_MS);
    };
    takeCode().then(
      (isIn) => (isIn ? onIn() : ask()),
      (e) => {
        setProblem(errorText(e));
        return ask();
      },
    );
    const stopListening = onOtherTab(() => void ask());
    return () => {
      over = true;
      window.clearTimeout(timer);
      stopListening();
    };
  }, [onIn, round]);

  const open = async () => {
    setProblem("");
    try {
      await post("/api/key/open");
      setOpened(true);
    } catch (e) {
      setProblem(errorText(e));
    }
  };

  const refused = asked?.state === "refused";
  return (
    <main data-get-in={asked?.state ?? "asking"} className="flex h-full items-center justify-center overflow-y-auto bg-[var(--bg)] p-4 text-[var(--fg)]">
      <section className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5 text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
        <NorfBayMonogram className="h-5 w-7 text-[var(--fg)]" />
        {asked && (
          <>
            <h1 className="text-[18px] leading-snug font-semibold tracking-[-0.02em] text-[var(--fg)]">
              {refused ? "Your computer said no" : asked.is_here ? "Let this browser use NB Code" : "Allow this device on your computer"}
            </h1>
            {refused ? (
              asked.is_here ? (
                <p>
                  Someone chose “Don’t allow”, or other programs on this computer ask all the time. To get in now, run{" "}
                  <code className="font-mono text-[var(--fg)]">nb open</code> in a terminal here. Without that command, choose “Don’t
                  allow” for the others in an NB Code window that is open already, in Settings, Phone and tablet, and ask again.
                </p>
              ) : (
                <p>
                  Someone chose “Don’t allow” there, or too many pages asked at once. Ask again in ten minutes, or scan the code in
                  NB Code on the computer: Settings, Phone and tablet.
                </p>
              )
            ) : asked.is_here ? (
              <p>Every browser is let in once, because NB Code can run commands on this computer.</p>
            ) : (
              <>
                <p>NB Code asks about “{asked.name}” there. Choose Allow if it shows this number:</p>
                <Number>{asked.number}</Number>
                <p>No question there? Open NB Code on the computer. The code in its Settings, Phone and tablet, lets you in too.</p>
              </>
            )}
            <div className="flex flex-wrap gap-2">
              {asked.is_here && <button type="button" data-open-here="true" onClick={() => void open()} className={PRIMARY}>Open NB Code</button>}
              {refused && <button type="button" data-ask-again="true" onClick={() => setRound(round + 1)} className={SECONDARY}>Ask again</button>}
            </div>
            {asked.is_here && !refused && (
              <p role="status">
                {opened ? (
                  "NB Code opened in your usual browser. If that is this one, this page follows by itself."
                ) : (
                  <>Not your usual browser? In an NB Code window that is open already, go to Settings, Phone and tablet, and allow the one that shows <strong data-number-here="true" className="font-mono text-[var(--fg)]">{asked.number}</strong>.</>
                )}
              </p>
            )}
          </>
        )}
        {!asked && !problem && <p role="status">Opening NB Code…</p>}
        {problem && <p role="alert" className="text-[var(--danger)]">{problem}</p>}
      </section>
    </main>
  );
}

function Number({ children }: { children: string }) {
  return <p data-number="true" className="py-1 text-center font-mono text-[34px] leading-none font-semibold tracking-[0.18em] text-[var(--fg)]">{children}</p>;
}
