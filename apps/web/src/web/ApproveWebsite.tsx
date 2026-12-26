/**
 * Asks the owner to allow the website, on the computer's own address. Only its owner can open that
 * page, and the website can't click on it.
 */
import { useEffect, useState } from "react";
import { ActionButton, Loading, useAction } from "../components/NBRouterWalletModal";
import { NorfBayMonogram } from "../components/NBCodeLogo";
import { approvedAddress } from "../daemonTransport";

async function approval<T>(init?: RequestInit): Promise<T> {
  const response = await fetch("/api/tailscale/website-approval", init);
  const answer = (await response.json().catch(() => null)) as (T & { error?: string }) | null;
  if (!response.ok || !answer) throw new Error(answer?.error ?? "NB Code didn't answer. Try again.");
  return answer;
}

/** The pairing this browser was given here before. Allowing the website again replaces it. */
const LAST_PAIRING_KEY = "nb-website-pairing";

/** Names this browser in the list of pairings, for example "Safari on iPhone". */
function browserName({ userAgent } = navigator): string {
  const find = (names: Array<[RegExp, string]>, other: string) => names.find(([pattern]) => pattern.test(userAgent))?.[1] ?? other;
  const browser = find([[/Edg/, "Edge"], [/Firefox|FxiOS/, "Firefox"], [/Chrome|CriOS/, "Chrome"], [/Safari/, "Safari"]], "Browser");
  const device = find([[/iPhone/, "iPhone"], [/iPad/, "iPad"], [/Android/, "Android"], [/Mac/, "Mac"], [/Windows/, "Windows"], [/Linux/, "Linux"]], "another device");
  return `${browser} on ${device}`;
}

export function ApproveWebsite({ state }: { state: string }) {
  const [website, setWebsite] = useState<string | null>(null);
  const { busy, run, notice } = useAction();
  const load = () => run("load", async () => setWebsite((await approval<{ website: string }>()).website));
  useEffect(() => void load(), []);

  const allow = () =>
    run("allow", async () => {
      const given = await approval<{ website: string; token: string; id: string }>({
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ label: browserName(), replaces: window.localStorage.getItem(LAST_PAIRING_KEY) }),
      });
      window.localStorage.setItem(LAST_PAIRING_KEY, given.id);
      window.location.replace(approvedAddress(given.website, given.token, state));
    });

  return (
    <main data-approve-website="true" className="flex h-full items-center justify-center overflow-y-auto bg-[var(--bg)] p-4 text-[var(--fg)]">
      <section className="w-full max-w-md space-y-4 rounded-2xl border border-[var(--border)] bg-[var(--surface)] p-5">
        <NorfBayMonogram className="h-5 w-7" />
        {!website && !notice && <Loading>Checking the request…</Loading>}
        {website && (
          <>
            <h1 className="text-[18px] font-semibold tracking-[-0.02em] break-words">Let {new URL(website).host} use this computer?</h1>
            <p className="rounded-lg bg-[var(--bg)] px-3 py-2.5 font-mono text-[12px] break-all">{window.location.host}</p>
            <p className="text-[12.5px] leading-relaxed text-[var(--fg-muted)]">
              It will show your projects and can run commands here. Allow it only if you just chose this computer on that website. It ends after 30 days, or when you remove it in Settings, Computers.
            </p>
          </>
        )}
        {notice}
        <div className="flex flex-wrap justify-end gap-2">
          <ActionButton onClick={() => window.location.replace(website ?? "/")}>{website ? "Don't allow" : "Open NB Code"}</ActionButton>
          {website ? (
            <ActionButton data-allow-website="true" tone="primary" busy={busy === "allow"} onClick={() => void allow()}>Allow</ActionButton>
          ) : (
            notice && <ActionButton tone="primary" busy={!!busy} onClick={() => void load()}>Try again</ActionButton>
          )}
        </div>
      </section>
    </main>
  );
}
