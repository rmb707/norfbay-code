//! Tells a check-in from a reply that needs the person. An agent that ends its reply while its own work goes on, or that
//! says that nothing is needed, only reports: its thread shows that quietly and calls nobody.

use crate::orchestrator::AppState;
use nb_core::Thread;
use regex::Regex;
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The live status of a thread whose last reply was a check-in.
pub const UPDATE: &str = "update";

/// When its work is over, the agent goes on or its leader hears of it within seconds. After this nothing more will come.
const STILL: Duration = Duration::from_secs(15);

const NOTHING_NEEDED: &str = "Nothing needed from you";

/// Words with which a reply asks something of the person.
static ASKS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x) \b(?: your\ (?:call|decisions?|yes|ok|okay|go-ahead|approval|answer|review|part|input)
        | needs?\ (?:you|your)\b | say\ the\ word | only\ you\ can | wait(?:s|ing)?\ (?:for|on)\ you(?:r)?\b
        | up\ to\ you | for\ you\ to | open\ for\ you | blocked\ on\ you | you\ decide | tell\ me
        | your\ (?:own|final|explicit)\ (?:yes|ok|okay|go-ahead|approval|decision|answer)
        # An agent that writes for another one calls the person by their name.
        | (?:needs?|wait(?:s|ing)?|awaiting|blocked)\ (?:(?:for|on)\ )?(?:the\ )?\w+'s\ (?:(?:own|final|explicit)\ )?
          (?:yes|ok|okay|go-ahead|approval|decision|answer|call) ) \b",
    )
    .expect("a valid pattern")
});

/// "Nothing needs your decision" asks for nothing, "nothing needs you except the Windows test" does.
static DENIES: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:no|not|nothing|nobody|never|without|none|\w+n't)\b").expect("a valid pattern"));
static EXCEPTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:except|unless|until|but|only|apart from)\b").expect("a valid pattern"));

/// "It needs a build, then your yes": something else comes first.
static NOT_YET: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:then|later|after that|tomorrow)\b").expect("a valid pattern"));

static NEEDS_NOTHING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x) \b(?: nothing\ (?:else\ )?(?:is\ )?(?:needed|required|needs\ you|for\ you\ to|you\ need|from\ you)
        | nothing\ (?:is\ )?(?:waiting|open)\ (?:for|on)\ you
        | (?:don't|do\ not)\ (?:need|have)\ (?:to\ do\ )?anything
        | need\ nothing | no\ (?:action|decision|input)\ (?:is\ )?(?:needed|required) ) \b",
    )
    .expect("a valid pattern")
});

/// The sentences of a reply in lower case, without its code and its Markdown.
fn sentences(reply: &str) -> Vec<String> {
    let mut is_code = false;
    let mut found = Vec::new();
    for line in reply.lines() {
        if line.trim_start().starts_with("```") {
            is_code = !is_code;
            continue;
        }
        if is_code {
            continue;
        }
        let line = line.replace(['*', '_', '`'], "").replace('’', "'").to_lowercase();
        let mut from = 0;
        for (at, end) in line.match_indices(['.', '!', '?']) {
            if line[at + end.len()..].starts_with(char::is_whitespace) {
                found.push(line[from..at + end.len()].trim().to_string());
                from = at + end.len();
            }
        }
        found.push(line[from..].trim().to_string());
    }
    found.retain(|sentence| !sentence.is_empty());
    found
}

/// Whether a reply asks something of the person, wherever in it that stands. When in doubt it does: a thread that calls
/// once too often is better than a decision nobody sees. Only what comes later doesn't count in a reply that ends by saying
/// that nothing is needed.
fn asks_for_something(reply: &str) -> bool {
    let said = sentences(reply);
    let ends_with_nothing =
        said.last().is_some_and(|last| NEEDS_NOTHING.is_match(last) && !EXCEPTS.is_match(last) && !last.contains("nothing else"));
    said.iter().any(|said| {
        let Some(asks) = ASKS.find(said) else { return said.ends_with('?') };
        let is_later = NOT_YET.find(said).is_some_and(|later| later.start() < asks.start());
        said.ends_with('?') || ((!DENIES.is_match(said) || EXCEPTS.is_match(said)) && !(ends_with_nothing && is_later))
    })
}

fn needs_nothing(reply: &str) -> bool {
    sentences(reply).iter().any(|said| NEEDS_NOTHING.is_match(said))
}

/// The threads with work under way: a reply, something an agent left running, a helper, or a thread they lead that has.
pub fn at_work(state: &AppState) -> HashSet<String> {
    let mut found: HashSet<String> = state.active_run_thread_ids().into_iter().collect();
    found.extend(nb_providers::threads_with_background_work().into_iter().filter(|id| !nb_providers::left_running(id).is_empty()));
    found.extend(state.store.threads_with_live_lanes().unwrap_or_default());
    let live = state.live_threads.read().expect("live_threads lock").clone();
    found.extend(live.into_iter().filter(|(_, (status, _))| status == "working").map(|(id, _)| id));
    let leaders: HashMap<String, String> = state
        .store
        .threads_with_a_leader()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|thread| Some((thread.id, thread.led_by?)))
        .collect();
    let mut left: Vec<String> = found.iter().cloned().collect();
    while let Some(id) = left.pop() {
        if let Some(leader) = leaders.get(&id)
            && found.insert(leader.clone())
        {
            left.push(leader.clone());
        }
    }
    found
}

/// What goes on for a thread besides its own reply, in words.
pub fn waits_for(state: &AppState, thread: &Thread, at_work: &HashSet<String>) -> Option<String> {
    let running = nb_providers::left_running(&thread.id);
    if let Some(first) = running.first() {
        let more = if running.len() > 1 { format!(" + {} more", running.len() - 1) } else { String::new() };
        return Some(format!("Waiting for {}{more}", first.what));
    }
    let lanes = state.store.list_lanes_by_parent_thread(&thread.project_id, &thread.id).unwrap_or_default();
    if lanes.iter().any(crate::api::is_live) {
        return Some("Waiting for its agents".into());
    }
    let led = state.store.led_threads(&thread.id).unwrap_or_default();
    led.iter().any(|led| at_work.contains(&led.id)).then(|| "Waiting for its threads".into())
}

/// Whether the person has to give this thread a key, or to sign in to a page its agent has open.
pub async fn has_open_request(state: &AppState, thread_id: &str) -> bool {
    state.keychain_hub.list_pending().into_iter().any(|prompt| prompt.thread_id.as_deref() == Some(thread_id))
        || state.browser.waits_in_chat(thread_id).await
}

/// What a reply that only reports shows in the list, or `None` when it is for the person. An answer to their own message is,
/// also while something goes on: a server that an agent left running never ends. Only one that says itself that nothing is
/// needed, in the middle of the work, isn't.
pub fn update(state: &AppState, thread: &Thread, reply: &str, asked_by_person: bool) -> Option<String> {
    if asks_for_something(reply) {
        return None;
    }
    let says_so = needs_nothing(reply);
    if asked_by_person && !says_so {
        return None;
    }
    let waits = waits_for(state, thread, &at_work(state));
    waits.or_else(|| (!asked_by_person && says_so).then(|| NOTHING_NEEDED.into()))
}

/// Since when nothing goes on any more in the threads that waited.
pub type Still = HashMap<String, Instant>;

/// Work can end without another word, for example when its process is gone. The last reply is then all there is to read.
pub fn look_again(state: &AppState, still: &mut Still, after: Duration) {
    let updates: Vec<String> = {
        let live = state.live_threads.read().expect("live_threads lock");
        live.iter().filter(|(_, (status, detail))| status == UPDATE && detail != NOTHING_NEEDED).map(|(id, _)| id.clone()).collect()
    };
    if updates.is_empty() {
        return still.clear();
    }
    let at_work = at_work(state);
    still.retain(|id, _| updates.contains(id) && !at_work.contains(id));
    for id in updates.into_iter().filter(|id| !at_work.contains(id)) {
        if still.entry(id.clone()).or_insert_with(Instant::now).elapsed() < after {
            continue;
        }
        still.remove(&id);
        let Ok(Some(thread)) = state.store.get_thread(&id) else { continue };
        let said = state.store.list_thread_timeline(&id, 20).unwrap_or_default();
        let reply = said.iter().rev().find(|item| item.role == "assistant").map_or("", |item| &item.content);
        if needs_nothing(reply) {
            state.set_thread_activity(&id, UPDATE, NOTHING_NEEDED);
        } else {
            state.set_thread_activity(&id, "done", "Reply ready");
        }
        state.emit_ws_event(&id, &thread.project_id, json!({ "type": "thread_updated" }));
    }
}

/// Part of the ticker that also brings snoozed threads back.
pub fn tick(state: &AppState, still: &mut Still) {
    look_again(state, still, STILL);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestrator::tests::make_test_state;

    #[test]
    fn a_reply_that_wants_something_of_the_person_is_told_from_a_report() {
        for asks in [
            "Both sites are built.\n\n**Your call:** the live relay.\n\nThe tests go on.",
            "#27 passes, and it still needs your yes. The other checks are running.",
            "Should I replace the key? Until then the build goes on.",
            "Nothing needs you except the Windows test.",
            "Die Tests laufen. Soll ich danach veröffentlichen? Ich melde mich.",
            "I'm waiting for your approval.",
            "- #46: waiting for the Apple build.\n- #63: waiting for Rob's yes.\n\nThe tests go on.",
            "The release still needs the owner’s own approval.",
            "#46 needs your own yes before it can merge.",
            "| #46 | Open: needs an Apple build, then your yes |\n\nThe hunt goes on.",
            "#46 needs your yes, then it goes in. Nothing needed from you.",
            "| #46 | needs a build, then your yes |\n\nWhich one first? Nothing needed from you.",
            "#46 needs a build, then your yes. Nothing else needed from you.",
        ] {
            assert!(asks_for_something(asks), "{asks}");
        }
        for reports in [
            "The build runs. I'll tell you when it is done.",
            "Nothing needs your decision yet.",
            "You don’t need to do anything.",
            "| #46 | Open: needs an Apple build, then your yes |\n\nThe next look is at 10 PM. Nothing needed from you.",
            "- For you later: two switches that only you can turn on.\n\nYou don't need to do anything right now.",
            "The build waits for the Mac's turn, and the page needs the server's list.",
            "I added the missing check:\n```ts\nconst ok = a ? b : c; // your call?\n```\nThe tests are running.",
            "See https://example.com/watch?v=1 while the upload goes on.",
        ] {
            assert!(!asks_for_something(reports), "{reports}");
        }
    }

    #[test]
    fn a_reply_says_that_nothing_is_needed_in_many_ways() {
        for said in [
            "All fine. Nothing needed from you.",
            "**You don’t need to do anything.** The next look is at 6 PM.",
            "Nothing else needs you right now.",
            "I need nothing from you.",
            "No action is needed.",
        ] {
            assert!(needs_nothing(said), "{said}");
        }
        for said in ["The page is built.", "Nothing changed on the page.", "I need the key."] {
            assert!(!needs_nothing(said), "{said}");
        }
    }

    #[test]
    fn work_that_ends_without_a_word_leaves_a_reply_to_read() {
        let (state, project, _) = make_test_state();
        let open = || state.store.create_thread(&project.id, nb_core::ThreadKind::Task, "T".into(), None, None, None, None).unwrap().id;
        let (leader, led) = (open(), open());
        state.store.set_leader(&led, Some(&leader)).unwrap();
        let shows = |id: &str| state.live_threads.read().unwrap().get(id).map(|(status, _)| status.clone());
        state.set_thread_activity(&led, "working", "Thinking…");
        state.set_thread_activity(&leader, UPDATE, "Waiting for its threads");
        let mut still = Still::new();
        look_again(&state, &mut still, Duration::ZERO);
        assert_eq!(shows(&leader).as_deref(), Some(UPDATE), "its thread still works");

        state.clear_thread_activity(&led);
        look_again(&state, &mut still, Duration::from_secs(60));
        assert_eq!(shows(&leader).as_deref(), Some(UPDATE), "it may be about to go on");
        look_again(&state, &mut still, Duration::ZERO);
        assert_eq!(shows(&leader).as_deref(), Some("done"));

        state.set_thread_activity(&leader, UPDATE, NOTHING_NEEDED);
        look_again(&state, &mut still, Duration::ZERO);
        assert_eq!(shows(&leader).as_deref(), Some(UPDATE), "it said itself that there is nothing to do");
    }
}
