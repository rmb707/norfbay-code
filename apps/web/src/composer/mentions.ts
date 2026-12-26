import { Bot, CircleDot, Cpu, FileCode2, Folder, GitPullRequest, MessageSquare, ScrollText, Ticket } from "lucide-react";
import { api } from "../api";
import { crewNow, isOffered, mentionOf } from "../crew/crew";
import { modelIsAllowed, modelsOf } from "../modelChoices";
import { formatModelLabel, formatProviderName } from "../modelLabels";
import { ago, pullRequests, siteOf, type ListedRow } from "../pulls/pulls";
import { integrations } from "../integrations";
import { jira } from "../jira/jira";
import type { DiscoveredModel, ModelGovernanceConfig, ProviderInstanceConfig, SavedPrompt } from "../types";
import type { Mention } from "./drafts";
import type { Pick } from "./PickList";

export interface MentionThread {
  id: string;
  title: string;
  project: string;
  /** Threads of the open project come first. */
  here: boolean;
  updatedAt: string;
}

/** What the message box knows about where it stands. */
export interface MentionContext {
  projectId?: string;
  root?: string;
  threads: () => MentionThread[];
  providers: ProviderInstanceConfig[];
  modelsByProvider: Record<string, DiscoveredModel[]>;
  governance: ModelGovernanceConfig | null | undefined;
}

export interface Found extends Pick {
  section: string;
  /** How well it fits: 0 is what was typed exactly. */
  rank: number;
  /** What takes the place of the typed words. With a `mention`, the text is its `@Label`. */
  text: string;
  mention?: Mention;
  /** Where to go on writing in `text`, when that isn't its end. */
  caret?: number;
  prompt?: SavedPrompt;
}

/** One kind of thing a message can point to. The list opens for every trigger in `SOURCES`. */
export interface MentionSource {
  trigger: "@" | "#";
  find: (query: string, context: MentionContext) => Found[] | Promise<Found[]>;
}

/** How well a name fits what was typed, from 0 to 5, or null. `path` is where the name is found less directly. */
export function rankOf(query: string, name: string, path = ""): number | null {
  if (!query) return 3;
  // Titles have spaces, which end what is typed after "@".
  const wanted = query.toLowerCase().replace(/[-_\s]+/g, " ").trim();
  const said = name.toLowerCase().replace(/[-_\s]+/g, " ");
  if (said === wanted) return 0;
  if (said.startsWith(wanted)) return 1;
  const at = said.indexOf(wanted);
  if (at > 0) return /[\s./]/.test(said[at - 1]) ? 2 : 3;
  return `${path}/${name}`.toLowerCase().includes(query.toLowerCase()) ? 4 : null;
}

const best = (found: Found[], most: number) => found.sort((a, b) => a.rank - b.rank).slice(0, most);

const crew: MentionSource = {
  trigger: "@",
  find: (query, { projectId }) => {
    const found = crewNow().flatMap((member): Found[] => {
      const rank = isOffered(member, projectId) ? rankOf(query, member.name) : null;
      if (rank === null) return [];
      const mention = mentionOf(member);
      return [{ key: `agent:${member.id}`, section: "Your agents", icon: Bot, label: member.name, detail: member.does, rank, text: `@${mention.label}`, mention }];
    });
    return best(found, query ? 5 : 8);
  },
};

const files: MentionSource = {
  trigger: "@",
  find: async (query, { root }) => {
    if (!root) return [];
    const { files } = await api.searchWorkspaceFiles(root, query, query ? 12 : 5, Boolean(query));
    return files.map(({ name, rel_path, dir }): Found => ({
      key: `file:${rel_path}`,
      section: "Files",
      icon: rel_path.endsWith("/") ? Folder : FileCode2,
      label: name,
      detail: dir,
      rank: rankOf(query, name, dir) ?? 5,
      text: `@${rel_path}`,
    }));
  },
};

/** A label that can stand in the text and in a Markdown link. */
const plain = (title: string) => title.replace(/[[\]()@#\s]+/g, " ").trim().slice(0, 60).trim() || "thread";

const threads: MentionSource = {
  trigger: "@",
  find: (query, context) => {
    const found = context.threads().flatMap((thread): (Found & { thread: MentionThread })[] => {
      const rank = rankOf(query, thread.title, thread.project);
      if (rank === null) return [];
      const mention = { label: plain(thread.title), href: `nb-thread://${thread.id}` };
      return [{ key: `thread:${thread.id}`, section: "Threads", icon: MessageSquare, label: thread.title, detail: thread.project, rank, text: `@${mention.label}`, mention, thread }];
    });
    found.sort((a, b) => Number(b.thread.here) - Number(a.thread.here) || b.thread.updatedAt.localeCompare(a.thread.updatedAt));
    return best(found, query ? 5 : 4);
  },
};

const models: MentionSource = {
  trigger: "@",
  find: (query, { providers, modelsByProvider, governance }) => {
    // They fill the list without a word to go by.
    if (!query) return [];
    const found = providers.filter((p) => p.enabled && p.provider_tier !== "orchestrator").flatMap((provider) => {
      const by = formatProviderName(provider.id, provider.display_name);
      return modelsOf(provider, modelsByProvider[provider.id]).flatMap((model): Found[] => {
        const name = formatModelLabel(model.id, model.name);
        const rank = modelIsAllowed(governance, provider.id, model.id) ? rankOf(query, name, `${by}/${model.id}`) : null;
        if (rank === null) return [];
        const mention = { label: plain(name), href: `nb-model://${encodeURIComponent(provider.id)}/${encodeURIComponent(model.id)}` };
        return [{ key: `model:${provider.id}:${model.id}`, section: "Models", icon: Cpu, label: name, detail: by, rank, text: `@${mention.label}`, mention }];
      });
    });
    return best(found, 5);
  },
};

/** Read once for each time the list opens, not for each letter. */
let promptsRead: { root?: string; at: number; prompts: Promise<SavedPrompt[]> } | null = null;

export function forgetPrompts() {
  promptsRead = null;
}

const prompts: MentionSource = {
  trigger: "@",
  find: async (query, { root }) => {
    if (!promptsRead || promptsRead.root !== root || Date.now() - promptsRead.at > 15_000) {
      promptsRead = { root, at: Date.now(), prompts: api.savedPrompts(root).then((r) => r.prompts) };
    }
    const found = (await promptsRead.prompts).flatMap((prompt): Found[] => {
      const rank = rankOf(query, prompt.name, prompt.description);
      if (rank === null) return [];
      // The first place to fill in is where writing goes on.
      const blank = /\$(?:ARGUMENTS|1)/.exec(prompt.body);
      const text = blank ? prompt.body.replace(blank[0], "") : prompt.body;
      return [{ key: `prompt:${prompt.name}`, section: "Saved prompts", icon: ScrollText, label: prompt.name, detail: prompt.description, rank, text, caret: blank?.index, prompt }];
    });
    return best(found, query ? 5 : 3);
  },
};

/** Answers of the last minutes. Typing goes back and forth, and the sites count requests. */
const answers = new Map<string, { at: number; answer: Promise<unknown> }>();

function recent<T>(key: string, forMs: number, ask: () => Promise<T>): Promise<T> {
  const known = answers.get(key);
  if (known && Date.now() - known.at < forMs) return known.answer as Promise<T>;
  const answer = ask();
  answers.set(key, { at: Date.now(), answer });
  answer.catch(() => answers.delete(key));
  return answer;
}

/** After Jira or Linear was connected, switched off or removed. */
export const forgetIssues = () => answers.clear();

/** GitLab counts merge requests and issues apart, and writes the first ones `!5`. */
const numberOf = (row: ListedRow) => `${!row.issue && siteOf(row.url) === "GitLab" ? "!" : "#"}${row.number}`;

const numbers: MentionSource = {
  trigger: "#",
  find: async (query, { projectId }) => {
    if (!projectId) return [];
    const rows = await recent(`numbers ${projectId} ${query}`, 120_000, () => pullRequests.list(projectId, "all", "none", query));
    return rows.rows.slice(0, 12).map((row): Found => ({
      key: `number:${row.url}`,
      section: "Pull requests and issues",
      icon: row.issue ? CircleDot : GitPullRequest,
      label: `${numberOf(row)} ${row.title}`,
      detail: ago(row.updated_at),
      rank: 0,
      text: numberOf(row),
    }));
  },
};

/** An issue of Jira or Linear. `#WEB-42` stays in the text, and the agent gets what it says. */
const tracked = (section: string, key: string, title: string, status: string): Found => ({
  key: `${section}:${key}`,
  section,
  icon: Ticket,
  label: `${key} ${title}`,
  detail: status,
  rank: 0,
  text: `#${key}`,
});

const linearIssues: MentionSource = {
  trigger: "#",
  find: async (query) => {
    const { enabled, configured } = await recent("linear", 30_000, integrations.linear.status);
    if (!enabled || !configured) return [];
    // Before anything is typed, the ones that wait for the person.
    const { issues } = await recent(`linear ${query}`, 120_000, () => integrations.linear.issues(query, undefined, query === ""));
    return issues.slice(0, 8).map((issue) => tracked("Linear", issue.identifier, issue.title, issue.state.name));
  },
};

const jiraIssues: MentionSource = {
  trigger: "#",
  find: async (query, { projectId }) => {
    if (!projectId) return [];
    const { account, project } = await recent(`jira ${projectId}`, 30_000, () => jira.of(projectId));
    if (!account?.enabled || !project) return [];
    const { rows } = await recent(`jira ${projectId} ${query}`, 120_000, () => jira.list(projectId, "open", query));
    return rows.slice(0, 8).map((row) => tracked("Jira", row.key, row.title, row.status));
  },
};

export const SOURCES: MentionSource[] = [crew, files, threads, prompts, models, numbers, linearIssues, jiraIssues];

export const TRIGGERS = [...new Set(SOURCES.map((source) => source.trigger))].join("");

/** Everything that fits, best section first. A source that fails leaves the others to choose from. */
export async function findMentions(trigger: string, query: string, context: MentionContext): Promise<Found[]> {
  const sources = SOURCES.filter((source) => source.trigger === trigger);
  const answers = await Promise.allSettled(sources.map(async (source) => source.find(query, context)));
  const lists = answers.flatMap((answer) => (answer.status === "fulfilled" && answer.value.length > 0 ? [answer.value] : []));
  if (lists.length === 0 && answers.every((answer) => answer.status === "rejected")) throw (answers[0] as PromiseRejectedResult).reason;
  // Sorting is stable, so sections that fit equally well keep their order.
  return lists.sort((a, b) => a[0].rank - b[0].rank).flat();
}
