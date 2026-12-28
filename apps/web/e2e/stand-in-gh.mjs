// Stands in for GitHub's command line tool: one repository with real commits, kept in a folder.
//   const github = await putGitHub(sandbox, project)    makes the project a clone of it and signs in
//   github.change((site) => { site.pulls[0].draft = true })
// The daemon starts this file as `gh`. It answers the questions of github.rs in GitHub's own format.
import { execFileSync } from "node:child_process";
import { appendFileSync, chmodSync, existsSync, mkdirSync, readFileSync, renameSync, rmdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const REPO = "acme/site";
const ME = "mona";
const HERE = fileURLToPath(import.meta.url);
const MINUTE = 60_000;
const before = (minutes) => new Date(Date.now() - minutes * MINUTE).toISOString();
const quiet = { stdio: ["ignore", "pipe", "ignore"], encoding: "utf8" };

/** Everything in the folder `at`: `site.json` is what GitHub knows, `site.git` the repository. */
function open(at) {
  const file = join(at, "site.json");
  const read = () => JSON.parse(readFileSync(file, "utf8"));
  const write = (site) => {
    writeFileSync(`${file}.${process.pid}`, JSON.stringify(site));
    renameSync(`${file}.${process.pid}`, file);
  };
  const git = (...args) => execFileSync("git", ["-C", join(at, "site.git"), "-c", "user.name=Rita", "-c", "user.email=rita@example.com", ...args], quiet).trim();
  // Several of these run at the same time, and each writes the whole file.
  const lock = join(at, "lock");
  let held = false;
  const release = () => held && ((held = false), rmdirSync(lock));
  process.once("exit", release);
  const change = (edit) => {
    while (!held) {
      try { mkdirSync(lock); held = true; } catch { Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 10); }
    }
    try {
      const site = read();
      const out = edit(site);
      write(site);
      return out;
    } finally {
      release();
    }
  };
  return { at, read, write, git, change, calls: () => (existsSync(join(at, "calls")) ? readFileSync(join(at, "calls"), "utf8").trim().split("\n").map((line) => JSON.parse(line)) : []) };
}

export async function putGitHub(sandbox, { dir }) {
  const at = join(sandbox.root, "github");
  const bin = join(sandbox.person, ".local/bin");
  mkdirSync(at);
  mkdirSync(bin, { recursive: true });
  const script = (path, text) => { writeFileSync(path, `#!/bin/sh\n${text}\n`); chmodSync(path, 0o755); };
  script(join(bin, "gh"), `STAND_IN='${at}' exec '${process.execPath}' '${HERE}' "$@"`);
  // git thinks that it talks SSH to github.com.
  script(join(at, "ssh"), `[ "$1" = -G ] && exit 1\nfor last; do :; done\ncase "$last" in *upload-pack*) exec git upload-pack '${at}/site.git' ;; *receive-pack*) exec git receive-pack '${at}/site.git' ;; esac\nexit 1`);
  writeFileSync(join(sandbox.person, ".gitconfig"), `[user]\n\tname = Mona\n\temail = mona@example.com\n[core]\n\tsshCommand = ${at}/ssh\n`);

  const local = (...args) => execFileSync("git", ["-C", dir, "-c", "user.name=Mona", "-c", "user.email=mona@example.com", ...args], { ...quiet, env: { ...process.env, GIT_CONFIG_GLOBAL: undefined, HOME: sandbox.person } }).trim();
  execFileSync("git", ["init", "-q", "--bare", "-b", "main", join(at, "site.git")]);
  local("remote", "add", "origin", `git@github.com:${REPO}.git`);
  local("push", "-q", "origin", "main");
  local("remote", "set-head", "origin", "main");
  const github = open(at);
  github.write({ mode: "ok", pulls: [], issues: [] });
  /** Puts a commit on a branch the way another person's push does. */
  const push = (branch, path, content, message = `Change ${path}`) => {
    const { git } = github;
    const parent = git("rev-parse", existsSync(join(at, "site.git/refs/heads", branch)) ? branch : "main");
    const env = { ...process.env, GIT_INDEX_FILE: join(at, "index"), GIT_AUTHOR_NAME: "Rita", GIT_AUTHOR_EMAIL: "rita@example.com", GIT_COMMITTER_NAME: "Rita", GIT_COMMITTER_EMAIL: "rita@example.com" };
    const run = (args, input) => execFileSync("git", ["-C", join(at, "site.git"), ...args], { env, input, encoding: "utf8" }).trim();
    run(["read-tree", parent]);
    run(["update-index", "--add", "--cacheinfo", `100644,${run(["hash-object", "-w", "--stdin"], content)},${path}`]);
    const commit = run(["commit-tree", run(["write-tree"]), "-p", parent, "-m", message]);
    run(["update-ref", `refs/heads/${branch}`, commit]);
    return commit;
  };
  const pull = (number, branch, more = {}) => {
    github.git("symbolic-ref", `refs/pull/${number}/head`, `refs/heads/${branch}`);
    github.change((site) => site.pulls.push({ number, branch, base: "main", title: `Change ${branch}`, body: "", author: ME, created: before(180), draft: false, state: "OPEN", checks: [], reviews: [], comments: [], threads: [], reviewers: [], need: [], ...more }));
  };
  const issue = (number, title, body, more = {}) => {
    github.change((site) => site.issues.push({ number, title, body, author: "rita", created: before(2000), labels: [], comments: [], ...more }));
  };
  // The daemon looks for its tools when it starts.
  await sandbox.restart("SIGTERM");
  return { ...github, push, pull, issue, local, before };
}

function main(args, input) {
  const { at, read, git, change } = open(process.env.STAND_IN);
  const site = read();
  const words = args.join(" ");
  const body = input ? JSON.parse(input) : {};
  appendFileSync(join(at, "calls"), `${JSON.stringify({ args: words, operation: body.operationName ?? null, body: body.variables ?? body })}\n`);
  const fail = (text, out = "") => {
    process.stdout.write(out);
    process.stderr.write(`${text}\n`);
    process.exit(1);
  };
  const answer = (data) => process.stdout.write(typeof data === "string" ? data : JSON.stringify(data));
  if (site.mode === "signed_out") {
    if (args[0] === "auth") fail("You are not logged into any GitHub hosts. To log in, run: gh auth login");
    process.stderr.write("To get started with GitHub CLI, please run:  gh auth login\n");
    process.exit(4);
  }
  if (args[0] === "auth") return answer(`github.com\n  ✓ Logged in to github.com account ${ME} (keyring)\n  - Active account: true\n`);
  if (site.mode === "offline") fail("error connecting to api.github.com\ncheck your internet connection or https://githubstatus.com");
  if (words.includes("rate_limit")) return answer({ resources: { graphql: { remaining: 0, reset: Math.round(Date.now() / 1000) + 600 } } });
  if (site.mode === "rate_limited") fail("gh: API rate limit exceeded for user ID 1. (HTTP 403)");

  const who = (login) => ({ __typename: login.endsWith("-bot") ? "Bot" : "User", login });
  const has = (branch) => existsSync(join(at, "site.git/refs/heads", branch));
  const head = (pull) => (pull.state === "OPEN" && has(pull.branch) ? git("rev-parse", pull.branch) : pull.head);
  const numstat = (pull) => git("diff", "--numstat", `${pull.base}...${head(pull)}`).split("\n").filter(Boolean).map((line) => line.split("\t"));
  const byNumber = (number) => site.pulls.find((pull) => pull.number === Number(number)) ?? fail("gh: Could not resolve to a PullRequest", '{"data":{"repository":{"pullRequest":null}},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a PullRequest"}]}');

  const merge = (pull) => {
    pull.head = head(pull);
    const tree = git("merge-tree", "--write-tree", pull.base, pull.head);
    git("update-ref", `refs/heads/${pull.base}`, git("commit-tree", tree, "-p", pull.base, "-m", `${pull.title} (#${pull.number})`));
    Object.assign(pull, { state: "MERGED", ended: before(0), endedBy: ME });
  };
  const rest = args.find((word) => word.startsWith("repos/"));
  if (rest) {
    const [, number] = /pulls\/(\d+)/.exec(rest) ?? [];
    const [, job] = /jobs\/(\d+)/.exec(rest) ?? [];
    if (number && rest.includes("/files")) {
      const pull = byNumber(number);
      return answer(numstat(pull).map(([additions, deletions, filename]) => {
        const patch = git("diff", `${pull.base}...${head(pull)}`, "--", filename);
        return { filename, status: patch.includes("\nnew file") ? "added" : "modified", additions: Number(additions), deletions: Number(deletions), patch: patch.slice(patch.indexOf("\n@@") + 1) };
      }));
    }
    if (number && rest.includes("requested_reviewers")) {
      return change(({ pulls }) => {
        const pull = pulls.find((it) => it.number === Number(number));
        pull.reviewers = words.includes("DELETE") ? pull.reviewers.filter((name) => !body.reviewers.includes(name)) : [...pull.reviewers, ...body.reviewers];
      }), answer("{}");
    }
    if (rest.endsWith("/pulls")) {
      const taken = Math.max(100, ...site.pulls.map((pull) => pull.number)) + 1;
      change(({ pulls }) => pulls.push({ number: taken, branch: body.head, base: body.base, title: body.title, body: body.body, author: ME, created: before(0), draft: body.draft, state: "OPEN", checks: [], reviews: [], comments: [], threads: [], reviewers: [], need: [] }));
      return answer({ number: taken });
    }
    if (job) {
      if (rest.endsWith("/rerun")) return change(({ pulls }) => { for (const check of pulls.flatMap((pull) => pull.checks)) if (check.id === Number(job)) check.conclusion = null; }), answer("{}");
      const check = site.pulls.flatMap((pull) => pull.checks).find((it) => it.id === Number(job));
      if (!check.conclusion) fail("gh: Not Found (HTTP 404)");
      return answer(check.log.split("\n").map((line) => `2026-07-01T10:00:00.1234567Z ${line}`).join("\r\n"));
    }
    fail("gh: Not Found (HTTP 404)");
  }

  const talk = ({ id, author, body, at: when, state }) => ({ id, body, createdAt: when, submittedAt: state ? when : undefined, state, url: `https://github.com/${REPO}/pull/1#${id}`, isMinimized: false, authorAssociation: author === "eve" ? "NONE" : "MEMBER", author: who(author) });
  const mergeState = (pull) => (pull.unsettled ? "UNKNOWN" : pull.conflicts ? "DIRTY" : pull.draft ? "DRAFT" : pull.behind ? "BEHIND" : pull.need.length || pull.checks.some((check) => check.required && check.conclusion !== "SUCCESS") ? "BLOCKED" : "CLEAN");
  const full = (pull) => ({
    id: `PR_${pull.number}`, number: pull.number, title: pull.title, body: pull.body, createdAt: pull.created, state: pull.state, isDraft: pull.draft, author: who(pull.author),
    mergedAt: pull.state === "MERGED" ? pull.ended : null, closedAt: pull.ended ?? null, mergedBy: pull.endedBy ? who(pull.endedBy) : null,
    baseRefName: pull.base, headRefName: pull.branch, headRefOid: head(pull), isCrossRepository: Boolean(pull.fork), headRepository: { nameWithOwner: pull.fork ?? REPO }, headRef: has(pull.branch) ? { id: `REF_${pull.branch}` } : null,
    additions: numstat(pull).reduce((sum, [n]) => sum + Number(n), 0), deletions: numstat(pull).reduce((sum, [, n]) => sum + Number(n), 0), changedFiles: numstat(pull).length,
    mergeable: pull.state !== "OPEN" || pull.unsettled ? "UNKNOWN" : pull.conflicts ? "CONFLICTING" : "MERGEABLE", mergeStateStatus: pull.state === "OPEN" ? mergeState(pull) : "UNKNOWN",
    reviewDecision: pull.need.includes("review") ? "REVIEW_REQUIRED" : null, isInMergeQueue: false, isMergeQueueEnabled: false, autoMergeRequest: pull.autoMerge ? { mergeMethod: pull.autoMerge } : null,
    viewerCanUpdate: true, viewerDidAuthor: pull.author === ME, reviewRequests: { nodes: pull.reviewers.map((name) => ({ requestedReviewer: who(name) })) },
    reviews: { totalCount: pull.reviews.length, nodes: pull.reviews.map(talk) }, comments: { totalCount: pull.comments.length, nodes: pull.comments.map(talk) },
    reviewThreads: { totalCount: pull.threads.length, nodes: pull.threads.map((thread) => ({ id: thread.id, isResolved: !!thread.resolved, isOutdated: false, path: thread.path, line: thread.line, diffSide: thread.side ?? "RIGHT", startLine: thread.startLine ?? null, startDiffSide: thread.startSide ?? null, viewerCanReply: true, viewerCanResolve: true, viewerCanUnresolve: true, comments: { nodes: thread.comments.map((it) => ({ ...talk(it), diffHunk: thread.code ?? "" })) } })) },
    commits: { totalCount: Number(git("rev-list", "--count", `${pull.base}..${head(pull)}`)), nodes: [{ commit: { statusCheckRollup: { state: pull.checks.some((check) => check.conclusion === "FAILURE") ? "FAILURE" : pull.checks.some((check) => !check.conclusion) ? "PENDING" : "SUCCESS", contexts: { pageInfo: { hasNextPage: false }, nodes: pull.checks.map((check) => ({ __typename: "CheckRun", databaseId: check.id, name: check.name, status: check.conclusion ? "COMPLETED" : "IN_PROGRESS", conclusion: check.conclusion, startedAt: before(9), completedAt: check.conclusion ? before(7) : null, detailsUrl: `https://github.com/${REPO}/actions/runs/1/job/${check.id}`, title: check.title ?? null, isRequired: !!check.required, checkSuite: { app: { name: "GitHub Actions" }, workflowRun: { workflow: { name: "CI" } } } })) } } } }] },
    baseRef: { refUpdateRule: { requiredApprovingReviewCount: pull.need.includes("review") ? 1 : 0, requiredStatusCheckContexts: [], requiresConversationResolution: false }, rules: { nodes: [] } },
  });
  const row = (it, type) => ({ __typename: type, number: it.number, title: it.title, updatedAt: it.comments.at(-1)?.at ?? it.created, isDraft: it.draft, reviewDecision: null, headRefName: it.branch, repository: { nameWithOwner: REPO }, author: who(it.author), labels: { nodes: (it.labels ?? []).map((name) => ({ name })) }, comments: { totalCount: it.comments.length }, commits: it.branch ? full(it).commits : undefined });

  const { input: wish = {}, ...asked } = body.variables;
  /** One thing done to a pull request, found by the id that was sent. */
  const doing = (id, edit) => change(({ pulls }) => {
    const pull = pulls.find((it) => id === `PR_${it.number}` || id === `REF_${it.branch}` || it.threads.some((thread) => thread.id === id));
    if (wish.expectedHeadOid && wish.expectedHeadOid !== head(pull)) fail("gh: Head branch was modified. Review and try the merge again.");
    edit(pull, pull.threads.find((thread) => thread.id === id));
  });
  const said = (text, more) => ({ id: `C${Date.now()}`, author: ME, body: text, at: before(0), ...more });
  const mutations = {
    AddComment: () => doing(wish.subjectId, (pull) => pull.comments.push(said(wish.body))),
    AddPullRequestReviewThreadReply: () => doing(wish.pullRequestReviewThreadId, (_, thread) => thread.comments.push(said(wish.body))),
    ResolveReviewThread: () => doing(wish.threadId, (_, thread) => (thread.resolved = true)),
    UnresolveReviewThread: () => doing(wish.threadId, (_, thread) => (thread.resolved = false)),
    AddPullRequestReview: () => doing(wish.pullRequestId, (pull) => {
      const state = { COMMENT: "COMMENTED", APPROVE: "APPROVED", REQUEST_CHANGES: "CHANGES_REQUESTED" }[wish.event];
      pull.reviews.push(said(wish.body, { id: `R${Date.now()}`, state }));
      wish.threads.forEach((thread, i) => pull.threads.push({ id: `T${Date.now()}${i}`, path: thread.path, line: thread.line, side: thread.side, startLine: thread.startLine, startSide: thread.startSide, comments: [said(thread.body)] }));
      pull.reviewers = pull.reviewers.filter((name) => name !== ME);
    }),
    ConvertPullRequestToDraft: () => doing(wish.pullRequestId, (pull) => (pull.draft = true)),
    MarkPullRequestReadyForReview: () => doing(wish.pullRequestId, (pull) => (pull.draft = false)),
    MergePullRequest: () => doing(wish.pullRequestId, merge),
    EnablePullRequestAutoMerge: () => doing(wish.pullRequestId, (pull) => (pull.autoMerge = wish.mergeMethod)),
    DisablePullRequestAutoMerge: () => doing(wish.pullRequestId, (pull) => (pull.autoMerge = null)),
    UpdatePullRequestBranch: () => doing(wish.pullRequestId, (pull) => (pull.behind = false)),
    ClosePullRequest: () => doing(wish.pullRequestId, (pull) => Object.assign(pull, { state: "CLOSED", head: head(pull), ended: before(0) })),
    ReopenPullRequest: () => doing(wish.pullRequestId, (pull) => Object.assign(pull, { state: "OPEN", ended: null })),
    DeleteRef: () => doing(wish.refId, (pull) => git("update-ref", "-d", `refs/heads/${pull.branch}`)),
  };
  if (mutations[body.operationName]) return mutations[body.operationName](), answer({ data: { done: { clientMutationId: null } } });

  const questions = {
    PullRequest: () => ({ viewer: { login: ME }, repository: { mergeCommitAllowed: true, squashMergeAllowed: true, rebaseMergeAllowed: true, autoMergeAllowed: !!site.autoMerge, viewerPermission: "WRITE", pullRequest: full(byNumber(asked.number)) } }),
    Issue: () => {
      const it = site.issues.find((issue) => issue.number === asked.number);
      return { repository: { issue: { number: it.number, title: it.title, body: it.body, createdAt: it.created, state: "OPEN", author: who(it.author), labels: { nodes: it.labels.map((name) => ({ name })) }, comments: { totalCount: it.comments.length, nodes: it.comments.map(talk) } } } };
    },
    Activity: () => {
      const latest = (it) => ({ number: it.number, title: it.title, createdAt: it.created, lastEditedAt: it.edited ?? null, authorAssociation: it.author === "eve" ? "NONE" : "MEMBER", author: who(it.author), labels: { nodes: (it.labels ?? []).map((name) => ({ name })) } });
      return { viewer: { login: ME }, repository: {
        defaultBranchRef: { name: "main", target: { oid: git("rev-parse", "main"), statusCheckRollup: site.mainChecks ? { state: site.mainChecks } : null } },
        pullRequests: { nodes: site.pulls.filter((pull) => pull.state === "OPEN").map((pull) => ({ ...latest(pull), isDraft: pull.draft, headRefOid: head(pull), commits: { nodes: [{ commit: { committedDate: before(0), ...full(pull).commits.nodes[0].commit } }] } })) },
        issues: { nodes: site.issues.map(latest) },
      } };
    },
    Parent: () => ({ repository: { nameWithOwner: REPO, parent: null } }),
    OfBranch: () => ({ repository: { pullRequests: { nodes: site.pulls.filter((pull) => pull.branch === asked.branch).map((pull) => ({ number: pull.number, state: pull.state, headRefOid: head(pull), headRepository: { nameWithOwner: REPO } })) } } }),
    People: () => ({ repository: { assignableUsers: { nodes: ["rita", "sam", ME].map((login) => ({ login })) }, pullRequest: { author: who(ME), suggestedReviewers: [{ reviewer: { login: "rita" } }] } } }),
    List: () => {
      const typed = asked.search.split(" ").filter((word) => !/^(?:repo|is|sort|author|assignee|review-requested|status):/.test(word)).join(" ").toLowerCase().replace("#", "");
      const all = [...site.pulls.filter((pull) => pull.state === "OPEN").map((pull) => row(pull, "PullRequest")), ...site.issues.map((issue) => row(issue, "Issue"))];
      const rows = all
        .filter((it) => !asked.search.includes("is:pr") || it.__typename === "PullRequest")
        .filter((it) => !asked.search.includes("is:issue") || it.__typename === "Issue")
        .filter((it) => !asked.search.includes("author:@me") || it.author.login === ME)
        .filter((it) => !asked.search.includes("status:failure") || it.commits?.nodes[0].commit.statusCheckRollup.state === "FAILURE")
        .filter((it) => !typed || it.title.toLowerCase().includes(typed))
        .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
      return { repository: { nameWithOwner: REPO, issueOrPullRequest: asked.exact ? (all.find((it) => it.number === asked.number) ?? null) : undefined }, search: { nodes: rows } };
    },
  };
  const question = questions[body.operationName];
  if (!question) fail(`the stand-in doesn't know ${body.operationName ?? words}`);
  answer({ data: question() });
}

if (process.env.STAND_IN) {
  let input = "";
  if (process.argv.includes("--input")) for await (const part of process.stdin) input += part;
  main(process.argv.slice(2), input);
}
