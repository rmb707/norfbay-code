import { type ReactNode, useCallback, useEffect, useState } from "react";
import { Loader2, LockKeyhole } from "lucide-react";
import { COMPANY_CLOSED, errorText } from "../api";
import { Failure, PRIMARY } from "../pulls/parts";
import { company, type Company, openSignIn } from "./company";

/** Shows the app, or a company's sign-in while nobody is signed in. */
export function CompanyGate({ children }: { children: ReactNode }) {
  const [about, setAbout] = useState<Company | null>(null);
  const closed = about?.closed ?? null;
  const look = useCallback(() => company.about().then(setAbout, () => {}), []);
  useEffect(() => {
    void look();
    window.addEventListener(COMPANY_CLOSED, look);
    return () => window.removeEventListener(COMPANY_CLOSED, look);
  }, [look]);
  // A window that nobody touches notices the end of a sign-in this way, and the new one that was made in a browser tab.
  const every = closed ? 2_000 : about?.sign_in ? 60_000 : 0;
  useEffect(() => {
    if (!every) return;
    const timer = window.setInterval(() => void look(), every);
    return () => window.clearInterval(timer);
  }, [every, look]);
  if (!about || !closed) return children;
  return <SignIn about={about} />;
}

function SignIn({ about }: { about: Company }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const begin = () => {
    setBusy(true);
    setError("");
    openSignIn().catch((e) => setError(errorText(e))).finally(() => setBusy(false));
  };
  return (
    <main data-company-sign-in="true" className="grid h-full place-items-center overflow-y-auto bg-[var(--bg)] p-6 text-[var(--fg)]">
      <div className="w-full max-w-sm space-y-4 text-center">
        <LockKeyhole aria-hidden="true" className="mx-auto h-7 w-7 text-[var(--fg-muted)]" />
        <h1 className="text-[17px] font-semibold">{about.problem ? "NB Code is closed" : `Sign in to ${about.name || "your company"}`}</h1>
        {about.problem ? (
          <Failure>{about.problem}</Failure>
        ) : (
          <>
            <p className="text-[13px] leading-relaxed text-[var(--fg-muted)]">
              Your company asks for this before NB Code can be used. The page of {hostOf(about.sign_in?.issuer)} opens in your browser.
            </p>
            {(error || about.failed) && <Failure>{error || about.failed}</Failure>}
            <button type="button" autoFocus disabled={busy} onClick={begin} className={`${PRIMARY} w-full`}>
              {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
              Sign in
            </button>
          </>
        )}
      </div>
    </main>
  );
}

export const hostOf = (address = "") => address.replace(/^https?:\/\//, "").split("/")[0];
