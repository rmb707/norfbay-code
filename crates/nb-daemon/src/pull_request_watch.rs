//! "Keep an eye on it": while it's on, a failed check, a new comment or a conflict wakes the agent of the thread.
//! It never merges by itself unless a person ordered exactly that, for the commit they had seen.

use crate::code_host::{Action, CheckState, Comment, Problem, PullRequest, QUOTED_NOTE, Stage};
use crate::orchestrator::AppState;
use crate::pull_requests::{
    ForAgent, HOW_TO_ANSWER, checks_text, comments_text, edit, folder_of, how_to_push, how_to_solve_conflicts, read, thread_and_project,
    what_it_is,
};
use chrono::{DateTime, Utc};
use nb_core::{PullRequestLink, PullRequestWatch};
use serde_json::json;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::oneshot;

/// How often the host is asked, all from the one pause between two rounds, which the checks make shorter.
#[derive(Clone, Copy)]
pub struct Pace(pub Duration);

impl Pace {
    /// While checks run, something is about to happen: every 30 seconds.
    fn busy(self) -> Duration {
        self.0 * 3
    }

    /// Otherwise only people change it: every 2 minutes.
    fn quiet(self) -> Duration {
        self.0 * 12
    }
}

/// When each watched pull request is looked at again, by thread and address.
type Due = HashMap<(String, String), Instant>;

/// Two agents that answer each other must not go on all night.
pub const MAX_WAKES: u32 = 10;
/// The host said no this often in a row. The sign-in ended, or the repository is gone.
const MAX_REFUSALS: u32 = 8;
const MERGED: &str = "it was merged.";
const CLOSED: &str = "it was closed.";
/// A failure is reported when all checks are done, so that one turn can fix several. A slow check doesn't hold it up longer.
const WAIT_FOR_OTHERS: chrono::Duration = chrono::Duration::minutes(5);

/// A watch that starts now: what is there already is known to the person who turned it on. Failed checks are not,
/// they are why people turn it on.
pub fn from_now(pull: &PullRequest) -> PullRequestWatch {
    let latest = everything_said(pull).map(|c| c.created_at).max().unwrap_or(pull.created_at);
    PullRequestWatch {
        since: Utc::now(),
        head: pull.head.clone(),
        told_checks: Vec::new(),
        told_conflict: false,
        comments_until: latest,
        comments_at_until: everything_said(pull).filter(|c| c.created_at == latest).map(|c| c.id.clone()).collect(),
        wakes: 0,
        refusals: 0,
        problem: None,
        merge: None,
    }
}

fn everything_said(pull: &PullRequest) -> impl Iterator<Item = &Comment> {
    pull.reviews.iter().chain(&pull.comments).chain(pull.threads.iter().flat_map(|thread| &thread.comments))
}

#[derive(Debug, Default, PartialEq)]
struct News {
    checks: bool,
    conflict: bool,
    /// Ids of the comments nobody told the agent about.
    comments: Vec<String>,
}

impl News {
    fn any(&self) -> bool {
        self.checks || self.conflict || !self.comments.is_empty()
    }
}

/// What the agent doesn't know yet, and the watch once it does.
fn news(watch: &PullRequestWatch, pull: &PullRequest, now: DateTime<Utc>) -> (News, PullRequestWatch) {
    let mut next = PullRequestWatch { refusals: 0, problem: None, ..watch.clone() };
    let mut news = News::default();
    if watch.head != pull.head {
        next.head = pull.head.clone();
        next.told_checks.clear();
        next.told_conflict = false;
    }
    // A check that passes again can fail again.
    next.told_checks.retain(|name| pull.checks.iter().any(|c| c.name == *name && c.state != CheckState::Passed));
    // What a stranger pushes breaks checks and brings conflicts as they like, with a log they wrote.
    let untold: Vec<_> = pull.failed_checks().filter(|check| !pull.from_stranger && !next.told_checks.contains(&check.name)).collect();
    let waited = untold.iter().any(|check| check.finished_at.is_none_or(|at| now - at > WAIT_FOR_OTHERS));
    if !untold.is_empty() && (waited || !pull.checks_run()) {
        news.checks = true;
        next.told_checks.extend(untold.iter().map(|check| check.name.clone()));
    }
    match pull.conflicts {
        Some(true) if !pull.from_stranger && !next.told_conflict => {
            news.conflict = true;
            next.told_conflict = true;
        }
        Some(false) => next.told_conflict = false,
        _ => {}
    }
    let new = |c: &&Comment| {
        c.created_at > watch.comments_until || (c.created_at == watch.comments_until && !watch.comments_at_until.contains(&c.id))
    };
    let fresh: Vec<&Comment> = everything_said(pull).filter(new).collect();
    if let Some(latest) = fresh.iter().map(|c| c.created_at).max() {
        if latest > watch.comments_until {
            next.comments_at_until.clear();
        }
        next.comments_until = latest;
        next.comments_at_until.extend(fresh.iter().filter(|c| c.created_at == latest).map(|c| c.id.clone()));
    }
    // The agent writes with the person's own account, so its own answers are not news. Neither is what a stranger
    // writes on a public repository: otherwise anybody could put it to work. Bots are there because a member let them in.
    // An approval without words leaves nothing to do.
    let says_something = |c: &Comment| !c.body.trim().is_empty() || !matches!(c.verdict.as_deref(), Some("approved" | "dismissed"));
    news.comments =
        fresh.iter().filter(|c| c.author != pull.viewer && (c.member || c.bot) && says_something(c)).map(|c| c.id.clone()).collect();
    if news.any() {
        next.wakes += 1;
    }
    (news, next)
}

async fn message(state: &AppState, folder: &Path, pull: &PullRequest, news: &News) -> ForAgent {
    let (mut shown, mut parts) = (Vec::new(), Vec::new());
    if news.checks {
        let names: Vec<&str> = pull.failed_checks().map(|check| check.name.as_str()).collect();
        shown.push(if names.len() == 1 {
            format!("the check “{}” failed", names[0])
        } else {
            format!("{} checks failed", names.len())
        });
        parts.push(format!("Checks failed. Find the cause and fix it.\n\n{}", checks_text(state, pull).await));
    }
    if news.conflict {
        shown.push(format!("it has conflicts with {}", pull.base));
        parts.push(format!("It has conflicts. {}", how_to_solve_conflicts(pull)));
    }
    if !news.comments.is_empty() {
        let authors: Vec<&str> = everything_said(pull).filter(|c| news.comments.contains(&c.id)).map(|c| c.author.as_str()).collect();
        let mut names = authors.clone();
        names.sort_unstable();
        names.dedup();
        shown.push(format!(
            "{} from {}",
            if authors.len() == 1 { "a new comment".into() } else { format!("{} new comments", authors.len()) },
            names.join(" and ")
        ));
        let text = comments_text(pull, |c| news.comments.contains(&c.id));
        // A review without words, and a comment on something resolved since, leave nothing to quote.
        let text = if text.is_empty() { "They have no text of their own. Look at the pull request to see them.".into() } else { text };
        parts.push(format!("There are new comments. {HOW_TO_ANSWER}\n\n{text}"));
    }
    ForAgent {
        shown: format!("#{}: {}", pull.number, shown.join(", and ")),
        full: format!(
            "NB Code keeps an eye on a pull request for this thread. This is news since you last worked on it.\n\n{}\n\n{}\n\n{QUOTED_NOTE}\n\n\
             If nothing needs to change, say so in a sentence. {} Don't merge the pull request.",
            what_it_is(pull),
            parts.join("\n\n"),
            how_to_push(folder, pull).await
        ),
    }
}

/// Says how it went on in the conversation, and to the person wherever they are, because no agent answers this.
fn tell(state: &AppState, link: &PullRequestLink, line: &str, what: &str, about: &str) {
    state.say(&link.thread_id, line, json!({}));
    if let Ok((_, project)) = thread_and_project(state, &link.thread_id) {
        state.emit_ws_event(
            &link.thread_id,
            &project.id,
            json!({ "type": "watched", "title": format!("#{} {what}", link.number), "text": about }),
        );
    }
}

/// Ends a watch and says why.
fn stop(state: &AppState, link: &PullRequestLink, why: &str) {
    if edit(state, &link.thread_id, &link.url, |link| link.watch = None).is_none() {
        return;
    }
    let (what, about) = match why {
        MERGED => ("was merged", link.title.as_str()),
        CLOSED => ("was closed", link.title.as_str()),
        _ => ("is no longer watched", why),
    };
    tell(state, link, &format!("NB Code no longer keeps an eye on #{}: {why}", link.number), what, about);
}

/// Looks at one watched pull request. Returns how long it can be left alone.
async fn look(state: &Arc<AppState>, link: &PullRequestLink, pace: Pace) -> Duration {
    // Nothing is told to an agent at work, so the host isn't asked for it every time.
    let working = state.is_busy(&link.thread_id);
    let max_age = if working { pace.quiet() } else { pace.busy() / 2 };
    let pull = match read(state, &link.url, max_age).await {
        Ok(pull) => pull,
        Err(problem) => return refused(state, link, &problem, pace),
    };
    let Ok((thread, project)) = thread_and_project(state, &link.thread_id) else { return pace.quiet() };
    let folder = folder_of(&project, &thread);
    let since = link.watch.as_ref().map(|watch| watch.since);
    match pull.stage {
        Stage::Merged => stop(state, link, MERGED),
        Stage::Closed => stop(state, link, CLOSED),
        Stage::Open => {
            let waits_for_approval =
                state.live_threads.read().expect("live_threads lock").get(&link.thread_id).is_some_and(|(status, _)| status == "approval");
            // News waits while the agent works. It's read again then, so nothing is told that was just fixed.
            if working || state.is_busy(&link.thread_id) || waits_for_approval {
                return pace.0;
            }
            let mut found = News::default();
            let mut before = None;
            // Written down before the agent starts, so that a crash can't wake it twice for the same thing.
            let saved = edit(state, &link.thread_id, &link.url, |link| {
                if let Some(watch) = link.watch.as_mut().filter(|watch| Some(watch.since) == since) {
                    let (news, next) = news(watch, &pull, Utc::now());
                    found = news;
                    before = Some(std::mem::replace(watch, next));
                }
            });
            let watch = saved.and_then(|link| link.watch).filter(|_| before.is_some());
            let Some(watch) = watch else { return pace.quiet() };
            if found.any() {
                let message = message(state, &folder, &pull, &found).await;
                let details = json!({ "kind": "pull_request", "url": pull.url, "sent": message.full, "watch": true });
                if let Err(error) = crate::api::start_shown(state, &link.thread_id, message.shown, details, message.full).await {
                    let busy = state.is_busy(&link.thread_id);
                    edit(state, &link.thread_id, &link.url, |link| {
                        if let Some(watch) = link.watch.as_mut().filter(|watch| Some(watch.since) == since) {
                            let merge = watch.merge.take();
                            *watch = PullRequestWatch { merge, problem: (!busy).then_some(error), ..before.expect("it was just read") };
                        }
                    });
                } else if watch.wakes >= MAX_WAKES {
                    stop(state, link, &format!("it woke the agent {MAX_WAKES} times. Turn it on again if it should go on."));
                }
            } else if let Some(order) = &watch.merge {
                merge(state, link, &pull, order).await;
            }
        }
    }
    if pull.checks_run() || pull.conflicts.is_none() { pace.busy() } else { pace.quiet() }
}

/// Carries out the order to merge, once nothing is missing.
async fn merge(state: &AppState, link: &PullRequestLink, pull: &PullRequest, order: &nb_core::MergeOrder) {
    let cancel = |why: &str| {
        edit(state, &link.thread_id, &link.url, |link| {
            if let Some(watch) = &mut link.watch {
                watch.merge = None;
            }
        });
        tell(state, link, &format!("#{} won't be merged by itself anymore: {why}", link.number), "won't be merged by itself", why);
    };
    if order.head != pull.head {
        cancel("it has new commits. Look at them and turn it on again.");
    } else if pull.can_merge_now && !pull.checks_run() && pull.failed_checks().next().is_none() && pull.asks_for_changes().is_empty() {
        let action = Action::Merge { method: order.method.clone(), head: order.head.clone(), when_ready: false };
        match crate::pull_requests::act(state, &link.url, &action).await {
            Ok(_) => {
                // Nothing more happens to it.
                edit(state, &link.thread_id, &link.url, |link| link.watch = None);
                tell(state, link, &format!("#{} was merged, as you asked.", link.number), "was merged", &link.title);
            }
            Err(problem) if problem.passes() => {}
            Err(problem) => cancel(&problem.text),
        }
    }
}

fn refused(state: &AppState, link: &PullRequestLink, problem: &Problem, pace: Pace) -> Duration {
    let passes = problem.passes();
    let saved = edit(state, &link.thread_id, &link.url, |link| {
        if let Some(watch) = &mut link.watch {
            watch.problem = Some(problem.text.clone());
            watch.refusals += u32::from(!passes);
        }
    });
    if saved.and_then(|link| link.watch).is_some_and(|watch| watch.refusals >= MAX_REFUSALS) {
        stop(state, link, &problem.text);
    }
    let pause = problem.retry_at.and_then(|at| (at - Utc::now()).to_std().ok()).unwrap_or_default();
    pause.max(pace.quiet())
}

/// One round: looks at each watched pull request whose time has come.
pub async fn tick(state: &Arc<AppState>, due: &mut Due, pace: Pace) -> anyhow::Result<()> {
    let watched: Vec<PullRequestLink> = state.store.list_pull_requests(None)?.into_iter().filter(|link| link.watch.is_some()).collect();
    due.retain(|(thread, url), _| watched.iter().any(|link| link.thread_id == *thread && link.url == *url));
    for link in watched {
        let key = (link.thread_id.clone(), link.url.clone());
        if due.get(&key).is_some_and(|at| *at > Instant::now()) {
            continue;
        }
        if state.store.get_thread(&link.thread_id)?.is_none_or(|thread| thread.status == "archived") {
            edit(state, &link.thread_id, &link.url, |link| link.watch = None);
            continue;
        }
        let pause = look(state, &link, pace).await;
        due.insert(key, Instant::now() + pause);
    }
    Ok(())
}

/// Waits for `resumed` first, like automations: until then a thread that is about to go on looks idle.
pub fn spawn(state: Arc<AppState>, resumed: oneshot::Receiver<()>) {
    crate::code_host::slack_bridge::spawn(state.clone());
    let every = std::env::var("NB_PULL_REQUEST_TICK_MS").ok().and_then(|ms| ms.parse().ok()).unwrap_or(10_000);
    let pace = Pace(Duration::from_millis(every));
    tokio::spawn(async move {
        let _ = resumed.await;
        let mut due = Due::new();
        loop {
            tokio::time::sleep(pace.0).await;
            if let Err(e) = tick(&state, &mut due, pace).await {
                tracing::warn!("pull requests could not be checked: {e:#}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::code_host::tests::{check, pull, thread};
    use nb_core::MergeOrder;

    fn failed(name: &str) -> crate::code_host::Check {
        crate::code_host::Check { finished_at: Some(Utc::now()), ..check(name, CheckState::Failed) }
    }

    fn with_checks(checks: Vec<crate::code_host::Check>) -> PullRequest {
        PullRequest { checks, ..pull() }
    }

    #[test]
    fn a_failure_is_told_once_until_it_passed_or_new_commits_came() {
        let now = Utc::now();
        let broken = with_checks(vec![failed("test")]);
        let (first, watch) = news(&from_now(&broken), &broken, now);
        assert!(first.checks && watch.wakes == 1, "one that failed before is why the watch was turned on");
        let (again, watch) = news(&watch, &broken, now);
        assert!(!again.any() && watch.wakes == 1);

        let (_, watch) = news(&watch, &with_checks(vec![check("test", CheckState::Passed)]), now);
        assert!(news(&watch, &broken, now).0.checks, "it passed and failed again");

        let pushed = PullRequest { head: "bbb".into(), ..broken.clone() };
        assert!(news(&news(&watch, &broken, now).1, &pushed, now).0.checks);
    }

    #[test]
    fn a_failure_waits_a_while_for_the_other_checks() {
        let now = Utc::now();
        let half = with_checks(vec![failed("lint"), check("test", CheckState::Running)]);
        let (early, watch) = news(&from_now(&half), &half, now);
        assert!(!early.any() && watch.told_checks.is_empty());
        assert!(news(&watch, &half, now + WAIT_FOR_OTHERS + chrono::Duration::seconds(5)).0.checks);
        let done = with_checks(vec![failed("lint"), failed("test")]);
        assert_eq!(news(&watch, &done, now).1.told_checks, ["lint", "test"]);
    }

    #[test]
    fn a_stranger_can_not_wake_the_agent() {
        let watch = from_now(&pull());
        let said = |member: bool, bot: bool| {
            let mut asked = thread("T1", &["eve"]);
            asked.comments[0] = Comment { member, bot, created_at: Utc::now() + chrono::Duration::minutes(1), ..asked.comments[0].clone() };
            news(&watch, &PullRequest { threads: vec![asked], ..pull() }, Utc::now()).0.any()
        };
        assert_eq!([said(true, false), said(false, true), said(false, false)], [true, true, false]);

        // Nor with a commit that breaks a check or doesn't fit anymore, and a log they wrote.
        let pushed =
            |from_stranger| PullRequest { from_stranger, conflicts: Some(true), head: "bbb".into(), ..with_checks(vec![failed("test")]) };
        assert!(news(&watch, &pushed(false), Utc::now()).0.any());
        assert!(!news(&watch, &pushed(true), Utc::now()).0.any());
    }

    #[tokio::test]
    async fn a_stranger_who_deletes_the_fork_can_not_wake_the_agent_either() {
        use crate::code_host::gitlab::tests::{pull_with, without_its_fork};
        let own = pull_with(|mr| mr["has_conflicts"] = true.into()).await;
        let theirs = pull_with(|mr| {
            mr["has_conflicts"] = true.into();
            without_its_fork(mr);
        })
        .await;
        for (pull, wakes) in [(own, true), (theirs, false)] {
            let watch = PullRequestWatch { head: "older".into(), ..from_now(&pull) };
            assert_eq!(news(&watch, &pull, Utc::now()).0.any(), wakes);
        }
    }

    #[test]
    fn an_approval_without_words_is_no_news() {
        let watch = from_now(&pull());
        let review = |verdict: &str, body: &str| {
            let said = Comment {
                body: body.into(),
                verdict: Some(verdict.into()),
                created_at: Utc::now() + chrono::Duration::minutes(1),
                ..thread("T1", &["rev"]).comments.remove(0)
            };
            news(&watch, &PullRequest { reviews: vec![said], ..pull() }, Utc::now()).0.any()
        };
        assert_eq!(
            [review("approved", " "), review("dismissed", ""), review("approved", "But rename it"), review("changes_requested", "")],
            [false, false, true, true]
        );
    }

    #[test]
    fn only_new_comments_of_others_are_news() {
        let now = Utc::now();
        let before = PullRequest { threads: vec![thread("T1", &["rev"])], ..pull() };
        let watch = from_now(&before);
        assert!(!news(&watch, &before, now).0.any());

        // Two that came in the same second as the last known one, one of them by the person themselves.
        let mut later = before.clone();
        let mut more = thread("T2", &["rev", "mona"]);
        for comment in &mut more.comments {
            comment.created_at = watch.comments_until;
        }
        later.threads.push(more);
        let (new, watch) = news(&watch, &later, now);
        assert_eq!(new.comments, ["T2-0"]);
        assert!(!news(&watch, &later, now).0.any());
    }

    #[test]
    fn conflicts_are_told_once_per_time_they_appear() {
        let now = Utc::now();
        let with = |conflicts| PullRequest { conflicts, ..pull() };
        let (first, watch) = news(&from_now(&with(Some(false))), &with(Some(true)), now);
        assert!(first.conflict);
        let (still, watch) = news(&watch, &with(None), now);
        assert!(!still.any() && !news(&watch, &with(Some(true)), now).0.any(), "working it out again isn't news");
        let (_, watch) = news(&watch, &with(Some(false)), now);
        assert!(news(&watch, &with(Some(true)), now).0.conflict);
    }

    #[test]
    fn an_order_to_merge_and_the_count_survive_news() {
        let order = MergeOrder { method: "squash".into(), head: "aaa".into() };
        let watch = PullRequestWatch { merge: Some(order.clone()), wakes: 3, refusals: 2, problem: Some("x".into()), ..from_now(&pull()) };
        let (_, next) = news(&watch, &with_checks(vec![failed("test")]), Utc::now());
        assert_eq!((next.merge, next.wakes, next.refusals, next.problem), (Some(order), 4, 0, None));
    }

    #[tokio::test]
    async fn the_agent_hears_what_happened_and_that_merging_is_not_its_job() {
        let (state, _, _) = crate::orchestrator::tests::make_test_state();
        let both = PullRequest { checks: vec![failed("test")], threads: vec![thread("T1", &["rev"])], ..pull() };
        let found = News { checks: true, conflict: false, comments: vec!["T1-0".into()] };
        let message = message(&state, &std::env::temp_dir(), &both, &found).await;
        assert_eq!(message.shown, "#42: the check “test” failed, and a new comment from rev");
        assert!(message.full.contains("Don't merge the pull request.") && message.full.contains(QUOTED_NOTE), "{}", message.full);
        assert_eq!(message.full.matches("<quoted-material").count(), 2);
    }
}
