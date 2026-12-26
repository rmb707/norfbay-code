import { useEffect, useState } from "react";
import { History, Loader2 } from "lucide-react";
import { api, errorText } from "../api";
import type { Backup, StorageStatus } from "../types";
import { ActionDialog } from "./ActionDialog";
import { SettingsGroup, SettingsRow } from "./SettingsRows";

function size(bytes: number): string {
  const [value, unit] = bytes >= 1e9 ? [bytes / 1e9, "gigabyte"] : [bytes / 1e6, "megabyte"];
  return new Intl.NumberFormat(undefined, { style: "unit", unit, maximumFractionDigits: 1 }).format(value);
}

const backupDate = (iso: string) =>
  new Date(iso).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

const chatCount = (n: number) => `${n.toLocaleString()} chat${n === 1 ? "" : "s"}`;

const nameOf = (backup: Backup) => backup.path.split("/").at(-1)!;

const Path = ({ children }: { children: string }) => <span className="break-all font-mono">{children}</span>;

function RestoreDialog({ backup, now, reload, onClose }: { backup: Backup; now: StorageStatus; reload: () => Promise<void>; onClose: () => void }) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const stopWork = now.working > 0;

  const restore = async () => {
    setBusy(true);
    setError("");
    try {
      // Every window loads again when it is done.
      await api.restoreBackup(nameOf(backup), stopWork);
      onClose();
    } catch (e) {
      setError(errorText(e));
      await reload();
      setBusy(false);
    }
  };

  return (
    <ActionDialog
      title="Restore this backup?"
      icon={<History className="h-4 w-4 text-[var(--accent)]" />}
      busy={busy}
      onClose={onClose}
      footer={
        <button
          type="button"
          data-restore-confirm
          disabled={busy}
          onClick={() => void restore()}
          className="inline-flex h-8 items-center gap-1.5 rounded-lg bg-[var(--accent)] px-3 font-medium text-[var(--accent-fg)] disabled:opacity-50"
        >
          {busy && <Loader2 className="h-3.5 w-3.5 animate-spin" />}
          {busy ? "Restoring…" : stopWork ? "Stop and restore" : "Restore"}
        </button>
      }
    >
      <p className="font-medium">
        NB Code goes back to {backupDate(backup.created_at)}. It had {chatCount(backup.chats ?? 0)} then
        {now.chats !== null && ` and has ${now.chats.toLocaleString()} now`}.
      </p>
      <ul className="list-disc space-y-1 pl-4 text-[var(--fg-muted)]">
        <li>What you have now is saved as a backup first. You can restore that one too, for 30 days.</li>
        <li>Projects, chats and automations go back. Your project folders, settings and keys stay as they are.</li>
        <li>Files attached to a chat you deleted don't come back.</li>
      </ul>
      {stopWork && (
        <p className="text-[var(--warning)]">
          {now.working === 1 ? "1 agent is working. Restoring stops it." : `${now.working} agents are working. Restoring stops them.`}
        </p>
      )}
      {error && <p role="alert" className="whitespace-pre-wrap break-words text-[var(--danger)]">{error}</p>}
    </ActionDialog>
  );
}

/** Where the chats are kept, their daily backups, and what happened to a damaged file. */
export function StorageSettingsSection() {
  const [storage, setStorage] = useState<StorageStatus | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [restoring, setRestoring] = useState<Backup | null>(null);

  const load = () => api.storage().then(setStorage, (e) => setError(errorText(e)));
  useEffect(() => void load(), []);

  const backUp = async () => {
    setBusy(true);
    setError("");
    try {
      await api.backUpNow();
    } catch (e) {
      setError(errorText(e));
    }
    await load();
    setBusy(false);
  };

  const problem = error || (storage?.backup_problem && `The last backup failed: ${storage.backup_problem}`);
  const recovery = storage?.recovery;

  return (
    <SettingsGroup
      title="Chats and backups"
      hint="NB Code copies your chats every day and keeps the newest two copies. Copies made before a restore stay for 30 days. All files are on the computer that runs NB Code."
      action={
        <button
          type="button"
          disabled={busy}
          onClick={() => void backUp()}
          className="rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)] disabled:opacity-50 touch:min-h-11"
        >
          {busy ? "Backing up…" : "Back up now"}
        </button>
      }
    >
      {recovery && (
        <SettingsRow
          label={
            <span className="text-[var(--warning)]">
              {recovery.restored
                ? `The chats file was damaged. The backup from ${backupDate(recovery.restored.created_at)} took its place, so anything newer is missing.`
                : "The chats file was damaged and there was no backup, so the list started empty."}
            </span>
          }
          hint={
            <>
              The damaged file is kept: <Path>{recovery.damaged_file}</Path>
            </>
          }
        />
      )}
      {storage?.unread_settings.map((file) => (
        <SettingsRow
          key={file}
          label={<span className="text-[var(--warning)]">The settings file was damaged. Everything that could still be read was kept.</span>}
          hint={
            <>
              The damaged file is kept: <Path>{file}</Path>
            </>
          }
        />
      ))}
      <SettingsRow label="Chats" hint={storage?.file && <Path>{storage.file}</Path>}>
        <span className="text-[11.5px] tabular-nums text-[var(--fg-muted)]">
          {storage ? `${storage.chats === null ? "" : `${chatCount(storage.chats)}, `}${storage.bytes === null ? "Unknown size" : size(storage.bytes)}` : "Loading…"}
        </span>
      </SettingsRow>
      {storage?.backups.map((backup) => (
        <SettingsRow
          key={backup.path}
          label={`${backup.before_restore ? "Before the restore on" : "Backup from"} ${backupDate(backup.created_at)}`}
          hint={
            <>
              <span className="tabular-nums">
                {backup.chats === null ? "Can't be read" : chatCount(backup.chats)}, {size(backup.bytes)}
              </span>
              <br />
              <Path>{backup.path}</Path>
            </>
          }
        >
          {backup.chats !== null && (
            <button
              type="button"
              data-restore-backup={nameOf(backup)}
              aria-label={`Restore… ${backupDate(backup.created_at)}`}
              disabled={busy}
              onClick={() => void load().then(() => setRestoring(backup))}
              className="-mr-2.5 rounded-lg px-2.5 py-1.5 text-[11px] font-medium text-[var(--accent)] transition hover:bg-[var(--accent-soft)] disabled:opacity-50 touch:min-h-11"
            >
              Restore…
            </button>
          )}
        </SettingsRow>
      ))}
      {storage?.backups.length === 0 && !busy && <SettingsRow label="No backup yet" />}
      {problem && (
        <p role="alert" className="px-3.5 py-2.5 text-[11.5px] text-[var(--danger)]">
          {problem}
        </p>
      )}
      {restoring && storage && <RestoreDialog backup={restoring} now={storage} reload={load} onClose={() => setRestoring(null)} />}
    </SettingsGroup>
  );
}
