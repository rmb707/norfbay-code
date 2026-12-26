import { useEffect, useState } from "react";
import { api } from "../api";
import type { SandboxMode, SandboxStatus } from "../types";
import { sandboxStatusSummary } from "./SandboxMenu";
import type { HarnessConfig, Run } from "./SettingsModal";
import { ConfirmButton, SECONDARY, Segmented, SettingsGroup, SettingsRow } from "./SettingsRows";

export function SandboxSettings({
  harness,
  busy,
  run,
  save,
}: {
  harness: HarnessConfig;
  busy: boolean;
  run: Run;
  save: (patch: Partial<HarnessConfig>) => void;
}) {
  const [sandboxStatus, setSandboxStatus] = useState<SandboxStatus | null>(null);
  useEffect(() => {
    let alive = true;
    void api
      .sandboxStatus()
      .then((st) => {
        if (alive) setSandboxStatus(st);
      })
      .catch(() => {});
    return () => {
      alive = false;
    };
  }, []);

  const applyToAll = (mode: SandboxMode, message: string) =>
    void run(async () => {
      await api.applySandboxAll(mode);
    }, message);

  return (
    <SettingsGroup title="Sandbox">
      <SettingsRow
        label="Sandbox"
        hint="Agents and their commands write only in the project. They can't read your keys, but commands can read the sign-in of the agent that runs them, and if that is only in the Mac's keychain, they can read and change the rest there. They get no desktop and none of the programs that listen on this computer. For a database, name its port in the Sandbox menu under the message box"
      >
        <span
          data-settings-sandbox-status="true"
          data-sandbox-available={sandboxStatus ? String(sandboxStatus.available) : "unknown"}
          className={`inline-flex max-w-72 items-center gap-1.5 rounded-lg border border-[var(--border)] px-2.5 py-1 text-[11px] font-medium ${
            sandboxStatus
              ? sandboxStatus.available
                ? "text-[var(--success)]"
                : "text-[var(--warning)]"
              : "text-[var(--fg-muted)]"
          }`}
        >
          {sandboxStatusSummary(sandboxStatus)}
        </span>
      </SettingsRow>
      <SettingsRow
        label="What it doesn't stop"
        hint="Agents can read the rest of your files, such as a .env in the project and the sign-ins of other agents. Connected servers, web pages they open and chats on another computer run outside of it. What they write in the project can run without it when you start it yourself"
      />
      <SettingsRow
        label="Sandbox for new projects"
        hint="Projects you already have keep theirs. Offline is only for models that NB Code runs itself"
      >
        <Segmented<SandboxMode>
          label="Sandbox for new projects"
          value={harness.default_sandbox_mode ?? "off"}
          options={[
            ["off", "Off"],
            ["workspace_write", "Workspace"],
            ["workspace_write_offline", "Offline"],
          ]}
          onChange={(default_sandbox_mode) => save({ default_sandbox_mode })}
        />
      </SettingsRow>
      <SettingsRow
        label="Sandbox of every project"
        hint="Changes all the projects you have now. With it, agents can't push over SSH or use other sign-ins"
      >
        <button
          type="button"
          disabled={busy}
          onClick={() => applyToAll("workspace_write", "Every project now uses the Workspace sandbox")}
          className={SECONDARY}
        >
          Workspace
        </button>
        <button
          type="button"
          disabled={busy}
          onClick={() => applyToAll("workspace_write_offline", "Every project now uses the Offline sandbox")}
          className={SECONDARY}
        >
          Offline
        </button>
        <ConfirmButton
          label="Turn off the sandbox in every project"
          question="Let agents reach all of your files, in every project?"
          confirm="Turn off"
          disabled={busy}
          onConfirm={() => applyToAll("off", "The sandbox is now off in every project")}
          className={`${SECONDARY} text-[var(--danger)]`}
        >
          Off
        </ConfirmButton>
      </SettingsRow>
    </SettingsGroup>
  );
}
