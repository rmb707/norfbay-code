import { useEffect, useState } from "react";
import { jsonFetch } from "../api";
import { FIELD, SettingsRow } from "../components/SettingsRows";
import { MAC } from "../shortcuts";

type Mode = "off" | "on_power" | "always";
interface Harness {
  keep_awake?: Mode;
  /** The desktop app on a Mac does this one by itself. */
  keep_awake_while_open?: boolean;
}

export function KeepAwakeRow({ harness, save }: { harness: Harness; save: (patch: Harness) => void }) {
  const mode = harness.keep_awake ?? "off";
  const value = MAC && harness.keep_awake_while_open ? "open" : mode;
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (mode === "off") return setProblem(null);
    let gone = false;
    const look = () =>
      jsonFetch<{ problem: string | null }>("/api/keep-awake").then(
        (status) => !gone && setProblem(status.problem),
        () => {},
      );
    void look();
    const timer = window.setInterval(look, 5000);
    return () => {
      gone = true;
      window.clearInterval(timer);
    };
  }, [mode]);

  return (
    <SettingsRow
      label="Keep this computer awake"
      hint={problem ? <span className="text-[var(--danger)]">{problem}</span> : `Agents stop when it sleeps. The screen ${value === "open" ? "stays on too" : "can still turn off"}`}
    >
      <select
        aria-label="Keep this computer awake"
        value={value}
        onChange={(e) => {
          const next = e.target.value;
          save(next === "open" ? { keep_awake_while_open: true } : { keep_awake: next as Mode, keep_awake_while_open: false });
        }}
        className={FIELD}
      >
        <option value="off">Never</option>
        <option value="on_power">While agents work, if plugged in</option>
        <option value="always">While agents work</option>
        {MAC && <option value="open">While the desktop app is open</option>}
      </select>
    </SettingsRow>
  );
}
