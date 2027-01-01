import { ProposedChange } from "../composer/ProposedChange";

/** A change that waits says after an empty line what is written. */
const CHANGE = /^(Wants to change [\s\S]*? It needs your approval because [^\n]*)\n\n([\s\S]+)$/;

/** Why an agent waits, with the command or tool it names shown as code. A command can have backticks of its own. */
export function ApprovalReason({ text, command }: { text: string; command?: string }) {
  if (command) {
    // Match the exact command, even when it contains backticks or the words of the explanation.
    const prefix = `Wants to run \`${command}\`.`;
    const shell = text.startsWith(prefix);
    const label = text.endsWith(command) ? text.slice(0, -command.length).trimEnd().replace(/:$/, "") : text;
    return (
      <>
        <span className="block font-semibold">{shell ? "Wants to run" : label}</span>
        <code className="my-1 block whitespace-pre-wrap text-[13px] text-[var(--fg)]">{command}</code>
        {shell && <span className="block whitespace-pre-wrap">{text.slice(prefix.length).trimStart()}</span>}
      </>
    );
  }
  const [, why, change] = CHANGE.exec(text) ?? [];
  if (change) {
    return (
      <>
        <ApprovalReason text={why} />
        <ProposedChange text={change} />
      </>
    );
  }
  const [, before, quoted, after] = /^((?:Wants to|You approved:) run )`([\s\S]*)`(|\. It needs your approval because [\s\S]*)$/.exec(text) ?? [];
  const parts = quoted === undefined ? text.split("`") : [before, quoted, ...after.split("`")];
  return parts.map((part, i) => (i % 2 ? <code key={i} className="rounded bg-[var(--code-bg)] px-1 py-px font-mono">{part}</code> : part));
}

/** What an approval sends to the agent in the person's name: the call by its number. The person sees what they approved. */
const APPROVED = /^\[Owner approved `[^`]*` \(call_digest `[^`]*`\): (Wants to [\s\S]*?)(?: It needs your approval because [\s\S]*)?\]\nProceed immediately/;

export function approvedCall(content: string) {
  return APPROVED.exec(content)?.[1].replace(/^Wants to /, "You approved: ").replace(/\.$/, "");
}
