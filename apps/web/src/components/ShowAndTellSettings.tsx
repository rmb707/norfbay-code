import { useEffect, useState } from "react";
import { api, errorText } from "../api";
import { recordKeys } from "../keyboard/listen";
import { changeShow, shortcutOf, shortcutText, useShowAndTell } from "../show/showAndTell";
import { SECONDARY, SettingsGroup, SettingsRow } from "./SettingsRows";
import { Switch } from "./Switch";

export function ShowAndTellSettings() {
  const { status, setStatus, refresh } = useShowAndTell();
  const [recording, setRecording] = useState(false);
  const [problem, setProblem] = useState("");
  const enabled = status?.enabled;

  const attempt = async (action: () => Promise<unknown>) => {
    setProblem("");
    try {
      await action();
    } catch (err) {
      setProblem(errorText(err));
    }
  };
  const change = (to: Parameters<typeof changeShow>[0]) => attempt(async () => setStatus(await changeShow(to)));

  // Trouble comes and goes outside the page: the helper starts, or a permission is given in System Settings.
  useEffect(() => {
    if (!enabled) return;
    const timer = window.setInterval(refresh, 3000);
    return () => window.clearInterval(timer);
  }, [enabled, refresh]);

  useEffect(() => {
    if (!recording) return;
    return recordKeys((e) => {
      const keys = shortcutOf(e);
      if (!keys) return;
      setRecording(false);
      if (keys !== "escape" && keys !== "tab" && keys !== "shift+tab") void change({ shortcut: keys });
    });
  }, [recording]);

  const restart = () => attempt(async () => {
    await changeShow({ enabled: false });
    setStatus(await changeShow({ enabled: true }));
  });

  if (!status) return null;
  const { trouble } = status;
  const solve = trouble && {
    shortcut: ["Change shortcut", () => setRecording(true)] as const,
    screen_recording: ["Open System Settings", () => void attempt(() => api.computerOpenSettings("screen_recording"))] as const,
    // No route opens the Microphone settings. Starting again asks, where macOS was not answered yet.
    microphone: ["Try again", () => void restart()] as const,
    start: ["Try again", () => void restart()] as const,
  }[trouble.what];

  return (
    <SettingsGroup>
      <SettingsRow label="Show and tell" hint="Circle something in any app and tell the agent about it. NB Code takes a picture only when you draw.">
        <Switch label="Show and tell" value={status.enabled} onChange={(on) => void change({ enabled: on })} />
      </SettingsRow>
      <SettingsRow label="Shortcut" hint="Opens it over any app">
        <button
          type="button"
          data-show-shortcut
          aria-label={recording ? "Press the new shortcut, or Escape to keep the old one" : `Shortcut: ${shortcutText(status.shortcut)}. Change`}
          aria-pressed={recording}
          onClick={() => {
            setProblem("");
            setRecording(!recording);
          }}
          onBlur={() => setRecording(false)}
          className={`${SECONDARY} tabular-nums ${recording ? "border-[var(--accent)] bg-[var(--accent-soft)]" : ""}`}
        >
          {recording ? "Press the new shortcut" : shortcutText(status.shortcut)}
        </button>
      </SettingsRow>
      {(problem || (status.enabled && trouble)) && (
        <div role="alert" data-show-trouble className="flex flex-wrap items-center justify-between gap-2 px-3.5 py-2 text-[11.5px]">
          <span className="min-w-0 flex-[1_1_12rem] break-words text-[var(--danger)]">{problem || trouble?.text}</span>
          {!problem && solve && (
            <button type="button" onClick={solve[1]} className={SECONDARY}>
              {solve[0]}
            </button>
          )}
        </div>
      )}
    </SettingsGroup>
  );
}
