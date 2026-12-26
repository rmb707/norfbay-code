import { ProposedChange } from "../composer/ProposedChange";

/** A change that waits says after an empty line what is written. */
const CHANGE = /^(Wants to change [\s\S]*? It needs your approval because [^\n]*)\n\n([\s\S]+)$/;

/** Why an agent waits, with the command or tool it names shown as code. A command can have backticks of its own. */
export function ApprovalReason({ text }: { text: string }) {
  const [, why, change] = CHANGE.exec(text) ?? [];
  if (change) {
    return (
      <>
        <ApprovalReason text={why} />
        <ProposedChange text={change} />
      </>
    );
  }
  const [, before, command, after] = /^((?:Wants to|You approved:) run )`([\s\S]*)`(|\. It needs your approval because [\s\S]*)$/.exec(text) ?? [];
  const parts = command === undefined ? text.split("`") : [before, command, ...after.split("`")];
  return parts.map((part, i) => (i % 2 ? <code key={i} className="rounded bg-[var(--code-bg)] px-1 py-px font-mono">{part}</code> : part));
}

/** What an approval sends to the agent in the person's name: the call by its number. The person sees what they approved. */
const APPROVED = /^\[Owner approved `[^`]*` \(call_digest `[^`]*`\): (Wants to [\s\S]*?)(?: It needs your approval because [\s\S]*)?\]\nProceed immediately/;

export function approvedCall(content: string) {
  return APPROVED.exec(content)?.[1].replace(/^Wants to /, "You approved: ").replace(/\.$/, "");
}
