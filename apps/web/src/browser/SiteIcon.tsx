import { useEffect, useState } from "react";
import { Globe } from "lucide-react";

const pictures = new Map<string, Promise<string>>();
const MAX_SITE_ICONS = 64;

/** Evicts the oldest cached icon blob URL once the cap is exceeded so long sessions don't leak blobs. */
export function rememberIcon(
  cache: Map<string, Promise<string>>,
  name: string,
  loads: Promise<string>,
  limit = MAX_SITE_ICONS,
  revoke: (url: string) => void = (url) => URL.revokeObjectURL(url),
): Promise<string> {
  cache.delete(name);
  cache.set(name, loads);
  while (cache.size > limit) {
    const oldest = cache.keys().next().value;
    if (oldest === undefined) break;
    const evicted = cache.get(oldest);
    cache.delete(oldest);
    if (evicted) void evicted.then((url) => url.startsWith("blob:") && revoke(url));
  }
  return loads;
}

/** Asks for each picture once. */
function load(name: string, from: string, again: boolean): Promise<string> {
  const known = pictures.get(name);
  if (known) {
    pictures.delete(name);
    pictures.set(name, known);
    return known;
  }
  const loads = fetch(from).then(
    async (answer) => (answer.ok ? URL.createObjectURL(await answer.blob()) : ""),
    () => "",
  );
  rememberIcon(pictures, name, loads);
  if (again) void loads.then((picture) => picture || pictures.delete(name));
  return loads;
}

/** The small picture of a website: that of an open page's tab, or the one that was kept for a page someone was on. */
export function SiteIcon({ of, session, className = "h-3.5 w-3.5" }: { of: string; session?: string; className?: string }) {
  const [picture, setPicture] = useState("");
  useEffect(() => {
    let done = false;
    setPicture(of.startsWith("data:") ? of : "");
    if (!of || of.startsWith("data:") || !URL.canParse(of)) return;
    const loads = session
      ? load(of, `/api/browser/sessions/${encodeURIComponent(session)}/icon?of=${encodeURIComponent(of)}`, false)
      : load(`of ${new URL(of).origin}`, `/api/browser/places/icon?of=${encodeURIComponent(of)}`, true); // It may come later.
    void loads.then((loaded) => !done && setPicture(loaded));
    return () => void (done = true);
  }, [of]);
  return picture ? (
    <img src={picture} alt="" draggable={false} onError={() => setPicture("")} className={`${className} shrink-0 rounded-[3px] object-contain`} />
  ) : (
    <Globe className={`${className} shrink-0 text-[var(--fg-subtle)]`} />
  );
}
