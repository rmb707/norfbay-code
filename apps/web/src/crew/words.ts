import type { Hands, Proof } from "./crew";

/** What each kind of agent may do, in words for people. */
export const ROLE_WORDS: Record<Hands, { label: string; does: string }> = {
  look: { label: "Only look", does: "Reads, and tries things in a copy that is thrown away. On Linux and Windows this is a rule, not a lock" },
  change: { label: "Change files", does: "Works in a copy of its own, and you add the changes" },
  screens: { label: "Use a browser", does: "Clicks through pages and apps, and changes none of your files" },
};

/** What the app looks at after each task, and for whom that works. The daemon has the same (`Proof::fits`). */
export const PROOF_WORDS: Record<Proof, { label: string; does: string; fits: Hands[] }> = {
  failed_first: { label: "A test that failed before", does: "Run on the old code and on the new. It has to fail there and pass here", fits: ["change"] },
  works: { label: "A command that works now", does: "It passes with the change and not without it", fits: ["change"] },
  faster: { label: "A measurement", does: "Taken several times with the change and without it. The gain has to be more than it varies", fits: ["change"] },
  picture: { label: "A picture", does: "Made during the task and shown in the answer", fits: ["change", "screens"] },
  sources: { label: "Pages it opened", does: "Each link in the answer is compared with the pages it really opened", fits: ["look", "screens"] },
  disproved: { label: "A second agent that doubts it", does: "It tries to disprove each finding, and leaves out what doesn't hold", fits: ["look", "screens"] },
  checks: { label: "The usual checks", does: "The files and lines it names exist. After a change, the project's own checks and a second reader too", fits: ["look", "change", "screens"] },
};

export const proofsFor = (hands: Hands) => (Object.keys(PROOF_WORDS) as Proof[]).filter((proof) => PROOF_WORDS[proof].fits.includes(hands));
