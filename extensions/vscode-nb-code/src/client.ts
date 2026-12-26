import { readFile } from "node:fs/promises";
import { homedir } from "node:os";
import { join } from "node:path";

export interface Project {
  id: string;
  title: string;
  workspace_root: string;
}

export interface Thread {
  id: string;
  title: string;
  status: string;
  is_running?: boolean;
}

/** NB Code runs, but doesn't let this editor in. */
export class Refused extends Error {}

const keyFile = () => join(process.env.NB_CODE_HOME?.trim() || join(homedir(), ".nb-code"), "access-key.json");

/** The key that NB Code wants from the programs of its owner. It never leaves this computer. */
async function keyFor(address: string): Promise<string | undefined> {
  if (!["127.0.0.1", "localhost", "[::1]"].includes(new URL(address).hostname)) return undefined;
  try {
    // Read every time, because it can come or change while the editor is open.
    const key: unknown = JSON.parse(await readFile(keyFile(), "utf8"));
    return typeof key === "string" && /^[0-9a-f]{64}$/i.test(key) ? key : undefined;
  } catch {
    return undefined;
  }
}

/** NB Code on this computer. */
export class Client {
  readonly address: string;

  constructor(address: string) {
    this.address = address.trim().replace(/\/+$/, "");
    if (!/^https?:$/.test(URL.canParse(this.address) ? new URL(this.address).protocol : "")) {
      throw new Error("The address of NB Code in the settings is not a web address.");
    }
  }

  private async ask<T>(path: string, body?: unknown): Promise<T> {
    const key = await keyFor(this.address);
    let answer: Response;
    try {
      answer = await fetch(this.address + path, {
        method: body === undefined ? "GET" : "POST",
        headers: { "content-type": "application/json", ...(key && { "x-nb-key": key }) },
        body: body === undefined ? undefined : JSON.stringify(body),
        // The key would go along to wherever it leads.
        redirect: "error",
        signal: AbortSignal.timeout(10_000),
      });
    } catch {
      throw new Error(`NB Code isn't running at ${this.address}.`);
    }
    if (answer.status === 401) {
      const why = key ? `it doesn't take the key in ${keyFile()}` : `there is no key in ${keyFile()}`;
      throw new Refused(`NB Code didn't let this editor in: ${why}. If NB Code has another folder, start the editor with NB_CODE_HOME set to it.`);
    }
    const text = await answer.text();
    if (answer.ok) return JSON.parse(text) as T;
    let why = text;
    try {
      why = JSON.parse(text).error ?? text;
    } catch {
      // It wasn't JSON, so the text says it.
    }
    throw new Error(`NB Code answered ${answer.status}: ${why}`);
  }

  async projects(): Promise<Project[]> {
    return (await this.ask<{ projects: Project[] }>("/api/projects")).projects;
  }

  async threads(project: Project): Promise<Thread[]> {
    const { threads } = await this.ask<{ threads: Thread[] }>(`/api/projects/${encodeURIComponent(project.id)}/threads`);
    return threads.filter((thread) => thread.status !== "archived");
  }

  async newThread(project: Project, title: string): Promise<Thread> {
    const made = await this.ask<Thread & { thread?: Thread }>(`/api/projects/${encodeURIComponent(project.id)}/threads`, { title });
    return made.thread ?? made;
  }

  /** Starts a turn, or waits in the queue of a thread that is working. */
  async send(thread: Thread, content: string): Promise<void> {
    await this.ask(`/api/threads/${encodeURIComponent(thread.id)}/send`, { content });
  }

  /** Where a browser shows the thread. The code at the end lets that browser in, once, if it is new to NB Code. */
  async page(project: Project, thread: Thread): Promise<string> {
    const link = await this.ask<{ address: string }>("/api/devices/link", {});
    const query = new URLSearchParams({ project: project.id, thread: thread.id });
    return `${this.address}/?${query}${new URL(link.address).hash}`;
  }
}
