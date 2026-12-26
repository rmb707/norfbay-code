//! GitHub and GitHub Enterprise, through GitHub's own command line tool. `gh` keeps the sign-in, so NB Code
//! never asks for or stores a token.

use crate::access::ByAgent;
use crate::api::fail;
use crate::code_host::{
    Account, Action, Active, Activity, Address, Check, CheckState, CodeHost, Comment, CommentThread, HostResult, Issue, Listed, MainBranch,
    Narrow, Need, NewPullRequest, Problem, ProblemKind, PullRequest, Repo, Stage, Which,
};
use crate::git_diff::DiffFileEntry;
use crate::orchestrator::AppState;
use async_trait::async_trait;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, TimeZone, Utc};
use nb_core::Store;
use nb_providers::SaveMcpReq;
use regex::Regex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::process::Stdio;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio::sync::Semaphore;

const TIMEOUT: Duration = Duration::from_secs(45);
/// GitHub punishes many requests at the same moment.
static AT_ONCE: Semaphore = Semaphore::const_new(5);
const MAX_OUTPUT: usize = 12 * 1024 * 1024;
/// The end of a very long log is the part that matters.
const MAX_LOG: usize = 1024 * 1024;
const ACCOUNTS_LAST: Duration = Duration::from_secs(60);
/// Sent to the page for all files together.
const MAX_PATCHES: usize = 6 * 1024 * 1024;
const EMPTY_FILE: &str = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";

static ACCOUNTS: LazyLock<Mutex<HashMap<String, (Instant, Vec<Account>)>>> = LazyLock::new(Default::default);
/// Hosts that asked for a pause, and until when.
static PAUSED: LazyLock<Mutex<HashMap<String, DateTime<Utc>>>> = LazyLock::new(Default::default);
static PARENTS: LazyLock<Mutex<HashMap<String, Repo>>> = LazyLock::new(Default::default);

#[cfg(test)]
tokio::task_local! {
    /// A stand-in for `gh`.
    pub static TEST_GH: std::path::PathBuf;
}

fn program() -> std::path::PathBuf {
    #[cfg(test)]
    return TEST_GH.try_with(Clone::clone).unwrap_or_else(|_| "/nonexistent/gh".into());
    #[cfg(not(test))]
    "gh".into()
}

pub struct GitHub {
    store: Store,
    host: String,
}

struct Answer {
    ok: bool,
    code: i32,
    out: String,
    err: String,
}

/// Runs `gh` where nobody can answer a question.
async fn run(host: &str, args: &[&str], input: Option<String>, token: Option<String>) -> HostResult<Answer> {
    let _turn = AT_ONCE.acquire().await;
    let mut command = Command::new(program());
    command
        .args(args)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env_remove("GH_DEBUG")
        .env_remove("GH_FORCE_TTY")
        .env_remove("GH_REPO")
        .stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(token) = token {
        let cloud = host == "github.com" || host.ends_with(".ghe.com");
        command.env(if cloud { "GH_TOKEN" } else { "GH_ENTERPRISE_TOKEN" }, token);
    }
    // Without a desktop session, every `gh` would start a helper for the keyring that never ends.
    #[cfg(target_os = "linux")]
    if std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        // SAFETY: getuid only reads the process's own user.
        && !std::path::Path::new(&format!("/run/user/{}/bus", unsafe { libc::getuid() })).exists()
    {
        command.env("DBUS_SESSION_BUS_ADDRESS", "disabled:");
    }
    let mut child = command.spawn().map_err(|error| {
        if error.kind() != std::io::ErrorKind::NotFound {
            return Problem::new(ProblemKind::Refused, format!("GitHub's command line tool could not start: {error}"));
        }
        let mut problem = Problem::new(
            ProblemKind::NoTool,
            "Pull requests need GitHub's command line tool, gh, on this computer. Get it from cli.github.com, then sign in with it.",
        );
        problem.command = cfg!(target_os = "macos").then(|| "brew install gh && gh auth login".into());
        problem
    })?;
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let talking = async {
        let write = async {
            if let (Some(mut stdin), Some(input)) = (stdin, input) {
                // It fails when gh ends without reading, which its own words explain better.
                let _ = stdin.write_all(input.as_bytes()).await;
            }
        };
        let (_, out, err) = tokio::join!(write, read_end(stdout), read_end(stderr));
        (child.wait().await, out, err)
    };
    let Ok((status, out, err)) = tokio::time::timeout(TIMEOUT, talking).await else {
        return Err(Problem::new(ProblemKind::Offline, format!("{} didn't answer in time.", name_of(host))));
    };
    let status = status.map_err(|error| Problem::new(ProblemKind::Refused, format!("gh ended unexpectedly: {error}")))?;
    Ok(Answer { ok: status.success(), code: status.code().unwrap_or(-1), out, err })
}

/// Everything a program prints, or the last part when it's too much.
async fn read_end(pipe: Option<impl tokio::io::AsyncRead + Unpin>) -> String {
    let mut kept = Vec::new();
    let mut part = vec![0; 64 * 1024];
    let Some(mut pipe) = pipe else { return String::new() };
    while let Ok(read @ 1..) = pipe.read(&mut part).await {
        kept.extend_from_slice(&part[..read]);
        if kept.len() > MAX_OUTPUT {
            kept.drain(..MAX_OUTPUT / 2);
        }
    }
    String::from_utf8_lossy(&kept).into_owned()
}

fn name_of(host: &str) -> &str {
    if host == "github.com" { "GitHub" } else { host }
}

/// What a failed call means for the person.
fn problem_of(host: &str, answer: &Answer) -> Problem {
    let body: Value = serde_json::from_str(&answer.out).unwrap_or_default();
    let details: Vec<&str> =
        body["errors"].as_array().into_iter().flatten().filter_map(|error| error["message"].as_str().or(error.as_str())).collect();
    let said = if !details.is_empty() {
        details.join(" ")
    } else if let Some(message) = body["message"].as_str() {
        message.to_string()
    } else {
        let lines = answer.err.lines().map(|line| line.trim().trim_start_matches("gh: ")).filter(|line| !line.is_empty());
        lines.collect::<Vec<_>>().join(" ")
    };
    let all = format!("{said} {} {}", answer.err, body["message"].as_str().unwrap_or("")).to_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| all.contains(word));
    let types: Vec<&str> = body["errors"].as_array().into_iter().flatten().filter_map(|error| error["type"].as_str()).collect();
    let name = name_of(host);

    if answer.code == 4 || has(&["gh auth login", "bad credentials", "http 401", "not logged in"]) {
        let mut problem = Problem::new(ProblemKind::SignedOut, format!("Sign in to {name} on this computer to see pull requests."));
        problem.command = Some(sign_in(host));
        return problem;
    }
    if types.contains(&"RATE_LIMITED") || has(&["rate limit"]) {
        return Problem::new(ProblemKind::RateLimited, format!("{name} asked for a pause after many requests."));
    }
    if has(&["saml", "single sign-on"]) {
        let mut problem =
            Problem::new(ProblemKind::Refused, format!("Your organization wants you to confirm this sign-in to {name} first."));
        problem.command = Some(format!("gh auth refresh --hostname {host}"));
        return problem;
    }
    if has(&["required scopes", "missing required scope"]) {
        let mut problem = Problem::new(ProblemKind::Refused, format!("The sign-in to {name} isn't allowed to do this yet."));
        problem.command = Some(format!("gh auth refresh --hostname {host} --scopes repo,workflow,read:org"));
        return problem;
    }
    if has(&["head branch was modified", "expected head", "expected_head", "head sha", "head oid"]) {
        return moved();
    }
    if types.contains(&"NOT_FOUND") || has(&["http 404", "could not resolve to a"]) {
        return Problem::new(
            ProblemKind::NotFound,
            format!("{name} doesn't show this to your account. It may be private, renamed or deleted."),
        );
    }
    if has(&[
        "error connecting to",
        "dial tcp",
        "no such host",
        "i/o timeout",
        "connection refused",
        "connection reset",
        "tls handshake",
        "http 50",
    ]) {
        return Problem::new(ProblemKind::Offline, format!("{name} can't be reached right now."));
    }
    let said = if said.is_empty() { format!("{name} refused without a reason.") } else { said };
    Problem::new(ProblemKind::Refused, said)
}

pub fn moved() -> Problem {
    Problem::new(ProblemKind::Moved, "Someone pushed new commits after you opened this. Look at them first, then try again.")
}

fn sign_in(host: &str) -> String {
    if host == "github.com" { "gh auth login".into() } else { format!("gh auth login --hostname {host}") }
}

/// Reads `gh auth status`: the same words in every version, on either output.
fn read_accounts(host: &str, text: &str) -> Vec<Account> {
    static LOGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"Logged in to (\S+) (?:account|as) (\S+)").unwrap());
    let mut found: Vec<Account> = Vec::new();
    let mut here = false;
    for line in text.lines() {
        if let Some(login) = LOGIN.captures(line) {
            here = &login[1] == host;
            if here {
                found.push(Account { login: login[2].to_string(), active: false });
            }
        } else if line.contains("Failed to log in to") || line.contains("Timeout trying to log in") {
            here = false;
        } else if here && line.contains("Active account: true") {
            found.last_mut().expect("an account came before").active = true;
        }
    }
    if let [only] = &mut found[..] {
        only.active = true;
    }
    found
}

async fn accounts(host: &str) -> HostResult<Vec<Account>> {
    let known =
        ACCOUNTS.lock().expect("accounts lock").get(host).filter(|(at, _)| at.elapsed() < ACCOUNTS_LAST).map(|(_, found)| found.clone());
    if let Some(found) = known {
        return Ok(found);
    }
    let answer = run(host, &["auth", "status", "--hostname", host], None, None).await?;
    let found = read_accounts(host, &format!("{}\n{}", answer.out, answer.err));
    // Nobody signed in is asked again each time: the person is about to do it.
    if !found.is_empty() {
        ACCOUNTS.lock().expect("accounts lock").insert(host.into(), (Instant::now(), found.clone()));
    }
    Ok(found)
}

pub async fn connect(store: &Store, host: &str) -> HostResult<GitHub> {
    let github = GitHub { store: store.clone(), host: host.to_string() };
    if host == "github.com" || host.ends_with(".ghe.com") {
        return Ok(github);
    }
    // A company's own GitHub can have any name. gh knows the ones someone signed in to.
    if accounts(host).await?.is_empty() {
        let mut problem =
            Problem::new(ProblemKind::OtherHost, format!("NB Code shows pull requests from GitHub. This project is on {host}."));
        if !["gitlab", "bitbucket", "codeberg", "gitea", "azure", "visualstudio"].iter().any(|other| host.contains(other)) {
            problem.text += " If that is your company's GitHub, sign in to it on this computer.";
            problem.command = Some(sign_in(host));
        }
        return Err(problem);
    }
    Ok(github)
}

const CHECK_FIELDS: &str = "
fragment Check on StatusCheckRollupContext {
  __typename
  ... on CheckRun {
    databaseId name status conclusion startedAt completedAt detailsUrl title
    isRequired(pullRequestNumber: $number)
    checkSuite { app { name } workflowRun { event workflow { name } } }
  }
  ... on StatusContext {
    context state description targetUrl createdAt
    isRequired(pullRequestNumber: $number)
  }
}";

/// Rules made for several branches at once. GitHub Enterprise Server doesn't tell about them.
const RULES: &str = "
rules(first: 50) {
  nodes {
    parameters {
      ... on PullRequestParameters {
        requiredApprovingReviewCount requireCodeOwnerReview requiredReviewThreadResolution allowedMergeMethods
      }
      ... on RequiredStatusChecksParameters { requiredStatusChecks { context } }
    }
  }
}";

const PULL_REQUEST: &str = "
query PullRequest($owner: String!, $name: String!, $number: Int!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    mergeCommitAllowed squashMergeAllowed rebaseMergeAllowed autoMergeAllowed viewerPermission
    pullRequest(number: $number) {
      id number title body createdAt state isDraft
      author { login }
      authorAssociation
      mergedAt closedAt mergedBy { login }
      baseRefName headRefName headRefOid isCrossRepository
      headRepository { nameWithOwner }
      headRef { id }
      additions deletions changedFiles
      mergeable mergeStateStatus reviewDecision
      isInMergeQueue isMergeQueueEnabled
      autoMergeRequest { mergeMethod }
      viewerCanUpdate viewerDidAuthor
      reviewRequests(first: 30) {
        nodes { requestedReviewer { ... on User { login } ... on Bot { login } ... on Team { combinedSlug } } }
      }
      reviews(last: 60) {
        totalCount
        nodes { id state body submittedAt url authorAssociation author { __typename login } }
      }
      comments(last: 60) {
        totalCount
        nodes { id body createdAt url isMinimized authorAssociation author { __typename login } }
      }
      reviewThreads(last: 60) {
        totalCount
        nodes {
          id isResolved isOutdated path line diffSide startLine startDiffSide viewerCanReply viewerCanResolve viewerCanUnresolve
          comments(first: 50) { nodes { id body createdAt publishedAt url diffHunk authorAssociation author { __typename login } } }
        }
      }
      commits(last: 1) {
        totalCount
        nodes {
          commit {
            statusCheckRollup { contexts(first: 100) { pageInfo { hasNextPage endCursor } nodes { ...Check } } }
          }
        }
      }
      baseRef {
        refUpdateRule {
          requiredApprovingReviewCount requiredStatusCheckContexts requiresCodeOwnerReviews
          requiresConversationResolution requiresLinearHistory requiresSignatures
        }
        #RULES
      }
    }
  }
}";

const MORE_CHECKS: &str = "
query MoreChecks($owner: String!, $name: String!, $number: Int!, $after: String!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      commits(last: 1) {
        nodes {
          commit {
            statusCheckRollup { contexts(first: 100, after: $after) { pageInfo { hasNextPage endCursor } nodes { ...Check } } }
          }
        }
      }
    }
  }
}";

const ISSUE: &str = "
query Issue($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    issue(number: $number) {
      number title body createdAt state
      author { login }
      labels(first: 20) { nodes { name } }
      comments(last: 60) {
        totalCount
        nodes { id body createdAt url isMinimized authorAssociation author { __typename login } }
      }
    }
  }
}";

const LIST: &str = "
query List($owner: String!, $name: String!, $search: String!, $number: Int!, $exact: Boolean!) {
  repository(owner: $owner, name: $name) {
    nameWithOwner
    issueOrPullRequest(number: $number) @include(if: $exact) { ...Row }
  }
  search(query: $search, type: ISSUE, first: 50) { nodes { ...Row } }
}
fragment Row on Node {
  __typename
  ... on PullRequest {
    number title updatedAt isDraft reviewDecision headRefName
    repository { nameWithOwner }
    author { login }
    labels(first: 5) { nodes { name } }
    comments { totalCount }
    commits(last: 1) { nodes { commit { statusCheckRollup { state } } } }
  }
  ... on Issue {
    number title updatedAt
    repository { nameWithOwner }
    author { login }
    labels(first: 5) { nodes { name } }
    comments { totalCount }
  }
}";

const ACTIVITY: &str = "
query Activity($owner: String!, $name: String!) {
  viewer { login }
  repository(owner: $owner, name: $name) {
    defaultBranchRef { name target { oid ... on Commit { statusCheckRollup { state } } } }
    pullRequests(states: OPEN, first: 50, orderBy: { field: UPDATED_AT, direction: DESC }) {
      nodes {
        number title createdAt lastEditedAt isDraft headRefOid authorAssociation author { __typename login }
        labels(first: 20) { nodes { name } }
        commits(last: 1) { nodes { commit { committedDate statusCheckRollup { state } } } }
      }
    }
    issues(states: OPEN, first: 50, orderBy: { field: UPDATED_AT, direction: DESC }) {
      nodes {
        number title createdAt lastEditedAt authorAssociation author { __typename login }
        labels(first: 20) { nodes { name } }
      }
    }
  }
}";

const PARENT: &str = "
query Parent($owner: String!, $name: String!) {
  repository(owner: $owner, name: $name) { nameWithOwner parent { nameWithOwner } }
}";

const OF_BRANCH: &str = "
query OfBranch($owner: String!, $name: String!, $branch: String!) {
  repository(owner: $owner, name: $name) {
    pullRequests(headRefName: $branch, first: 20, orderBy: { field: CREATED_AT, direction: DESC }) {
      nodes { number state headRefOid headRepository { nameWithOwner } }
    }
  }
}";

const PEOPLE: &str = "
query People($owner: String!, $name: String!, $number: Int!, $words: String!) {
  repository(owner: $owner, name: $name) {
    assignableUsers(first: 30, query: $words) { nodes { login } }
    pullRequest(number: $number) {
      author { login }
      suggestedReviewers { reviewer { login } }
    }
  }
}";

/// One change, with its answer left out: the pull request is read again afterwards.
fn mutation(name: &str, input: &str) -> String {
    let operation = format!("{}{}", name[..1].to_uppercase(), &name[1..]);
    format!("mutation {operation}($input: {input}!) {{ {name}(input: $input) {{ clientMutationId }} }}")
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_string()
}

fn time(value: &Value) -> Option<DateTime<Utc>> {
    value.as_str()?.parse().ok()
}

fn nodes(connection: &Value) -> impl Iterator<Item = &Value> {
    connection["nodes"].as_array().into_iter().flatten().filter(|node| !node.is_null())
}

/// GitHub's name for the author of something whose account was deleted.
fn author(node: &Value) -> String {
    node["author"]["login"].as_str().unwrap_or("ghost").to_string()
}

/// Whether the repository lets its author write to it, or their organization does.
fn is_member(node: &Value) -> bool {
    matches!(node["authorAssociation"].as_str(), Some("OWNER" | "MEMBER" | "COLLABORATOR"))
}

fn read_comment(node: &Value) -> Comment {
    // One written for a review is there for others only once the review is sent.
    let sent = ["submittedAt", "publishedAt", "createdAt"].iter().find_map(|name| time(&node[name]));
    Comment {
        id: text(&node["id"]),
        author: author(node),
        bot: node["author"]["__typename"] == "Bot",
        member: is_member(node),
        body: text(&node["body"]),
        created_at: sent.unwrap_or_default(),
        url: text(&node["url"]),
        verdict: node["state"].as_str().map(str::to_lowercase),
    }
}

fn read_comments(connection: &Value) -> Vec<Comment> {
    nodes(connection).filter(|node| node["isMinimized"] != true).map(read_comment).collect()
}

/// GitHub keeps every run of a check. Only the newest one for the same event says how things are.
fn read_checks(mut nodes: Vec<Value>) -> Vec<Check> {
    nodes.sort_by_key(|node| std::cmp::Reverse(node["databaseId"].as_u64()));
    let mut seen = HashSet::new();
    nodes.retain(|node| {
        let (suite, run) = (&node["checkSuite"], &node["checkSuite"]["workflowRun"]);
        seen.insert([&node["name"], &node["context"], &suite["app"]["name"], &run["workflow"]["name"], &run["event"]].map(text))
    });
    let mut checks: Vec<Check> = nodes.iter().map(read_check).collect();
    checks.sort_by(|a, b| a.name.cmp(&b.name));
    checks
}

fn read_check(node: &Value) -> Check {
    let required = node["isRequired"] == true;
    if node["__typename"] == "StatusContext" {
        let context = text(&node["context"]);
        return Check {
            id: format!("status:{context}"),
            state: match node["state"].as_str() {
                Some("SUCCESS") => CheckState::Passed,
                Some("ERROR" | "FAILURE") => CheckState::Failed,
                _ => CheckState::Running,
            },
            name: context,
            note: text(&node["description"]),
            url: node["targetUrl"].as_str().map(String::from),
            required,
            started_at: time(&node["createdAt"]),
            finished_at: None,
            can_rerun: false,
        };
    }
    let state = match (node["status"].as_str(), node["conclusion"].as_str()) {
        (Some("COMPLETED"), Some("SUCCESS")) => CheckState::Passed,
        (Some("COMPLETED"), Some("NEUTRAL" | "SKIPPED")) => CheckState::Skipped,
        (Some("COMPLETED"), Some("ACTION_REQUIRED")) => CheckState::Waiting,
        (Some("COMPLETED"), Some("CANCELLED")) => CheckState::Cancelled,
        (Some("COMPLETED"), _) => CheckState::Failed,
        _ => CheckState::Running,
    };
    let url = node["detailsUrl"].as_str().map(String::from);
    let own = url.as_deref().is_some_and(|url| url.contains("/actions/runs/"));
    let workflow = node["checkSuite"]["workflowRun"]["workflow"]["name"].as_str();
    let name = text(&node["name"]);
    let note = match node["conclusion"].as_str() {
        Some("CANCELLED") => "Cancelled".into(),
        Some("TIMED_OUT") => "Took too long".into(),
        Some("STARTUP_FAILURE") => "Could not start".into(),
        _ => text(&node["title"]),
    };
    Check {
        id: format!("{}:{}", if own { "job" } else { "run" }, node["databaseId"]),
        name: match workflow {
            Some(workflow) if workflow != name => format!("{workflow} / {name}"),
            _ => name,
        },
        note,
        can_rerun: own && matches!(state, CheckState::Failed | CheckState::Cancelled),
        state,
        url,
        required,
        started_at: time(&node["startedAt"]),
        finished_at: time(&node["completedAt"]),
    }
}

/// Everything the rules of the base branch ask for, from both places GitHub keeps them.
#[derive(Default)]
struct Rules {
    approvals: u64,
    code_owner: bool,
    resolved: bool,
    signed: bool,
    linear: bool,
    checks: Vec<String>,
    /// The ways of merging every rule allows, when one names them.
    methods: Option<Vec<String>>,
}

fn read_rules(base: &Value) -> Rules {
    let branch = &base["refUpdateRule"];
    let contexts =
        |list: &Value| -> Vec<String> { list.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect() };
    let mut rules = Rules {
        approvals: branch["requiredApprovingReviewCount"].as_u64().unwrap_or(0),
        code_owner: branch["requiresCodeOwnerReviews"] == true,
        resolved: branch["requiresConversationResolution"] == true,
        signed: branch["requiresSignatures"] == true,
        linear: branch["requiresLinearHistory"] == true,
        checks: contexts(&branch["requiredStatusCheckContexts"]),
        methods: None,
    };
    for rule in nodes(&base["rules"]).map(|node| &node["parameters"]) {
        rules.approvals = rules.approvals.max(rule["requiredApprovingReviewCount"].as_u64().unwrap_or(0));
        rules.code_owner |= rule["requireCodeOwnerReview"] == true;
        rules.resolved |= rule["requiredReviewThreadResolution"] == true;
        rules.checks.extend(
            rule["requiredStatusChecks"].as_array().into_iter().flatten().filter_map(|check| check["context"].as_str()).map(String::from),
        );
        if rule["allowedMergeMethods"].is_array() {
            let mut allowed: Vec<String> = contexts(&rule["allowedMergeMethods"]).iter().map(|name| name.to_lowercase()).collect();
            if let Some(before) = &rules.methods {
                allowed.retain(|name| before.contains(name));
            }
            rules.methods = Some(allowed);
        }
    }
    rules.checks.sort();
    rules.checks.dedup();
    rules
}

fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// What stands between this pull request and merging, a sentence each.
fn missing(pull: &PullRequest, rules: &Rules, state: &str, decision: Option<&str>) -> Vec<Need> {
    let mut out = Vec::new();
    if pull.stage != Stage::Open || matches!(state, "CLEAN" | "HAS_HOOKS" | "UNSTABLE") {
        return out;
    }
    let mut need = |what, text| out.push(Need { what, text });
    if pull.draft {
        need("ready", "It's still a draft.".into());
    }
    if pull.conflicts == Some(true) {
        need("conflicts", format!("It has conflicts with {}.", pull.base));
    }
    let asking: Vec<&str> = pull.asks_for_changes().iter().map(|review| review.author.as_str()).collect();
    if !asking.is_empty() && decision == Some("CHANGES_REQUESTED") {
        need("changes", format!("{} asked for changes.", asking.join(" and ")));
    } else if decision == Some("REVIEW_REQUIRED") {
        let approvals = pull
            .reviews
            .iter()
            .enumerate()
            .filter(|(i, r)| {
                r.verdict.as_deref() == Some("approved")
                    && !pull.reviews[i + 1..].iter().any(|later| later.author == r.author && later.verdict.as_deref() != Some("commented"))
            })
            .count() as u64;
        let text = match rules.approvals.saturating_sub(approvals) as usize {
            0 if rules.code_owner => "A code owner has to approve it.".into(),
            0 => "It needs an approval.".into(),
            n => format!("It needs {}.", count(n, "more approval", "more approvals")),
        };
        need("approval", text);
    }
    // Rules name a check as GitHub does, without the workflow it belongs to.
    let passed = |wanted: &str| {
        let mut same = pull.checks.iter().filter(|c| c.name == wanted || c.name.ends_with(&format!(" / {wanted}"))).peekable();
        same.peek().is_some() && same.all(|c| matches!(c.state, CheckState::Passed | CheckState::Skipped))
    };
    let mut wanted: Vec<String> = rules.checks.iter().filter(|name| !passed(name)).cloned().collect();
    for check in pull.checks.iter().filter(|c| c.required && !matches!(c.state, CheckState::Passed | CheckState::Skipped)) {
        if !wanted.iter().any(|name| check.name == *name || check.name.ends_with(&format!(" / {name}"))) {
            wanted.push(check.name.clone());
        }
    }
    if !wanted.is_empty() {
        need("checks", format!("{} to pass: {}.", if wanted.len() == 1 { "A check has" } else { "Checks have" }, wanted.join(", ")));
    }
    let open = pull.threads.iter().filter(|t| !t.resolved).count();
    if rules.resolved && open > 0 {
        need("answers", format!("{} to be resolved.", count(open, "comment in the code has", "comments in the code have")));
    }
    if pull.behind {
        need("update", format!("It has to be updated with {} first.", pull.base));
    }
    if out.is_empty() && state == "BLOCKED" {
        let text = if rules.signed {
            "Its commits have to be signed."
        } else {
            "A rule of this repository blocks merging. GitHub doesn't say which one."
        };
        out.push(Need { what: "rule", text: text.into() });
    }
    out
}

fn read_pull_request(at: &Address, data: &Value, checks: Vec<Check>) -> PullRequest {
    let (repository, node) = (&data["repository"], &data["repository"]["pullRequest"]);
    let viewer = text(&data["viewer"]["login"]);
    let state = node["mergeStateStatus"].as_str().unwrap_or("UNKNOWN");
    let rules = read_rules(&node["baseRef"]);
    let merged = node["state"] == "MERGED";
    let threads: Vec<CommentThread> = nodes(&node["reviewThreads"])
        .map(|thread| {
            let resolved = thread["isResolved"] == true;
            let line = thread["line"].as_u64();
            CommentThread {
                id: text(&thread["id"]),
                path: text(&thread["path"]),
                // One that starts at a removed line and ends at a new one counts them in two different files.
                from: thread["startLine"].as_u64().filter(|from| Some(*from) < line && thread["startDiffSide"] == thread["diffSide"]),
                line,
                old_side: thread["diffSide"] == "LEFT",
                resolved,
                outdated: thread["isOutdated"] == true,
                can_reply: thread["viewerCanReply"] == true,
                can_resolve: thread[if resolved { "viewerCanUnresolve" } else { "viewerCanResolve" }] == true,
                code: nodes(&thread["comments"]).next().map(|first| text(&first["diffHunk"])).unwrap_or_default(),
                comments: read_comments(&thread["comments"]),
            }
        })
        .filter(|thread| !thread.comments.is_empty())
        .collect();
    let left_out = |connection: &Value| connection["totalCount"].as_u64().unwrap_or(0).saturating_sub(nodes(connection).count() as u64);
    let methods = [("squash", "squashMergeAllowed"), ("merge", "mergeCommitAllowed"), ("rebase", "rebaseMergeAllowed")];
    let mut pull = PullRequest {
        id: text(&node["id"]),
        url: at.url(),
        number: at.number,
        title: text(&node["title"]),
        body: text(&node["body"]),
        author: author(node),
        created_at: time(&node["createdAt"]).unwrap_or_default(),
        stage: match node["state"].as_str() {
            Some("MERGED") => Stage::Merged,
            Some("CLOSED") => Stage::Closed,
            _ => Stage::Open,
        },
        ended_at: time(&node["mergedAt"]).or_else(|| time(&node["closedAt"])),
        ended_by: node["mergedBy"]["login"].as_str().filter(|_| merged).map(String::from),
        draft: node["isDraft"] == true,
        base: text(&node["baseRefName"]),
        branch: text(&node["headRefName"]),
        branch_repo: node["headRepository"]["nameWithOwner"].as_str().map(String::from),
        branch_ref: node["headRef"]["id"].as_str().map(String::from),
        // When GitHub doesn't say, it counts as someone else's.
        from_fork: node["isCrossRepository"] != false,
        from_stranger: node["isCrossRepository"] != false && node["viewerDidAuthor"] != true && !is_member(node),
        head: text(&node["headRefOid"]),
        commits: node["commits"]["totalCount"].as_u64().unwrap_or(0),
        additions: node["additions"].as_u64().unwrap_or(0),
        deletions: node["deletions"].as_u64().unwrap_or(0),
        changed_files: node["changedFiles"].as_u64().unwrap_or(0),
        checks,
        conflicts: match node["mergeable"].as_str() {
            Some("CONFLICTING") => Some(true),
            Some("MERGEABLE") => Some(false),
            _ => None,
        },
        behind: state == "BEHIND",
        can_merge_now: matches!(state, "CLEAN" | "HAS_HOOKS" | "UNSTABLE") && node["isDraft"] != true && node["state"] == "OPEN",
        missing: Vec::new(),
        methods: methods
            .into_iter()
            .filter(|(name, allowed)| {
                repository[allowed] == true
                    && !(rules.linear && *name == "merge")
                    && rules.methods.as_ref().is_none_or(|list| list.iter().any(|m| m == name))
            })
            .map(|(name, _)| name)
            .collect(),
        auto_merge_allowed: repository["autoMergeAllowed"] == true,
        auto_merge: node["autoMergeRequest"]["mergeMethod"].as_str().map(str::to_lowercase),
        queue: node["isMergeQueueEnabled"] == true,
        in_queue: node["isInMergeQueue"] == true,
        reviewers: nodes(&node["reviewRequests"])
            .filter_map(|request| {
                let who = &request["requestedReviewer"];
                who["login"].as_str().or(who["combinedSlug"].as_str()).map(String::from)
            })
            .collect(),
        // One that nobody has sent yet, and the empty one GitHub makes around a reply in the code, say nothing.
        reviews: read_comments(&node["reviews"])
            .into_iter()
            .filter(|r| r.verdict.as_deref() != Some("pending") && !(r.verdict.as_deref() == Some("commented") && r.body.trim().is_empty()))
            .collect(),
        comments: read_comments(&node["comments"]),
        older_comments: left_out(&node["reviews"]) + left_out(&node["comments"]) + left_out(&node["reviewThreads"]),
        threads,
        viewer,
        is_mine: node["viewerDidAuthor"] == true,
        can_edit: node["viewerCanUpdate"] == true,
        can_write: matches!(repository["viewerPermission"].as_str(), Some("ADMIN" | "MAINTAIN" | "WRITE")),
        status: "",
    };
    pull.missing = missing(&pull, &rules, state, node["reviewDecision"].as_str());
    pull.status = pull.state_word();
    pull
}

/// All checks of a commit in one. None without any.
fn read_rollup(state: &Value) -> Option<CheckState> {
    Some(match state.as_str()? {
        "SUCCESS" => CheckState::Passed,
        "ERROR" | "FAILURE" => CheckState::Failed,
        _ => CheckState::Running,
    })
}

fn read_active(repo: &Repo, node: &Value, issue: bool, viewer: &str) -> Option<Active> {
    let (number, author) = (node["number"].as_u64()?, author(node));
    let commit = &node["commits"]["nodes"][0]["commit"];
    Some(Active {
        number,
        url: Address { repo: repo.clone(), number, issue }.url(),
        title: text(&node["title"]),
        trusted: is_member(node) || node["author"]["__typename"] == "Bot" || author == viewer,
        author,
        created_at: time(&node["createdAt"])?,
        labels: nodes(&node["labels"]).map(|label| text(&label["name"])).collect(),
        draft: node["isDraft"] == true,
        edited_at: time(&node["lastEditedAt"]),
        head: text(&node["headRefOid"]),
        committed_at: time(&commit["committedDate"]),
        checks: read_rollup(&commit["statusCheckRollup"]["state"]),
    })
}

fn read_listed(repo: &Repo, node: &Value) -> Option<Listed> {
    // Words someone typed can name another repository.
    if !node["repository"]["nameWithOwner"].as_str()?.eq_ignore_ascii_case(&repo.name) {
        return None;
    }
    let issue = node["__typename"] == "Issue";
    let number = node["number"].as_u64()?;
    let rollup = &node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["state"];
    Some(Listed {
        url: Address { repo: repo.clone(), number, issue }.url(),
        number,
        issue,
        title: text(&node["title"]),
        author: author(node),
        updated_at: time(&node["updatedAt"]).unwrap_or_default(),
        labels: nodes(&node["labels"]).map(|label| text(&label["name"])).collect(),
        comments: node["comments"]["totalCount"].as_u64().unwrap_or(0),
        draft: node["isDraft"] == true,
        checks: read_rollup(rollup),
        review: node["reviewDecision"].as_str().map(str::to_lowercase),
        branch: node["headRefName"].as_str().map(String::from),
    })
}

fn read_file(node: &Value, room: &mut usize) -> DiffFileEntry {
    let (additions, deletions) = (node["additions"].as_u64().unwrap_or(0) as usize, node["deletions"].as_u64().unwrap_or(0) as usize);
    let patch = text(&node["patch"]);
    let left_out = patch.len() > *room;
    *room -= if left_out { 0 } else { patch.len() };
    let status = node["status"].as_str().unwrap_or("modified");
    DiffFileEntry {
        path: text(&node["filename"]),
        status: match status {
            "added" => "A",
            "removed" => "D",
            "renamed" => "R",
            _ => "M",
        }
        .into(),
        staged: false,
        unstaged: false,
        additions,
        deletions,
        // GitHub leaves out the lines of binary files and of very long changes. Only the second counts them.
        binary: patch.is_empty()
            && additions + deletions == 0
            && matches!(status, "added" | "removed" | "modified")
            && node["sha"] != EMPTY_FILE,
        truncated: left_out || (patch.is_empty() && additions + deletions > 0),
        patch: if left_out { String::new() } else { patch },
        hunks: Vec::new(),
        old_path: node["previous_filename"].as_str().map(String::from),
        conflict: false,
    }
}

/// The end of a log of GitHub Actions, without its timestamps, colours and markers.
fn read_log(raw: &str) -> String {
    let end = &raw[raw.ceil_char_boundary(raw.len().saturating_sub(MAX_LOG))..];
    // What was cut off ends in the middle of a line.
    let raw = if end.len() == raw.len() { raw } else { end.split_once('\n').map_or(end, |(_, rest)| rest) };
    static NOISE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^\u{feff}?\d{4}-\d\d-\d\dT[\d:.]+Z ?|\x1b\[[0-9;?]*[A-Za-z]|\r$|^##\[endgroup\]$").unwrap());
    let plain = NOISE.replace_all(raw, "");
    // The marker for the end of a group comes after its time, so it's only alone on its line now.
    plain
        .lines()
        .filter(|line| *line != "##[endgroup]")
        .map(|line| line.replacen("##[group]", "", 1).replacen("##[error]", "Error: ", 1).replacen("##[warning]", "Warning: ", 1))
        .collect::<Vec<_>>()
        .join("\n")
}

impl GitHub {
    /// Runs `gh`, as the account chosen for the repository when there is one. `reads` is false for a change: it's never
    /// tried again as somebody else.
    async fn gh(&self, repo: &Repo, args: &[&str], input: Option<&Value>, reads: bool) -> HostResult<Answer> {
        if let Some(until) = PAUSED.lock().expect("pause lock").get(&self.host).copied().filter(|until| *until > Utc::now()) {
            let mut problem =
                Problem::new(ProblemKind::RateLimited, format!("{} asked for a pause after many requests.", name_of(&self.host)));
            problem.retry_at = Some(until);
            return Err(problem);
        }
        let chosen = self.store.code_host_account(&repo.key()).ok().flatten();
        let first = self.gh_as(chosen.as_deref(), args, input).await;
        let Err(problem) = first else { return first };
        match problem.kind {
            ProblemKind::RateLimited => Err(self.pause(problem).await),
            // Another account can be the one that may see this repository. It's remembered from then on. A log or an
            // issue that isn't there says nothing about the account.
            ProblemKind::NotFound if reads => {
                let mut others = accounts(&self.host).await.unwrap_or_default();
                others.retain(|account| chosen.as_ref().map_or(!account.active, |login| *login != account.login));
                if others.is_empty() || self.sees(chosen.as_deref(), repo).await != Some(false) {
                    return Err(problem);
                }
                for account in others {
                    if self.sees(Some(&account.login), repo).await == Some(true) {
                        let _ = self.store.set_code_host_account(&repo.key(), &account.login);
                        return self.gh_as(Some(&account.login), args, input).await;
                    }
                }
                Err(problem)
            }
            _ => Err(problem),
        }
    }

    /// Whether an account may see the repository. `None` when that can't be found out now.
    async fn sees(&self, login: Option<&str>, repo: &Repo) -> Option<bool> {
        match self.gh_as(login, &["api", "--hostname", &self.host, &format!("repos/{}", repo.name)], None).await {
            Ok(_) => Some(true),
            Err(problem) => (problem.kind == ProblemKind::NotFound).then_some(false),
        }
    }

    async fn gh_as(&self, login: Option<&str>, args: &[&str], input: Option<&Value>) -> HostResult<Answer> {
        let token = match login {
            Some(login) => {
                let answer = run(&self.host, &["auth", "token", "--hostname", &self.host, "--user", login], None, None).await?;
                if !answer.ok {
                    let mut problem =
                        Problem::new(ProblemKind::SignedOut, format!("{login} isn't signed in to {} anymore.", name_of(&self.host)));
                    problem.command = Some(sign_in(&self.host));
                    return Err(problem);
                }
                Some(answer.out.trim().to_string())
            }
            None => None,
        };
        let answer = run(&self.host, args, input.map(Value::to_string), token).await?;
        // A question can be answered in part, for example without the rules someone may not see.
        let data = serde_json::from_str::<Value>(&answer.out).ok().filter(|_| args.contains(&"graphql"));
        let useful = data.is_some_and(|body| body["data"].as_object().is_some_and(has_answer));
        if answer.ok || useful { Ok(answer) } else { Err(problem_of(&self.host, &answer)) }
    }

    /// Finds out how long to leave the host alone, and does.
    async fn pause(&self, mut problem: Problem) -> Problem {
        // Asking this is free and allowed even then.
        let asked = run(&self.host, &["api", "--hostname", &self.host, "rate_limit"], None, None).await;
        let body: Value = asked.ok().and_then(|answer| serde_json::from_str(&answer.out).ok()).unwrap_or_default();
        let ends = body["resources"]
            .as_object()
            .into_iter()
            .flat_map(|limits| ["graphql", "core"].iter().filter_map(|name| limits.get(*name)))
            .filter(|limit| limit["remaining"] == 0)
            .filter_map(|limit| Utc.timestamp_opt(limit["reset"].as_i64()?, 0).single())
            .max();
        // The limit for too many requests at once has no end to ask for. GitHub suggests a minute.
        let until = ends.unwrap_or_else(|| Utc::now() + chrono::Duration::minutes(1));
        PAUSED.lock().expect("pause lock").insert(self.host.clone(), until);
        problem.retry_at = Some(until);
        problem
    }

    async fn ask(&self, repo: &Repo, query: &str, mut variables: Value) -> HostResult<Value> {
        if let Some((owner, name)) = repo.name.split_once('/')
            && query.contains("$owner")
        {
            variables["owner"] = owner.into();
            variables["name"] = name.into();
        }
        let operation = query.split_whitespace().nth(1).and_then(|name| name.split('(').next()).unwrap_or_default();
        let body = json!({ "operationName": operation, "query": query, "variables": variables });
        let reads = !query.starts_with("mutation");
        let answer = self.gh(repo, &["api", "graphql", "--hostname", &self.host, "--input", "-"], Some(&body), reads).await?;
        let reply: Value = serde_json::from_str(&answer.out)
            .map_err(|_| Problem::new(ProblemKind::Offline, format!("{} sent an answer NB Code can't read.", name_of(&self.host))))?;
        Ok(reply["data"].clone())
    }

    async fn change(&self, repo: &Repo, name: &str, input_type: &str, input: Value) -> HostResult<()> {
        self.ask(repo, &mutation(name, input_type), json!({ "input": input })).await.map(|_| ())
    }

    async fn rest(&self, repo: &Repo, method: &str, path: &str, body: Option<Value>) -> HostResult<String> {
        let path = format!("repos/{}/{path}", repo.name);
        let mut args = vec!["api", "--hostname", &self.host, "--method", method, &path];
        if body.is_some() {
            args.extend(["--input", "-"]);
        }
        self.gh(repo, &args, body.as_ref(), method == "GET").await.map(|answer| answer.out)
    }

    fn not_there(&self) -> Problem {
        Problem::new(ProblemKind::NotFound, format!("{} doesn't have this, or doesn't show it to your account.", name_of(&self.host)))
    }
}

/// Whether anything that was asked for came back. The account's own name always does.
fn has_answer(data: &serde_json::Map<String, Value>) -> bool {
    data.iter().any(|(name, value)| match name.as_str() {
        "viewer" => false,
        "repository" => value
            .as_object()
            .is_some_and(|repo| ["pullRequest", "issue"].iter().all(|field| repo.get(*field).is_none_or(|found| !found.is_null()))),
        // A search of a repository nobody may see finds nothing instead of failing.
        "search" => false,
        _ => !value.is_null(),
    })
}

#[async_trait]
impl CodeHost for GitHub {
    async fn base_of(&self, repo: &Repo) -> HostResult<Repo> {
        if let Some(known) = PARENTS.lock().expect("parents lock").get(&repo.key()) {
            return Ok(known.clone());
        }
        let data = self.ask(repo, PARENT, json!({})).await?;
        let found = &data["repository"];
        let name = found["parent"]["nameWithOwner"].as_str().or(found["nameWithOwner"].as_str()).unwrap_or(&repo.name);
        let base = Repo { host: self.host.clone(), name: name.into() };
        PARENTS.lock().expect("parents lock").insert(repo.key(), base.clone());
        Ok(base)
    }

    async fn pull_request(&self, at: &Address) -> HostResult<PullRequest> {
        let cloud = self.host == "github.com" || self.host.ends_with(".ghe.com");
        let query = PULL_REQUEST.replace("#RULES", if cloud { RULES } else { "" }) + CHECK_FIELDS;
        let data = self.ask(&at.repo, &query, json!({ "number": at.number })).await?;
        if data["repository"]["pullRequest"].is_null() {
            return Err(self.not_there());
        }
        let contexts =
            |data: &Value| data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"].clone();
        let mut page = contexts(&data);
        let mut checks: Vec<Value> = nodes(&page).cloned().collect();
        while page["pageInfo"]["hasNextPage"] == true && checks.len() < 1000 {
            let more = format!("{MORE_CHECKS}{CHECK_FIELDS}");
            let next = self.ask(&at.repo, &more, json!({ "number": at.number, "after": page["pageInfo"]["endCursor"] })).await?;
            page = contexts(&next);
            checks.extend(nodes(&page).cloned());
        }
        Ok(read_pull_request(at, &data, read_checks(checks)))
    }

    async fn files(&self, at: &Address) -> HostResult<Vec<DiffFileEntry>> {
        let path = format!("repos/{}/pulls/{}/files?per_page=100", at.repo.name, at.number);
        let answer = self.gh(&at.repo, &["api", "--hostname", &self.host, "--paginate", &path], None, true).await?;
        let mut room = MAX_PATCHES;
        // One list per page, which some versions of gh join and others don't.
        let pages = serde_json::Deserializer::from_str(&answer.out).into_iter::<Vec<Value>>();
        Ok(pages.filter_map(Result::ok).flatten().map(|file| read_file(&file, &mut room)).collect())
    }

    async fn log(&self, at: &Address, check: &Check) -> HostResult<String> {
        let (kind, id) = check.id.split_once(':').unwrap_or_default();
        match kind {
            "job" => match self.rest(&at.repo, "GET", &format!("actions/jobs/{id}/logs"), None).await {
                Ok(raw) => Ok(read_log(&raw)),
                Err(problem) if check.state == CheckState::Running && problem.kind == ProblemKind::NotFound => {
                    Err(Problem::new(ProblemKind::NotFound, "The log is there once the check has finished."))
                }
                Err(problem) if problem.kind == ProblemKind::NotFound || problem.text.contains("410") => {
                    Err(Problem::new(ProblemKind::NotFound, format!("{} doesn't keep this log anymore.", name_of(&self.host))))
                }
                Err(problem) => Err(problem),
            },
            "run" => {
                let body: Value =
                    serde_json::from_str(&self.rest(&at.repo, "GET", &format!("check-runs/{id}"), None).await?).unwrap_or_default();
                let parts = ["title", "summary", "text"].map(|part| text(&body["output"][part]));
                Ok(parts.into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join("\n\n"))
            }
            _ => Ok(check.note.clone()),
        }
    }

    async fn issue(&self, at: &Address) -> HostResult<Issue> {
        let data = self.ask(&at.repo, ISSUE, json!({ "number": at.number })).await?;
        let node = &data["repository"]["issue"];
        if node.is_null() {
            return Err(self.not_there());
        }
        let comments = read_comments(&node["comments"]);
        Ok(Issue {
            url: at.url(),
            number: at.number,
            title: text(&node["title"]),
            body: text(&node["body"]),
            author: author(node),
            created_at: time(&node["createdAt"]).unwrap_or_default(),
            open: node["state"] == "OPEN",
            labels: nodes(&node["labels"]).map(|label| text(&label["name"])).collect(),
            older_comments: node["comments"]["totalCount"].as_u64().unwrap_or(0).saturating_sub(nodes(&node["comments"]).count() as u64),
            comments,
        })
    }

    async fn list(&self, repo: &Repo, which: Which, narrow: Narrow, words: &str) -> HostResult<Vec<Listed>> {
        let words = words.trim();
        let number: Option<u32> = words.trim_start_matches('#').parse().ok();
        let mut search = format!("repo:{} is:open sort:updated-desc", repo.name);
        search += match which {
            Which::Pulls => " is:pr",
            Which::Issues => " is:issue",
            Which::All => "",
        };
        search += match (narrow, which) {
            (Narrow::None, _) => "",
            (Narrow::Mine, Which::Issues) => " assignee:@me",
            (Narrow::Mine, _) => " author:@me",
            (Narrow::ReviewRequested, _) => " review-requested:@me",
            (Narrow::Failing, _) => " status:failure",
        };
        if !words.is_empty() {
            search += &format!(" {words}");
        }
        let variables = json!({ "search": search, "number": number.unwrap_or(0), "exact": number.is_some() });
        let data = self.ask(repo, LIST, variables).await?;
        // The one with that number comes first, also when it's closed already.
        let exact = Some(&data["repository"]["issueOrPullRequest"]).filter(|found| match which {
            Which::Pulls => found["__typename"] == "PullRequest",
            Which::Issues => found["__typename"] == "Issue",
            Which::All => !found.is_null(),
        });
        let mut rows: Vec<Listed> = Vec::new();
        for row in exact.into_iter().chain(nodes(&data["search"])).filter_map(|node| read_listed(repo, node)) {
            if !rows.iter().any(|known| known.number == row.number) {
                rows.push(row);
            }
        }
        Ok(rows)
    }

    async fn activity(&self, repo: &Repo) -> HostResult<Activity> {
        let data = self.ask(repo, ACTIVITY, json!({})).await?;
        let (viewer, found) = (text(&data["viewer"]["login"]), &data["repository"]);
        let main = &found["defaultBranchRef"];
        Ok(Activity {
            pulls: nodes(&found["pullRequests"]).filter_map(|node| read_active(repo, node, false, &viewer)).collect(),
            issues: nodes(&found["issues"]).filter_map(|node| read_active(repo, node, true, &viewer)).collect(),
            main: main["target"]["oid"].as_str().map(|head| MainBranch {
                name: text(&main["name"]),
                head: head.into(),
                checks: read_rollup(&main["target"]["statusCheckRollup"]["state"]),
            }),
        })
    }

    async fn of_branch(&self, base: &Repo, from: &Repo, branch: &str) -> HostResult<Vec<(Address, String, bool)>> {
        let mut found = Vec::new();
        for repo in std::iter::once(base).chain(Some(from).filter(|from| !from.same(base))) {
            let data = self.ask(repo, OF_BRANCH, json!({ "branch": branch })).await?;
            // A branch of the same name in somebody else's copy is another branch.
            let ours =
                |node: &&Value| node["headRepository"]["nameWithOwner"].as_str().is_some_and(|name| name.eq_ignore_ascii_case(&from.name));
            found.extend(nodes(&data["repository"]["pullRequests"]).filter(ours).filter_map(|node| {
                let at = Address { repo: repo.clone(), number: node["number"].as_u64()?, issue: false };
                Some((at, text(&node["headRefOid"]), node["state"] == "OPEN"))
            }));
        }
        Ok(found)
    }

    async fn create(&self, base: &Repo, new: NewPullRequest<'_>) -> HostResult<Address> {
        let head = match new.branch_repo.name.split_once('/') {
            Some((owner, _)) if !new.branch_repo.same(base) => format!("{owner}:{}", new.branch),
            _ => new.branch.to_string(),
        };
        let body = json!({ "title": new.title, "body": new.body, "base": new.base, "head": head, "draft": new.draft });
        let made: Value = serde_json::from_str(&self.rest(base, "POST", "pulls", Some(body)).await?).unwrap_or_default();
        let number = made["number"].as_u64().ok_or_else(|| self.not_there())?;
        Ok(Address { repo: base.clone(), number, issue: false })
    }

    async fn act(&self, pull: &PullRequest, action: &Action) -> HostResult<()> {
        let Some(at) = Address::parse(&pull.url) else { return Err(self.not_there()) };
        let (repo, id) = (&at.repo, &pull.id);
        match action {
            Action::Comment { body } => self.change(repo, "addComment", "AddCommentInput", json!({ "subjectId": id, "body": body })).await,
            Action::Reply { thread, body } => {
                let input = json!({ "pullRequestReviewThreadId": thread, "body": body });
                self.change(repo, "addPullRequestReviewThreadReply", "AddPullRequestReviewThreadReplyInput", input).await
            }
            Action::Resolve { thread, resolved: true } => {
                self.change(repo, "resolveReviewThread", "ResolveReviewThreadInput", json!({ "threadId": thread })).await
            }
            Action::Resolve { thread, resolved: false } => {
                self.change(repo, "unresolveReviewThread", "UnresolveReviewThreadInput", json!({ "threadId": thread })).await
            }
            Action::Review { verdict, body, comments, head } => {
                let side = |old: bool| if old { "LEFT" } else { "RIGHT" };
                let threads: Vec<Value> = comments
                    .iter()
                    .map(|c| {
                        let mut thread = json!({ "path": c.path, "line": c.line, "side": side(c.old_side), "body": c.body });
                        if let Some(from) = c.from.filter(|from| *from < c.line) {
                            (thread["startLine"], thread["startSide"]) = (json!(from), json!(side(c.old_side)));
                        }
                        thread
                    })
                    .collect();
                let input =
                    json!({ "pullRequestId": id, "commitOID": head, "event": verdict.to_uppercase(), "body": body, "threads": threads });
                self.change(repo, "addPullRequestReview", "AddPullRequestReviewInput", input).await
            }
            Action::Reviewers { login, wanted } => {
                let body = match login.split_once('/') {
                    Some((_, team)) => json!({ "reviewers": [], "team_reviewers": [team] }),
                    None => json!({ "reviewers": [login] }),
                };
                let method = if *wanted { "POST" } else { "DELETE" };
                self.rest(repo, method, &format!("pulls/{}/requested_reviewers", at.number), Some(body)).await.map(|_| ())
            }
            Action::Draft { draft: true } => {
                self.change(repo, "convertPullRequestToDraft", "ConvertPullRequestToDraftInput", json!({ "pullRequestId": id })).await
            }
            Action::Draft { draft: false } => {
                self.change(repo, "markPullRequestReadyForReview", "MarkPullRequestReadyForReviewInput", json!({ "pullRequestId": id }))
                    .await
            }
            Action::Merge { method, head, when_ready: true } => {
                let input = json!({ "pullRequestId": id, "expectedHeadOid": head, "mergeMethod": method.to_uppercase() });
                self.change(repo, "enablePullRequestAutoMerge", "EnablePullRequestAutoMergeInput", input).await
            }
            Action::Merge { head, .. } if pull.queue => {
                self.change(repo, "enqueuePullRequest", "EnqueuePullRequestInput", json!({ "pullRequestId": id, "expectedHeadOid": head }))
                    .await
            }
            Action::Merge { method, head, .. } => {
                let input = json!({ "pullRequestId": id, "expectedHeadOid": head, "mergeMethod": method.to_uppercase() });
                self.change(repo, "mergePullRequest", "MergePullRequestInput", input).await
            }
            Action::StopAutoMerge if pull.in_queue => {
                self.change(repo, "dequeuePullRequest", "DequeuePullRequestInput", json!({ "id": id })).await
            }
            Action::StopAutoMerge => {
                self.change(repo, "disablePullRequestAutoMerge", "DisablePullRequestAutoMergeInput", json!({ "pullRequestId": id })).await
            }
            Action::UpdateBranch { head } => {
                let input = json!({ "pullRequestId": id, "expectedHeadOid": head });
                self.change(repo, "updatePullRequestBranch", "UpdatePullRequestBranchInput", input).await
            }
            Action::Rerun { check } => {
                let job = check
                    .strip_prefix("job:")
                    .filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
                    .ok_or_else(|| Problem::new(ProblemKind::Refused, "This check can only be started again where it runs."))?;
                self.rest(repo, "POST", &format!("actions/jobs/{job}/rerun"), None).await.map(|_| ())
            }
            Action::Close { closed: true } => {
                self.change(repo, "closePullRequest", "ClosePullRequestInput", json!({ "pullRequestId": id })).await
            }
            Action::Close { closed: false } => {
                self.change(repo, "reopenPullRequest", "ReopenPullRequestInput", json!({ "pullRequestId": id })).await
            }
            Action::DeleteBranch => {
                let Some(branch) = &pull.branch_ref else { return Ok(()) };
                self.change(repo, "deleteRef", "DeleteRefInput", json!({ "refId": branch })).await
            }
        }
    }

    async fn people(&self, at: &Address, words: &str) -> HostResult<Vec<String>> {
        let data = self.ask(&at.repo, PEOPLE, json!({ "number": at.number, "words": words.trim() })).await?;
        let repository = &data["repository"];
        let suggested = repository["pullRequest"]["suggestedReviewers"].as_array().into_iter().flatten().map(|who| &who["reviewer"]);
        let author = author(&repository["pullRequest"]);
        let mut logins: Vec<String> = Vec::new();
        for who in suggested.chain(nodes(&repository["assignableUsers"])) {
            let login = text(&who["login"]);
            let fits = login.to_lowercase().contains(&words.trim().to_lowercase()) || !who["login"].is_null() && words.trim().is_empty();
            if fits && login != author && !logins.contains(&login) {
                logins.push(login);
            }
        }
        Ok(logins)
    }

    async fn accounts(&self) -> HostResult<Vec<Account>> {
        accounts(&self.host).await
    }
}

const DEFAULT_GITHUB_HOST: &str = "github.com";
const GITHUB_MCP_URL: &str = "https://api.githubcopilot.com/mcp/";
const GITHUB_DEVICE_URL: &str = "https://github.com/login/device";

#[derive(Debug, Clone, Default, serde::Serialize)]
struct DeviceLoginState {
    /// `"idle"` | `"pending"` | `"completed"` | `"failed"`
    status: String,
    user_code: Option<String>,
    verification_uri: Option<String>,
    message: Option<String>,
}

static DEVICE_LOGIN: LazyLock<Mutex<DeviceLoginState>> =
    LazyLock::new(|| Mutex::new(DeviceLoginState { status: "idle".into(), user_code: None, verification_uri: None, message: None }));

/// Parses the 8-char device code (`ABCD-1234`) from `gh auth login --web` output.
fn parse_device_code(text: &str) -> Option<String> {
    static CODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b([A-Z0-9]{4}-[A-Z0-9]{4})\b").unwrap());
    CODE.captures(text).map(|cap| cap[1].to_string())
}

pub async fn is_signed_in_cached() -> bool {
    accounts(DEFAULT_GITHUB_HOST).await.map(|list| !list.is_empty()).unwrap_or(false)
}

async fn github_status_json(state: &AppState, refresh: bool) -> Value {
    if refresh {
        ACCOUNTS.lock().expect("accounts lock").remove(DEFAULT_GITHUB_HOST);
    }
    let (installed, found, command) = match accounts(DEFAULT_GITHUB_HOST).await {
        Ok(list) => (true, list, Some(sign_in(DEFAULT_GITHUB_HOST))),
        Err(problem) if problem.kind == ProblemKind::NoTool => {
            (false, Vec::new(), problem.command.or_else(|| Some("gh auth login".into())))
        }
        Err(_) => (true, Vec::new(), Some(sign_in(DEFAULT_GITHUB_HOST))),
    };
    let active_account = found.iter().find(|a| a.active).or(found.first()).map(|a| a.login.clone());
    let mcp_card = state.mcp.list_connectors().into_iter().find(|c| c.id == "github");
    let mcp_configured = mcp_card.is_some();
    let mcp_enabled = mcp_card.as_ref().is_some_and(|c| c.enabled);
    let mcp_connected = mcp_card.as_ref().is_some_and(|c| c.keychain_connected || c.status == "connected");
    let mcp_tool_count = mcp_card.as_ref().map_or(0, |c| c.cached_tool_count);
    json!({
        "host": DEFAULT_GITHUB_HOST,
        "installed": installed,
        "signed_in": !found.is_empty(),
        "active_account": active_account,
        "accounts": found.iter().map(|a| json!({ "login": a.login, "active": a.active })).collect::<Vec<_>>(),
        "sign_in_command": command,
        "mcp_configured": mcp_configured,
        "mcp_enabled": mcp_enabled,
        "mcp_connected": mcp_connected,
        "mcp_tool_count": mcp_tool_count,
    })
}

async fn github_status_api(State(state): State<Arc<AppState>>) -> Json<Value> {
    Json(github_status_json(&state, false).await)
}

async fn github_test_api(State(state): State<Arc<AppState>>) -> Json<Value> {
    let mut status = github_status_json(&state, true).await;
    let ok = status["signed_in"].as_bool().unwrap_or(false);
    status["ok"] = json!(ok);
    Json(status)
}

/// Bridges an existing `gh` CLI sign-in to NB Code's GitHub MCP connector server-side,
/// saving the token directly into the Keychain without ever exposing it over HTTP.
async fn github_sync_mcp_api(State(state): State<Arc<AppState>>, by: ByAgent) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, "Only a person can connect GitHub tools.");
    }
    let answer = match run(DEFAULT_GITHUB_HOST, &["auth", "token", "--hostname", DEFAULT_GITHUB_HOST], None, None).await {
        Ok(ans) => ans,
        Err(problem) => return problem.into_response(),
    };
    let token = answer.out.trim();
    if !answer.ok || token.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "Sign in to GitHub first with `gh auth login`.");
    }
    let has_server = state.mcp.list_connectors().iter().any(|c| c.id == "github");
    if has_server {
        if let Err(err) = state.mcp.set_keychain_token("github", token) {
            return fail(StatusCode::INTERNAL_SERVER_ERROR, nb_core::redact_text(&format!("Could not save GitHub token: {err}")));
        }
        let _ = state.mcp.set_enabled("github", true);
    } else if let Err(err) = state.mcp.save_custom(SaveMcpReq {
        name: "github".into(),
        transport: "http".into(),
        command: None,
        args: Vec::new(),
        url: Some(GITHUB_MCP_URL.into()),
        enabled: true,
        bearer_token: Some(token.to_string()),
        env: Default::default(),
    }) {
        return fail(StatusCode::BAD_REQUEST, nb_core::redact_text(&err.to_string()));
    }
    let cwd = std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_else(|_| "/tmp".into());
    let probe = state.mcp.probe_server("github", &cwd).await;
    let mut status = github_status_json(&state, false).await;
    status["ok"] = json!(probe.ok);
    status["probe"] = json!(probe);
    Json(status).into_response()
}

#[derive(serde::Deserialize)]
struct SwitchAccountReq {
    login: String,
}

/// Switches the active `gh` CLI account cleanly without opening a terminal.
async fn github_switch_account_api(State(state): State<Arc<AppState>>, by: ByAgent, Json(req): Json<SwitchAccountReq>) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, "Only a person can switch GitHub accounts.");
    }
    let login = req.login.trim();
    if login.is_empty()
        || login.len() > 64
        || login.starts_with('-')
        || !login.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return fail(StatusCode::BAD_REQUEST, "Invalid GitHub username.");
    }
    let answer = match run(DEFAULT_GITHUB_HOST, &["auth", "switch", "--hostname", DEFAULT_GITHUB_HOST, "--user", login], None, None).await {
        Ok(ans) => ans,
        Err(problem) => return problem.into_response(),
    };
    if !answer.ok {
        let msg = if !answer.err.trim().is_empty() { answer.err.trim().to_string() } else { "Could not switch GitHub account.".into() };
        return fail(StatusCode::BAD_REQUEST, nb_core::redact_text(&msg));
    }
    let mut status = github_status_json(&state, true).await;
    status["ok"] = json!(true);
    Json(status).into_response()
}

/// Starts a native in-app GitHub browser device-code sign-in via `gh auth login --web` (no terminal needed).
async fn github_device_login_start_api(by: ByAgent) -> Response {
    if by.0 {
        return fail(StatusCode::FORBIDDEN, "Only a person can sign in to GitHub.");
    }
    {
        let mut guard = DEVICE_LOGIN.lock().expect("device login lock");
        *guard = DeviceLoginState {
            status: "pending".into(),
            user_code: None,
            verification_uri: Some(GITHUB_DEVICE_URL.into()),
            message: Some("Starting GitHub sign-in…".into()),
        };
    }

    let mut command = Command::new(program());
    command
        .args(["auth", "login", "--hostname", DEFAULT_GITHUB_HOST, "--git-protocol", "https", "--web"])
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("BROWSER", "true")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(err) => {
            let msg = if err.kind() == std::io::ErrorKind::NotFound {
                "Install GitHub CLI (`gh`) first to sign in with one click.".to_string()
            } else {
                format!("Could not start `gh auth login`: {err}")
            };
            let state = DeviceLoginState { status: "failed".into(), user_code: None, verification_uri: None, message: Some(msg.clone()) };
            *DEVICE_LOGIN.lock().expect("device login lock") = state;
            return fail(StatusCode::BAD_REQUEST, msg);
        }
    };
    let mut stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    // Wait briefly for the 8-character device code to appear, then hand off polling to a background task.
    let (tx, mut rx) = tokio::sync::mpsc::channel::<String>(32);
    let spawn_reader = |stream: Option<tokio::process::ChildStdout>, tx: tokio::sync::mpsc::Sender<String>| {
        if let Some(mut s) = stream {
            tokio::spawn(async move {
                let mut buf = [0u8; 1024];
                while let Ok(n) = s.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                    let _ = tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).await;
                }
            });
        }
    };
    spawn_reader(stdout, tx.clone());
    if let Some(mut s) = stderr {
        let tx2 = tx.clone();
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            while let Ok(n) = s.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                let _ = tx2.send(String::from_utf8_lossy(&buf[..n]).into_owned()).await;
            }
        });
    }
    drop(tx);

    let mut acc = String::new();
    let mut found_code: Option<String> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Some(chunk)) => {
                acc.push_str(&chunk);
                if let Some(code) = parse_device_code(&acc) {
                    found_code = Some(code);
                    // Press Enter so `gh` proceeds to wait for approval (BROWSER=true prevents duplicate popups).
                    if let Some(mut input) = stdin.take() {
                        let _ = input.write_all(b"\n").await;
                    }
                    break;
                }
            }
            _ => break,
        }
    }

    if let Some(ref code) = found_code {
        if let Some(url) = crate::opener::web_address(GITHUB_DEVICE_URL) {
            let _ = crate::opener::open_web(&url).await;
        }
        *DEVICE_LOGIN.lock().expect("device login lock") = DeviceLoginState {
            status: "pending".into(),
            user_code: Some(code.clone()),
            verification_uri: Some(GITHUB_DEVICE_URL.into()),
            message: Some("Enter the code in GitHub in your browser to finish signing in.".into()),
        };
        tokio::spawn(async move {
            let outcome = tokio::time::timeout(Duration::from_secs(300), child.wait()).await;
            let mut guard = DEVICE_LOGIN.lock().expect("device login lock");
            match outcome {
                Ok(Ok(status)) if status.success() => {
                    ACCOUNTS.lock().expect("accounts lock").remove(DEFAULT_GITHUB_HOST);
                    guard.status = "completed".into();
                    guard.message = Some("Signed in to GitHub.".into());
                }
                _ => {
                    guard.status = "failed".into();
                    guard.message = Some("GitHub sign-in did not complete. Try again.".into());
                }
            }
        });
    } else {
        let _ = child.kill().await;
        let msg = "Could not start GitHub device sign-in. You can still run `gh auth login`.".to_string();
        *DEVICE_LOGIN.lock().expect("device login lock") =
            DeviceLoginState { status: "failed".into(), user_code: None, verification_uri: None, message: Some(msg.clone()) };
        return fail(StatusCode::BAD_REQUEST, msg);
    }

    let snapshot = DEVICE_LOGIN.lock().expect("device login lock").clone();
    Json(json!(snapshot)).into_response()
}

async fn github_device_login_status_api() -> Json<Value> {
    let snapshot = DEVICE_LOGIN.lock().expect("device login lock").clone();
    Json(json!(snapshot))
}

pub fn integration_routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/integrations/github", get(github_status_api))
        .route("/api/integrations/github/test", post(github_test_api))
        .route("/api/integrations/github/sync-mcp", post(github_sync_mcp_api))
        .route("/api/integrations/github/switch-account", post(github_switch_account_api))
        .route("/api/integrations/github/device-login", get(github_device_login_status_api).post(github_device_login_start_api))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::code_host::tests::{pull, repo, thread};

    /// A folder with the answers of a `gh` that isn't GitHub's.
    pub struct Fake {
        pub dir: std::path::PathBuf,
        pub gh: std::path::PathBuf,
    }

    impl Fake {
        #[cfg(unix)]
        pub fn new() -> Self {
            let dir = std::env::temp_dir().join(nb_core::new_id("nb-gh"));
            std::fs::create_dir(&dir).unwrap();
            let gh = dir.join("gh");
            std::os::unix::fs::symlink(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/gh"), &gh).unwrap();
            Self { dir, gh }
        }

        #[cfg(windows)]
        pub fn new() -> Self {
            let dir = std::env::temp_dir().join(nb_core::new_id("nb-gh"));
            std::fs::create_dir(&dir).unwrap();
            let gh = dir.join("gh.cmd");
            std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/testdata/gh"), dir.join("gh")).unwrap();
            std::fs::write(&gh, format!("@\"{}\" \"%~dp0gh\" %*\r\n", nb_core::git_bash().display())).unwrap();
            Self { dir, gh }
        }

        pub fn answers(&self, name: &str, body: &Value) {
            let _ = std::fs::remove_file(self.dir.join(format!("{name}.err")));
            std::fs::write(self.dir.join(format!("{name}.out")), body.to_string()).unwrap();
        }

        pub fn refuses(&self, name: &str, error: &str) {
            let _ = std::fs::remove_file(self.dir.join(format!("{name}.out")));
            std::fs::write(self.dir.join(format!("{name}.err")), error).unwrap();
        }

        pub fn signed_in(&self, host: &str, logins: &[&str]) {
            let accounts: Vec<String> = logins
                .iter()
                .enumerate()
                .map(|(i, login)| format!("  ✓ Logged in to {host} account {login} (keyring)\n  - Active account: {}\n", i == 0))
                .collect();
            std::fs::write(self.dir.join("accounts.out"), format!("{host}\n{}", accounts.join("\n"))).unwrap();
        }

        /// Every call so far that has `word` in it: the token, the arguments and what was sent.
        pub fn calls(&self, word: &str) -> Vec<String> {
            let all = std::fs::read_to_string(self.dir.join("calls")).unwrap_or_default();
            all.lines().filter(|line| line.contains(word)).map(String::from).collect()
        }
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// What GitHub answers about an open pull request with nothing in its way.
    pub fn answer(change: impl FnOnce(&mut Value)) -> Value {
        let mut node: Value = serde_json::from_str(
            r#"{
            "id": "PR_1", "number": 42, "title": "Fix the header", "body": "It jumped.", "createdAt": "2026-07-01T10:00:00Z",
            "state": "OPEN", "isDraft": false, "author": { "login": "mona" }, "mergedAt": null, "closedAt": null, "mergedBy": null,
            "baseRefName": "main", "headRefName": "fix", "headRefOid": "aaa", "isCrossRepository": false,
            "headRepository": { "nameWithOwner": "o/r" }, "headRef": { "id": "REF_1" }, "additions": 3, "deletions": 1, "changedFiles": 1,
            "mergeable": "MERGEABLE", "mergeStateStatus": "CLEAN", "reviewDecision": null, "isInMergeQueue": false,
            "isMergeQueueEnabled": false, "autoMergeRequest": null, "viewerCanUpdate": true, "viewerDidAuthor": true,
            "reviewRequests": { "nodes": [] }, "reviews": { "totalCount": 0, "nodes": [] }, "comments": { "totalCount": 0, "nodes": [] },
            "reviewThreads": { "totalCount": 0, "nodes": [] },
            "commits": { "totalCount": 1, "nodes": [{ "commit": { "statusCheckRollup": { "contexts": { "pageInfo": { "hasNextPage": false }, "nodes": [] } } } }] },
            "baseRef": null
        }"#,
        )
        .unwrap();
        change(&mut node);
        json!({ "data": { "viewer": { "login": "mona" }, "repository": {
            "mergeCommitAllowed": true, "squashMergeAllowed": true, "rebaseMergeAllowed": false, "autoMergeAllowed": true,
            "viewerPermission": "WRITE", "pullRequest": node
        } } })
    }

    pub fn check_run(name: &str, conclusion: Option<&str>) -> Value {
        json!({
            "__typename": "CheckRun", "databaseId": 5, "name": name, "status": if conclusion.is_some() { "COMPLETED" } else { "IN_PROGRESS" },
            "conclusion": conclusion, "startedAt": "2026-07-01T10:00:00Z", "completedAt": conclusion.map(|_| "2026-07-01T10:05:00Z"),
            "detailsUrl": "https://github.com/o/r/actions/runs/1/job/5", "title": null, "isRequired": false,
            "checkSuite": { "app": { "name": "GitHub Actions" }, "workflowRun": { "workflow": { "name": "CI" } } }
        })
    }

    fn at(host: &str) -> Address {
        Address { repo: Repo { host: host.into(), name: "o/r".into() }, number: 42, issue: false }
    }

    fn read_one(change: impl FnOnce(&mut Value)) -> PullRequest {
        let data = answer(change)["data"].clone();
        let checks =
            nodes(&data["repository"]["pullRequest"]["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]).cloned().collect();
        read_pull_request(&at("github.com"), &data, read_checks(checks))
    }

    #[test]
    fn refusals_become_words_and_a_way_out() {
        let said =
            |code: i32, out: &str, err: &str| problem_of("github.com", &Answer { ok: false, code, out: out.into(), err: err.into() });
        use ProblemKind::*;
        for (code, out, err, kind) in [
            (4, "", "To get started with GitHub CLI, please run:  gh auth login", SignedOut),
            (1, r#"{"message":"Bad credentials"}"#, "gh: Bad credentials (HTTP 401)", SignedOut),
            (1, "", "gh: API rate limit exceeded for user ID 1. (HTTP 403)", RateLimited),
            (1, r#"{"errors":[{"type":"RATE_LIMITED","message":"API rate limit exceeded"}]}"#, "", RateLimited),
            (1, "", "gh: You have exceeded a secondary rate limit. (HTTP 403)", RateLimited),
            (
                1,
                r#"{"data":{"repository":null},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a Repository"}]}"#,
                "",
                NotFound,
            ),
            (1, "", "gh: Not Found (HTTP 404)", NotFound),
            (1, "", "error connecting to api.github.com\ncheck your internet connection", Offline),
            (1, "", "gh: Bad Gateway (HTTP 502)", Offline),
            (1, r#"{"errors":[{"message":"Head branch was modified. Review and try the merge again."}]}"#, "", Moved),
            (1, "", "gh: Resource protected by organization SAML enforcement. (HTTP 403)", Refused),
        ] {
            assert_eq!(said(code, out, err).kind, kind, "{out}{err}");
        }
        assert_eq!(said(4, "", "").command.as_deref(), Some("gh auth login"));
        assert_eq!(
            said(1, r#"{"message":"Validation Failed","errors":[{"message":"No commits between main and fix"}]}"#, "").text,
            "No commits between main and fix"
        );
        assert!(!said(1, "", "").text.is_empty());
        let own = problem_of("git.example.com", &Answer { ok: false, code: 4, out: String::new(), err: String::new() });
        assert_eq!(own.command.as_deref(), Some("gh auth login --hostname git.example.com"));
    }

    #[test]
    fn accounts_are_read_from_old_and_new_versions() {
        let text = "github.com\n  ✓ Logged in to github.com account mona (keyring)\n  - Active account: false\n\n  ✓ Logged in to github.com account work (keyring)\n  - Active account: true\n\n  X Failed to log in to github.com account gone (default)\n  - Active account: true\n\ngit.example.com\n  ✓ Logged in to git.example.com account other (keyring)\n  - Active account: true\n";
        let found = read_accounts("github.com", text);
        assert_eq!(found, [Account { login: "mona".into(), active: false }, Account { login: "work".into(), active: true }]);
        let old = read_accounts("github.com", "github.com\n  ✓ Logged in to github.com as mona (hosts.yml)\n");
        assert_eq!(old, [Account { login: "mona".into(), active: true }]);
        assert!(read_accounts("github.com", "You are not logged into any GitHub hosts. Run gh auth login to authenticate.").is_empty());
    }

    #[test]
    fn a_pull_request_is_read_with_what_matters_about_it() {
        let ready = read_one(|_| {});
        assert_eq!((ready.status, ready.can_merge_now, ready.methods.as_slice()), ("ready", true, &["squash", "merge"][..]));
        assert!(ready.missing.is_empty() && ready.can_write && ready.is_mine);

        let talked = read_one(|node| {
            node["reviews"] = json!({ "totalCount": 80, "nodes": [
                { "id": "R1", "state": "PENDING", "body": "not sent", "submittedAt": null, "url": "", "author": { "login": "mona" } },
                { "id": "R2", "state": "COMMENTED", "body": "", "submittedAt": "2026-07-01T11:00:00Z", "url": "", "author": { "login": "rev" } },
                { "id": "R3", "state": "CHANGES_REQUESTED", "body": "Please test it", "submittedAt": "2026-07-01T12:00:00Z", "url": "", "author": null },
            ] });
            node["comments"] = json!({ "totalCount": 4, "nodes": [
                { "id": "C1", "body": "spam", "createdAt": "2026-07-01T11:00:00Z", "url": "", "isMinimized": true, "author": { "login": "eve" } },
                { "id": "C3", "body": "Me too", "createdAt": "2026-07-01T11:00:00Z", "url": "", "authorAssociation": "CONTRIBUTOR", "author": { "login": "fan" } },
                { "id": "C4", "body": "Yes", "createdAt": "2026-07-01T11:00:00Z", "url": "", "authorAssociation": "MEMBER", "author": { "login": "rev" } },
                { "id": "C2", "body": "Preview is up", "createdAt": "2026-07-01T11:00:00Z", "url": "", "isMinimized": false, "author": { "__typename": "Bot", "login": "deploy" } },
            ] });
        });
        assert_eq!(
            talked.reviews.iter().map(|r| (r.author.as_str(), r.verdict.as_deref())).collect::<Vec<_>>(),
            [("ghost", Some("changes_requested"))]
        );
        assert_eq!(
            talked.comments.iter().map(|c| (c.id.as_str(), c.bot, c.member)).collect::<Vec<_>>(),
            [("C3", false, false), ("C4", false, true), ("C2", true, false)]
        );
        assert_eq!((talked.status, talked.older_comments), ("changes_requested", 77));

        let merged = read_one(|node| {
            node["state"] = "MERGED".into();
            node["mergedAt"] = "2026-07-02T10:00:00Z".into();
            node["mergedBy"] = json!({ "login": "rev" });
            node["headRepository"] = Value::Null;
            node["mergeStateStatus"] = "UNKNOWN".into();
        });
        assert_eq!(
            (merged.status, merged.ended_by.as_deref(), merged.branch_repo, merged.can_merge_now),
            ("merged", Some("rev"), None, false)
        );
    }

    #[test]
    fn the_rules_that_stand_in_the_way_are_named() {
        let blocked = |change: fn(&mut Value)| {
            read_one(|node| {
                node["mergeStateStatus"] = "BLOCKED".into();
                change(node);
            })
            .needs()
        };
        assert_eq!(
            blocked(|node| {
                node["reviewDecision"] = "REVIEW_REQUIRED".into();
                node["reviews"] = json!({ "nodes": [{ "id": "R", "state": "APPROVED", "body": "", "submittedAt": "2026-07-01T11:00:00Z", "author": { "login": "rev" } }] });
                node["reviewThreads"] = json!({ "nodes": [{ "id": "T", "isResolved": false, "path": "a", "comments": { "nodes": [{ "id": "C", "body": "x", "author": null }] } }] });
                node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] =
                    json!([check_run("test", None), check_run("lint", Some("SUCCESS"))]);
                node["baseRef"] = json!({
                    "refUpdateRule": { "requiredApprovingReviewCount": 1, "requiredStatusCheckContexts": ["test", "lint"] },
                    "rules": { "nodes": [
                        { "parameters": { "requiredApprovingReviewCount": 3, "requiredReviewThreadResolution": true, "allowedMergeMethods": ["SQUASH"] } },
                        { "parameters": { "requiredStatusChecks": [{ "context": "deploy" }] } },
                        { "parameters": null },
                    ] }
                });
            }),
            ["It needs 2 more approvals.", "Checks have to pass: deploy, test.", "1 comment in the code has to be resolved."]
        );
        assert_eq!(blocked(|_| {}), ["A rule of this repository blocks merging. GitHub doesn't say which one."]);
        assert_eq!(
            blocked(|node| node["baseRef"] = json!({ "refUpdateRule": { "requiresSignatures": true } })),
            ["Its commits have to be signed."]
        );
        let behind = read_one(|node| {
            node["mergeStateStatus"] = "BEHIND".into();
            node["isDraft"] = true.into();
        });
        assert_eq!(behind.needs(), ["It's still a draft.", "It has to be updated with main first."]);
        let linear = read_one(|node| node["baseRef"] = json!({ "refUpdateRule": { "requiresLinearHistory": true } }));
        assert_eq!(linear.methods, ["squash"]);
    }

    #[test]
    fn an_approval_that_was_taken_back_does_not_count() {
        let verdict = |id: &str, author: &str, verdict: &str| Comment {
            id: id.into(),
            author: author.into(),
            verdict: Some(verdict.into()),
            ..thread("x", &["x"]).comments.remove(0)
        };
        let pull = PullRequest {
            can_merge_now: false,
            reviews: vec![
                verdict("1", "a", "approved"),
                verdict("2", "b", "approved"),
                verdict("3", "a", "dismissed"),
                verdict("4", "b", "commented"),
            ],
            ..pull()
        };
        let rules = Rules { approvals: 2, ..Default::default() };
        assert_eq!(missing(&pull, &rules, "BLOCKED", Some("REVIEW_REQUIRED"))[0].text, "It needs 1 more approval.");
    }

    #[test]
    fn only_the_newest_run_of_a_check_counts() {
        let run = |id: u64, name: &str, event: &str, conclusion: Option<&str>| {
            let mut run = check_run(name, conclusion);
            run["databaseId"] = id.into();
            run["checkSuite"]["workflowRun"]["event"] = event.into();
            run
        };
        let with = |runs: Value| read_one(|node| node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"]["nodes"] = runs);
        let states = |pull: &PullRequest| pull.checks.iter().map(|c| (c.id.clone(), c.state)).collect::<Vec<_>>();
        let replaced = with(json!([
            run(9, "test", "pull_request", Some("SUCCESS")),
            run(5, "test", "pull_request", Some("CANCELLED")),
            run(3, "test", "pull_request", Some("FAILURE"))
        ]));
        assert_eq!((states(&replaced), replaced.status), (vec![("job:9".into(), CheckState::Passed)], "ready"));
        // The same check for another reason to run is another check.
        let twice = with(json!([run(5, "test", "push", Some("FAILURE")), run(9, "test", "pull_request", Some("SUCCESS"))]));
        assert_eq!((twice.checks.len(), twice.status), (2, "failed"));
        let stopped = with(json!([run(5, "test", "push", Some("CANCELLED"))]));
        assert_eq!((stopped.checks[0].state, stopped.checks[0].can_rerun, stopped.status), (CheckState::Cancelled, true, "ready"));
    }

    #[test]
    fn a_comment_knows_its_lines_and_when_others_could_read_it() {
        let read = |more: Value| {
            let mut thread = json!({ "id": "T", "path": "a", "line": 9, "diffSide": "RIGHT", "comments": { "nodes": [
                { "id": "C", "body": "x", "author": null, "createdAt": "2026-07-01T10:00:00Z", "publishedAt": "2026-07-01T12:00:00Z" },
            ] } });
            thread.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            read_one(|node| node["reviewThreads"] = json!({ "nodes": [thread] })).threads.remove(0)
        };
        let several = read(json!({ "startLine": 7, "startDiffSide": "RIGHT" }));
        assert_eq!((several.from, several.line, several.height()), (Some(7), Some(9), 3));
        assert_eq!(several.comments[0].created_at.to_rfc3339(), "2026-07-01T12:00:00+00:00", "a review can take hours to write");
        for one in [
            json!({ "startLine": null }),
            json!({ "startLine": 9, "startDiffSide": "RIGHT" }),
            json!({ "startLine": 7, "startDiffSide": "LEFT" }),
        ] {
            assert_eq!(read(one).from, None);
        }
    }

    #[test]
    fn only_a_fork_of_someone_who_is_no_member_is_a_strangers() {
        let from = |fork: bool, mine: bool, association: &str| {
            read_one(|node| {
                (node["isCrossRepository"], node["viewerDidAuthor"], node["authorAssociation"]) =
                    (fork.into(), mine.into(), association.into())
            })
            .from_stranger
        };
        assert_eq!(
            [from(true, false, "CONTRIBUTOR"), from(true, false, "MEMBER"), from(true, true, "NONE"), from(false, false, "NONE")],
            [true, false, false, false]
        );
    }

    #[test]
    fn a_very_long_log_is_cut_to_its_end() {
        let log = read_log(&format!("{}last words", "é padding\n".repeat(MAX_LOG / 8)));
        assert!(log.len() < MAX_LOG && log.starts_with("é padding\n") && log.ends_with("\nlast words"));
        assert!(!read_log(&"x".repeat(2 * MAX_LOG)).is_empty());
    }

    #[test]
    fn a_log_is_what_the_program_printed() {
        let raw = "\u{feff}2026-07-01T10:00:00.1234567Z ##[group]Run npm test\r\n2026-07-01T10:00:01.0000000Z \x1b[36;1mnpm test\x1b[0m\r\n2026-07-01T10:00:01.0000000Z ##[endgroup]\r\n2026-07-01T10:00:02.0000000Z   at line 3\n2026-07-01T10:00:03.0000000Z ##[error]Process completed with exit code 1.\n";
        assert_eq!(read_log(raw), "Run npm test\nnpm test\n  at line 3\nError: Process completed with exit code 1.");
    }

    #[test]
    fn a_file_without_lines_says_why() {
        let mut room = 10;
        let file = |body: Value, room: &mut usize| {
            let file = read_file(&body, room);
            (file.status, file.binary, file.truncated, file.patch)
        };
        assert_eq!(
            file(json!({ "filename": "a", "status": "modified", "additions": 1, "deletions": 0, "patch": "@@ -1 +1" }), &mut room),
            ("M".into(), false, false, "@@ -1 +1".into())
        );
        assert_eq!(
            file(json!({ "filename": "b", "status": "added", "additions": 1, "deletions": 0, "patch": "@@ -1 +1" }), &mut room),
            ("A".into(), false, true, "".into())
        );
        assert_eq!(
            file(json!({ "filename": "c.png", "status": "added", "additions": 0, "deletions": 0 }), &mut room),
            ("A".into(), true, false, "".into())
        );
        assert_eq!(
            file(json!({ "filename": "d", "status": "added", "additions": 0, "deletions": 0, "sha": EMPTY_FILE }), &mut room),
            ("A".into(), false, false, "".into())
        );
        assert_eq!(
            file(json!({ "filename": "e", "status": "renamed", "additions": 0, "deletions": 0 }), &mut room),
            ("R".into(), false, false, "".into())
        );
        assert_eq!(
            file(json!({ "filename": "f", "status": "modified", "additions": 9000, "deletions": 0 }), &mut room),
            ("M".into(), false, true, "".into())
        );
    }

    /// Each test has a host of its own: pauses and accounts are remembered per host.
    async fn with(host: &str, fake: &Fake) -> GitHub {
        TEST_GH.scope(fake.gh.clone(), connect(&Store::open_in_memory().unwrap(), host)).await.unwrap()
    }

    #[tokio::test]
    async fn without_gh_the_person_hears_what_to_install() {
        let github = connect(&Store::open_in_memory().unwrap(), "github.com").await.unwrap();
        let problem = github.pull_request(&at("github.com")).await.unwrap_err();
        assert_eq!(problem.kind, ProblemKind::NoTool);
        assert!(problem.text.contains("cli.github.com"), "{problem}");
    }

    #[tokio::test]
    async fn another_site_is_named_and_a_companys_own_github_works_once_signed_in() {
        let (fake, store) = (Fake::new(), Store::open_in_memory().unwrap());
        fake.refuses("accounts", "You are not logged into any accounts on this host");
        let refused = |host: &'static str| TEST_GH.scope(fake.gh.clone(), connect(&store, host));
        let gitlab = refused("gitlab.com").await.err().unwrap();
        assert_eq!((gitlab.kind, gitlab.command), (ProblemKind::OtherHost, None));
        let own = refused("git.acme.example").await.err().unwrap();
        assert_eq!(own.command.as_deref(), Some("gh auth login --hostname git.acme.example"));

        std::fs::remove_file(fake.dir.join("accounts.err")).unwrap();
        fake.signed_in("git.acme.example", &["mona"]);
        fake.answers("PullRequest", &answer(|_| {}));
        let github = with("git.acme.example", &fake).await;
        let pull = TEST_GH.scope(fake.gh.clone(), github.pull_request(&at("git.acme.example"))).await.unwrap();
        assert_eq!(pull.url, "https://git.acme.example/o/r/pull/42");
        // Its servers don't know rules for several branches, and would refuse the whole question.
        assert!(!fake.calls("graphql")[0].contains("allowedMergeMethods"));
    }

    #[tokio::test]
    async fn after_a_rate_limit_github_is_left_alone() {
        let fake = Fake::new();
        let host = "limit.ghe.com";
        fake.refuses("PullRequest", "gh: API rate limit exceeded for user ID 1. (HTTP 403)");
        let reset = Utc::now().timestamp() + 1800;
        fake.answers(
            "rate_limit",
            &json!({ "resources": { "core": { "remaining": 12, "reset": reset + 60 }, "graphql": { "remaining": 0, "reset": reset } } }),
        );
        let github = with(host, &fake).await;
        TEST_GH
            .scope(fake.gh.clone(), async {
                let first = github.pull_request(&at(host)).await.unwrap_err();
                assert_eq!((first.kind, first.retry_at.map(|at| at.timestamp())), (ProblemKind::RateLimited, Some(reset)));
                let second = github.pull_request(&at(host)).await.unwrap_err();
                assert_eq!(second.retry_at.map(|at| at.timestamp()), Some(reset));
            })
            .await;
        assert_eq!(fake.calls("graphql").len(), 1);
    }

    #[tokio::test]
    async fn the_account_that_may_see_a_repository_is_found_and_remembered() {
        let fake = Fake::new();
        let host = "accounts.ghe.com";
        fake.signed_in(host, &["private", "work"]);
        fake.refuses("PullRequest", "gh: Could not resolve to a Repository");
        let nothing = r#"{"data":{"viewer":{"login":"private"},"repository":null},"errors":[{"type":"NOT_FOUND","message":"Could not resolve to a Repository"}]}"#;
        std::fs::write(fake.dir.join("PullRequest.out"), nothing).unwrap();
        fake.answers("PullRequest@token-of-work", &answer(|_| {}));
        fake.answers("repos-o-r@token-of-work", &json!({}));
        let github = with(host, &fake).await;
        TEST_GH
            .scope(fake.gh.clone(), async {
                for _ in 0..2 {
                    assert_eq!(github.pull_request(&at(host)).await.unwrap().number, 42);
                }
            })
            .await;
        assert_eq!(github.store.code_host_account("accounts.ghe.com/o/r").unwrap().as_deref(), Some("work"));
        assert_eq!(fake.calls("graphql").len(), 3, "the second time goes straight to the right account");
        // Everybody on the computer can read the arguments of a program.
        assert!(fake.calls("").iter().all(|call| !call.split('|').nth(1).unwrap().contains("token-of")));
    }

    #[tokio::test]
    async fn something_that_is_not_there_never_changes_the_account() {
        let fake = Fake::new();
        let host = "stays.ghe.com";
        fake.signed_in(host, &["personal", "work"]);
        fake.answers("repos-o-r", &json!({}));
        fake.refuses("Issue", "gh: Could not resolve to an Issue with the number of 42. (HTTP 404)");
        let github = with(host, &fake).await;
        let comment = Action::Comment { body: "Hi".into() };
        let here = PullRequest { url: at(host).url(), ..pull() };
        TEST_GH
            .scope(fake.gh.clone(), async {
                assert_eq!(github.issue(&at(host)).await.unwrap_err().kind, ProblemKind::NotFound);
                assert_eq!(github.log(&at(host), &read_check(&check_run("test", None))).await.unwrap_err().kind, ProblemKind::NotFound);
                // A repository only the other account sees: a question finds that one, a change doesn't.
                std::fs::remove_file(fake.dir.join("repos-o-r.out")).unwrap();
                fake.answers("repos-o-r@token-of-work", &json!({}));
                fake.refuses("AddComment", "gh: Could not resolve to a node (HTTP 404)");
                assert_eq!(github.act(&here, &comment).await.unwrap_err().kind, ProblemKind::NotFound);
            })
            .await;
        assert_eq!(github.store.code_host_account("stays.ghe.com/o/r").unwrap(), None);
        assert_eq!(fake.calls("AddComment").len(), 1);
        assert!(fake.calls("graphql").iter().all(|call| call.starts_with('|')), "nothing was asked as somebody else");
    }

    #[tokio::test]
    async fn more_than_a_page_of_checks_is_read() {
        let fake = Fake::new();
        let page = |names: &[&str], more: bool| json!({ "pageInfo": { "hasNextPage": more, "endCursor": "X" }, "nodes": names.iter().map(|n| check_run(n, Some("SUCCESS"))).collect::<Vec<_>>() });
        fake.answers(
            "PullRequest",
            &answer(|node| node["commits"]["nodes"][0]["commit"]["statusCheckRollup"]["contexts"] = page(&["b"], true)),
        );
        fake.answers("MoreChecks", &json!({ "data": { "repository": { "pullRequest": { "commits": { "nodes": [{ "commit": { "statusCheckRollup": { "contexts": page(&["a"], false) } } }] } } } } }));
        let github = with("github.com", &fake).await;
        let pull = TEST_GH.scope(fake.gh.clone(), github.pull_request(&at("github.com"))).await.unwrap();
        assert_eq!(pull.checks.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["CI / a", "CI / b"]);
    }

    #[tokio::test]
    async fn only_rows_of_the_project_are_listed_and_an_exact_number_comes_first() {
        let fake = Fake::new();
        let row = |number: u64, of: &str, kind: &str| json!({ "__typename": kind, "number": number, "title": "T", "updatedAt": "2026-07-01T10:00:00Z", "repository": { "nameWithOwner": of }, "author": null, "labels": { "nodes": [] }, "comments": { "totalCount": 0 } });
        fake.answers(
            "List",
            &json!({ "data": {
            "repository": { "nameWithOwner": "o/r", "issueOrPullRequest": row(7, "o/r", "Issue") },
            "search": { "nodes": [row(9, "o/r", "PullRequest"), row(3, "secret/other", "Issue"), row(7, "o/r", "Issue"), null] }
        } }),
        );
        let github = with("github.com", &fake).await;
        let rows = TEST_GH.scope(fake.gh.clone(), github.list(&repo("o/r"), Which::All, Narrow::None, "#7")).await.unwrap();
        assert_eq!(rows.iter().map(|r| (r.number, r.issue)).collect::<Vec<_>>(), [(7, true), (9, false)]);
    }

    #[tokio::test]
    async fn a_merge_says_which_commit_was_seen() {
        let fake = Fake::new();
        fake.answers("MergePullRequest", &json!({ "data": { "mergePullRequest": { "clientMutationId": null } } }));
        fake.answers("EnqueuePullRequest", &json!({ "data": { "enqueuePullRequest": { "clientMutationId": null } } }));
        let github = with("github.com", &fake).await;
        let merge = Action::Merge { method: "squash".into(), head: "aaa".into(), when_ready: false };
        let queued = PullRequest { queue: true, ..pull() };
        TEST_GH
            .scope(fake.gh.clone(), async {
                github.act(&pull(), &merge).await.unwrap();
                github.act(&queued, &merge).await.unwrap();
                fake.refuses("MergePullRequest", "gh: Head branch was modified. Review and try the merge again.");
                assert_eq!(github.act(&pull(), &merge).await.unwrap_err().kind, ProblemKind::Moved);
            })
            .await;
        assert!(
            fake.calls("MergePullRequest")[0].contains(r#""expectedHeadOid":"aaa""#)
                && fake.calls("MergePullRequest")[0].contains("SQUASH")
        );
        assert_eq!(fake.calls("EnqueuePullRequest").len(), 1);
    }

    #[test]
    fn a_check_can_be_started_again_only_when_it_is_githubs_own() {
        let own = read_check(&check_run("test", Some("FAILURE")));
        assert_eq!((own.id.as_str(), own.can_rerun, own.state), ("job:5", true, CheckState::Failed));
        let mut foreign = check_run("scan", Some("TIMED_OUT"));
        foreign["detailsUrl"] = "https://scan.example.com/1".into();
        let foreign = read_check(&foreign);
        assert_eq!((foreign.id.as_str(), foreign.can_rerun, foreign.note.as_str()), ("run:5", false, "Took too long"));
        let status = read_check(&json!({ "__typename": "StatusContext", "context": "ci/x", "state": "PENDING", "targetUrl": null }));
        assert_eq!((status.name.as_str(), status.state), ("ci/x", CheckState::Running));
    }

    #[tokio::test]
    async fn agents_cannot_sync_github_mcp_token() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let app = integration_routes().with_state(state);
        let req = Request::builder()
            .method("POST")
            .uri("/api/integrations/github/sync-mcp")
            .header(crate::nb_mcp::ASKER_HEADER, "thr_agent")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn github_device_code_parsing_and_switch_guards() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        assert_eq!(parse_device_code("! First copy your one-time code: A1B2-C3D4\nPress Enter"), Some("A1B2-C3D4".into()));
        assert_eq!(parse_device_code("no code here"), None);

        let (state, ..) = crate::orchestrator::tests::make_test_state();
        let app = integration_routes().with_state(state);

        // Negative test: agents cannot trigger device login or switch accounts.
        let req = Request::builder()
            .method("POST")
            .uri("/api/integrations/github/device-login")
            .header(crate::nb_mcp::ASKER_HEADER, "thr_agent")
            .body(Body::empty())
            .unwrap();
        assert_eq!(app.clone().oneshot(req).await.unwrap().status(), StatusCode::FORBIDDEN);

        // Negative test: flag-like username is refused with 400.
        let bad = Request::builder()
            .method("POST")
            .uri("/api/integrations/github/switch-account")
            .header("content-type", "application/json")
            .body(Body::from(r#"{"login":"--help"}"#))
            .unwrap();
        assert_eq!(app.oneshot(bad).await.unwrap().status(), StatusCode::BAD_REQUEST);
    }
}
