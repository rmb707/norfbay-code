import { useEffect, useRef, useState } from "react";
import { errorText, jsonFetch } from "../api";
import { gigabytes, memoryNote } from "../localModels";
import type { ModelMemory } from "../types";
import { FIELD, SECONDARY } from "./SettingsRows";

type Download = { model: string; now: "downloading" | "done" | "stopped" | "failed"; done: number; size: number; error: string | null };
type Look = { is_ollama: boolean; download: Download | null };

/** Downloads a model with the Ollama on this computer. Shows nothing for any other server. */
export function OllamaDownload({ providerId, onDone }: { providerId: string; onDone: () => void }) {
  const path = `/api/providers/${encodeURIComponent(providerId)}/ollama`;
  const [look, setLook] = useState<Look | null>(null);
  const [name, setName] = useState("");
  const [found, setFound] = useState<{ model: string; memory: ModelMemory } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const latest = useRef(onDone);
  latest.current = onDone;
  const download = look?.download;
  const running = download?.now === "downloading";

  useEffect(() => {
    void jsonFetch<Look>(path).then(setLook, () => {});
  }, [path]);

  useEffect(() => {
    if (!running) return;
    let left = false;
    let timer = 0;
    const ask = async () => {
      const now = await jsonFetch<Look>(path).catch(() => null);
      if (left) return;
      if (now?.download) {
        setLook(now);
        if (now.download.now === "done") latest.current();
      }
      timer = window.setTimeout(ask, 1000);
    };
    timer = window.setTimeout(ask, 1000);
    return () => {
      left = true;
      window.clearTimeout(timer);
    };
  }, [path, running]);

  if (!look?.is_ollama) return null;

  const act = async (work: () => Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      await work();
    } catch (e) {
      setError(errorText(e));
    } finally {
      setBusy(false);
    }
  };
  const start = () => act(async () => {
    setLook(await jsonFetch<Look>(path, { method: "POST", body: JSON.stringify({ model: found!.model }) }));
    setFound(null);
    setName("");
  });
  const stop = () => act(async () => {
    await jsonFetch(path, { method: "DELETE" });
    setLook(await jsonFetch<Look>(path));
  });

  if (running) {
    const part = Math.min(100, Math.floor((download.done / download.size) * 100));
    const text = part === 100 ? `Checking ${download.model}…` : `Downloading ${download.model}, ${gigabytes(download.done)} of ${gigabytes(download.size)}`;
    return (
      <div data-ollama-download className="space-y-2">
        <div className="flex items-center justify-between gap-3">
          <p className="min-w-0 tabular-nums [overflow-wrap:anywhere]">{text}</p>
          <button type="button" disabled={busy} onClick={() => void stop()} className={SECONDARY}>Stop</button>
        </div>
        <div role="progressbar" aria-label={`Downloading ${download.model}`} aria-valuenow={part} aria-valuemin={0} aria-valuemax={100} className="h-1 overflow-hidden rounded-full bg-[var(--surface-active)]">
          <div className="h-full rounded-full bg-[var(--accent)] transition-[width] duration-200" style={{ width: `${part}%` }} />
        </div>
        {error && <p role="alert" className="text-[var(--danger)]">{error}</p>}
      </div>
    );
  }
  const ended = download && {
    done: `${download.model} is downloaded.`,
    stopped: `Stopped. Ollama keeps what it has of ${download.model}, and downloading it again goes on from there.`,
    failed: `${download.model} was not downloaded. ${download.error ?? ""}`,
    downloading: "",
  }[download.now];
  return (
    <form
      data-ollama-download
      className="space-y-2"
      onSubmit={(e) => {
        e.preventDefault();
        void act(async () => setFound(await jsonFetch(`${path}/size?model=${encodeURIComponent(name.trim())}`)));
      }}
    >
      <label htmlFor={`ollama-${providerId}`} className="block font-medium text-[var(--fg)]">Download a model</label>
      <div className="flex flex-wrap items-center gap-2">
        <input
          id={`ollama-${providerId}`}
          value={name}
          autoCapitalize="off"
          autoCorrect="off"
          spellCheck={false}
          placeholder="Name and tag"
          onChange={(e) => {
            setName(e.target.value);
            setFound(null);
          }}
          className={`${FIELD} flex-1 basis-40`}
        />
        <button type="submit" disabled={busy || !name.trim()} className={SECONDARY}>Show size</button>
      </div>
      {found ? (
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p role="status" className="min-w-0 [overflow-wrap:anywhere]">{found.model}: {memoryNote(found.memory)}</p>
          <button type="button" disabled={busy} onClick={() => void start()} className={SECONDARY}>Download {gigabytes(found.memory.size ?? 0)}</button>
        </div>
      ) : (
        <p>
          The names are on <a href="https://ollama.com/library" target="_blank" rel="noreferrer" className="text-[var(--accent)] hover:underline">ollama.com/library</a>.
          You see the size before anything is downloaded.
        </p>
      )}
      {error ? <p role="alert" className="text-[var(--danger)]">{error}</p> : ended && !found && <p role="status">{ended}</p>}
    </form>
  );
}
