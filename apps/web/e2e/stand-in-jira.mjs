/** Plays Jira for the checks, on the paths of both its cloud (email and token) and a company's own server (token alone). */
import { createServer } from "node:http";

export const TOKEN = "stand-in-token";
export const EMAIL = "sam@example.com";
const ME = { displayName: "Sam Rivera", name: "sam", accountId: "acc-sam" };
const STATES = { "To Do": "new", "In Progress": "indeterminate", Done: "done" };
/** The workflow: nothing gets done without being started. */
const NEXT = { "To Do": ["In Progress"], "In Progress": ["To Do", "Done"], Done: ["In Progress"] };

export async function startJira(port) {
  const issues = new Map();
  const requests = [];
  let made = 40;
  const add = (project, summary, more = {}) => {
    const key = `${project}-${++made}`;
    issues.set(key, { key, summary, status: "To Do", kind: "Bug", assignee: null, description: "", labels: [], comments: [], updated: new Date().toISOString(), ...more });
    return key;
  };
  const fieldsOf = (it) => ({
    summary: it.summary, description: it.description, labels: it.labels, created: "2026-12-20T09:00:00.000+0000", updated: it.updated,
    status: { name: it.status, statusCategory: { key: STATES[it.status] } }, issuetype: { name: it.kind }, priority: { name: "High" },
    assignee: it.assignee, reporter: { displayName: "Ana Lee" }, issuelinks: [], subtasks: [],
  });
  const shown = (it) => ({ key: it.key, fields: fieldsOf(it) });
  const projects = [{ key: "WEB", name: "Website" }, { key: "OPS", name: "Operations" }];

  const server = createServer(async (req, res) => {
    let raw = "";
    for await (const part of req) raw += part;
    const url = new URL(req.url, "http://jira");
    const body = raw ? JSON.parse(raw) : null;
    const path = url.pathname.replace("/rest/api/2/", "");
    requests.push({ method: req.method, path, query: Object.fromEntries(url.searchParams), body });
    const say = (status, value) => {
      res.writeHead(status, { "content-type": "application/json" });
      res.end(value === undefined ? "" : JSON.stringify(value));
    };
    const cloud = req.headers.authorization === `Basic ${Buffer.from(`${EMAIL}:${TOKEN}`).toString("base64")}`;
    if (!cloud && req.headers.authorization !== `Bearer ${TOKEN}`) return say(401, { errorMessages: ["You are not authenticated."] });
    if (path === "myself") return say(200, ME);
    if (path === (cloud ? "project/search" : "project")) return say(200, cloud ? { values: projects } : projects);
    if (path.startsWith("project/")) {
      const found = projects.find((it) => path === `project/${it.key}`);
      return found ? say(200, { ...found, issueTypes: [{ name: "Bug" }, { name: "Task" }, { name: "Sub-task", subtask: true }] }) : say(404, { errorMessages: ["No project could be found."] });
    }
    if (path === (cloud ? "search/jql" : "search")) {
      const jql = url.searchParams.get("jql");
      const project = /project = "(\w+)"/.exec(jql)?.[1];
      const key = /key = "([\w-]+)"/.exec(jql)?.[1];
      const words = /text ~ "(.*?)\*?"/.exec(jql)?.[1]?.toLowerCase() ?? "";
      const done = /statusCategory (!?=) Done/i.exec(jql)?.[1];
      const fits = (it) => key ? it.key === key : it.key.startsWith(`${project}-`) && it.summary.toLowerCase().includes(words)
        && (!done || (done === "=") === (it.status === "Done")) && (!jql.includes("currentUser()") || it.assignee?.name === "sam");
      return say(200, { issues: [...issues.values()].filter(fits).map(shown) });
    }
    if (path === "issue" && req.method === "POST") {
      const { project, summary, description, issuetype } = body.fields;
      if (!["Task", "Bug"].includes(issuetype.name)) return say(400, { errors: { issuetype: "Specify a valid issue type" } });
      return say(201, { key: add(project.key, summary, { description, kind: issuetype.name }) });
    }
    const [, key, part] = path.split("/");
    const issue = issues.get(key);
    if (!issue) return say(404, { errorMessages: ["Issue does not exist or you do not have permission to see it."] });
    if (!part) return say(200, shown(issue));
    if (part === "comment" && req.method === "GET") return say(200, { comments: [...issue.comments].reverse(), total: issue.comments.length });
    if (part === "comment") {
      const comment = { id: String(issue.comments.length + 1), author: ME, body: body.body, created: new Date().toISOString() };
      issue.comments.push(comment);
      return say(201, comment);
    }
    if (part === "transitions" && req.method === "GET") return say(200, { transitions: NEXT[issue.status].map((to) => ({ id: String(Object.keys(STATES).indexOf(to) + 11), name: `To ${to}`, to: { name: to } })) });
    if (part === "transitions") {
      const to = Object.keys(STATES)[Number(body.transition.id) - 11];
      if (!NEXT[issue.status].includes(to)) return say(400, { errorMessages: ["That transition is not valid."] });
      issue.status = to;
      return say(204);
    }
    if (part === "assignee") {
      issue.assignee = (cloud ? body.accountId : body.name) ? ME : null;
      return say(204);
    }
    say(404, { errorMessages: [] });
  });
  await new Promise((resolve) => server.listen(port, "127.0.0.1", resolve));
  return { url: `http://127.0.0.1:${port}`, issues, requests, add, close: () => new Promise((resolve) => { server.close(resolve); server.closeAllConnections(); }) };
}
