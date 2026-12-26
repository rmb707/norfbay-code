import { Copy, Download, ExternalLink, Files, FolderOpen, Link2, MessageSquarePlus } from "lucide-react";
import { useState, type ComponentProps, type MouseEvent } from "react";
import { api, errorText } from "../api";
import { fileUrl } from "../browser/attachFile";
import { copyText } from "../components/CopyButton";
import { MenuDivider, MenuItem } from "../components/RowMenu";
import { isHostedWebOrigin, isOnThisComputer } from "../daemonTransport";
import { MAC } from "../shortcuts";

export type Notify = (msg: string, options?: { tone?: "danger" }) => void;

/** Saves a file on the device that shows this page. */
async function saveCopy(path: string, name: string) {
  const link = document.createElement("a");
  link.download = name;
  link.href = fileUrl(path);
  // The website asks the computer itself, with its token. A link can't.
  if (isHostedWebOrigin()) {
    const answer = await fetch(link.href);
    if (!answer.ok) throw new Error(answer.status === 404 ? "The file is gone." : `The computer answered ${answer.status}.`);
    link.href = URL.createObjectURL(await answer.blob());
    window.setTimeout(() => URL.revokeObjectURL(link.href), 60_000);
  }
  link.click();
}

/** A link that saves a file on the device that shows this page. */
export function SaveLink({ path, name, children, ...link }: { path: string; name: string } & ComponentProps<"a">) {
  const [problem, setProblem] = useState<string | null>(null);
  const save = (event: MouseEvent) => {
    if (!isHostedWebOrigin()) return;
    event.preventDefault();
    setProblem(null);
    saveCopy(path, name).catch((err) => setProblem(`Could not save ${name}: ${errorText(err)}`));
  };
  return (
    <a {...link} href={fileUrl(path)} download={name} onClick={save}>
      {problem ? <span role="alert">{problem}</span> : children}
    </a>
  );
}

/** What can be done with a file besides reading it, for the menu of an open file and that of a link to one. */
export function FileItems({ path, relative, from = window, onNotify }: {
  path: string;
  /** From the project's folder, as it is written in a message. */
  relative: string;
  /** The window whose message box is meant. */
  from?: Window;
  onNotify: Notify;
}) {
  const name = path.split(/[/\\]/).pop() || path;
  const here = isOnThisComputer();
  const act = (what: string, does: () => Promise<string>) => () =>
    void does().then(
      (done) => done && onNotify(done),
      (err) => onNotify(`Could not ${what} ${name}: ${errorText(err)}`, { tone: "danger" }),
    );
  const copy = (text: string) => act("copy", async () => {
    if (!(await copyText(text))) throw new Error("this browser did not allow it");
    return "Copied the path";
  });
  const open = (reveal: boolean) => act("open", async () => ((await api.openPath(path, reveal)).revealed ? `Showing ${name} in its folder` : `Opened ${name}`));
  return (
    <>
      <MenuItem icon={MessageSquarePlus} onSelect={() => from.dispatchEvent(new CustomEvent("nb-composer-insert", { detail: { text: `\`${relative}\` `, append: true } }))}>
        Add to message
      </MenuItem>
      <MenuDivider />
      {here && MAC ? (
        <MenuItem icon={Files} data-file-copy="true" onSelect={act("copy", async () => (await api.copyFile(path), `Copied ${name}. Paste it in a folder, a mail or a chat.`))}>
          Copy file
        </MenuItem>
      ) : (
        <MenuItem icon={Download} data-file-download="true" onSelect={act("save", async () => (await saveCopy(path, name), ""))}>Save on this device</MenuItem>
      )}
      <MenuItem icon={Copy} onSelect={copy(relative)}>Copy path</MenuItem>
      {relative !== path && <MenuItem icon={Link2} onSelect={copy(path)}>Copy full path</MenuItem>}
      {here && (
        <>
          <MenuDivider />
          <MenuItem icon={FolderOpen} onSelect={open(true)}>Show in its folder</MenuItem>
          <MenuItem icon={ExternalLink} onSelect={open(false)}>Open with its own app</MenuItem>
        </>
      )}
    </>
  );
}
