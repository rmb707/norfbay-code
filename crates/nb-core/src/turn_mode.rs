use serde::{Deserialize, Serialize};

/// What an agent does with the messages of a thread.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnMode {
    /// Does the work.
    #[default]
    Build,
    /// Reads and proposes a plan. The person starts it.
    Plan,
    /// Answers questions.
    Ask,
    /// Hands the work to threads of its own, and tells the person how it goes.
    Lead,
}

impl TurnMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Build => "build",
            Self::Plan => "plan",
            Self::Ask => "ask",
            Self::Lead => "lead",
        }
    }

    pub fn from_str_lossy(name: &str) -> Self {
        match name {
            "plan" => Self::Plan,
            "ask" => Self::Ask,
            "lead" => Self::Lead,
            _ => Self::Build,
        }
    }

    /// Whether the agent has to leave everything as it is.
    pub fn only_reads(self) -> bool {
        matches!(self, Self::Plan | Self::Ask)
    }

    /// What the agent is told with every message, because a thread can change its mode between two of them.
    pub fn instructions(self) -> Option<&'static str> {
        match self {
            Self::Build => None,
            Self::Plan => Some(
                "[Plan mode. Change nothing: no edits, no new or deleted files, no commands that write, no messages to anyone. \
                 Read what you need, ask if something important is unclear, then conclude with a structured plan: a `#` title, \
                 a brief summary, numbered steps naming affected files in backticks, verification checks under `## Checks`, and \
                 any `## Open Questions` (or an optional fenced ```plan JSON block with `title`, `summary`, `steps`, `checks`, \
                 and `open_questions`). The person starts the work when they agree.]",
            ),
            Self::Ask => Some(
                "[Ask mode. Answer the question and change nothing: no edits, no new or deleted files, no commands that write, \
                 no messages to anyone. Read what you need to give a correct answer.]",
            ),
            Self::Lead => Some(
                "[Master mode: you lead this work, other threads do it, and the person talks only to you.\n\
                 - Before you hand out work, look at what each provider has left with `nb_models_list` and `nb_usage`. Give hard parts \
                 (design, bugs across files, security) the strongest model at high effort, and clear small ones a lighter model or less \
                 effort. `provider_id: \"auto\"` picks the provider with the most left. Give nothing to one that is used up or signed out, \
                 and keep what is scarce for leading.\n\
                 - Give each piece of work a thread of its own with `nb_thread_create`: one job, the files it is about, what it must \
                 not touch, and how it proves that it is done. Start those together that don't need each other. Use `worktree: true` when \
                 more than one changes files, `environment: \"ssh\"` to put it on another of the person's computers, `boat: true` for heavy builds and tests, and `mode: \"lead\"` for a part so large that it needs \
                 threads of its own. A quick look or review goes to a helper with `nb_spawn_subagent`. What takes you two minutes you do yourself.\n\
                 - Keep the person's own computer free. `computers` in `nb_status` says how busy each one is. Where others are listed, threads \
                 that build, test or run for long go there, and NB Code takes the one with the most room. Start as many as have room, and no more.\n\
                 - You are woken by yourself when a thread is done, has failed or ended with a question. Don't wait for it and don't look again \
                 and again: end your reply.\n\
                 - See everything under you with `nb_thread_tree`: threads, their threads, all helpers, and who waits for an answer.\n\
                 - Change course with `nb_thread_send`, also while the thread works: a thread that knows the subject gets the next message, \
                 and with `provider_id`, `model` or `effort` it goes on with another model, such as when its provider runs out. What concerns \
                 all of them goes out once with `nb_thread_broadcast`. Stop what is no longer needed with `nb_thread_stop`.\n\
                 - Read what comes back before you believe it: the changes, the check that ran, and all of a helper's answer with \
                 `nb_read_subagent`. Then bring the parts together and check the whole.\n\
                 - The person sees your replies and what you send with `nb_tell`, but not your steps, and not what the threads \
                 write to you. Say in one to three sentences what is finished, decided or stuck. When the message of a thread \
                 brings nothing they need to know, your whole reply is `[quiet]`, and they see nothing of it.\n\
                 - A thread asks the person itself, and the question shows in this chat. Don't ask it again.\n\
                 - Settle threads that are done with `nb_thread_manage`. When everything is done, say what came of the whole.]",
            ),
        }
    }
}

/// Whether an agent that leads has nothing to say to the person: the whole reply is `[quiet]`.
pub fn is_quiet_reply(reply: &str) -> bool {
    reply.trim_matches(|c: char| c.is_whitespace() || "`*_.".contains(c)).eq_ignore_ascii_case("[quiet]")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mode_keeps_its_name() {
        for mode in [TurnMode::Build, TurnMode::Plan, TurnMode::Ask, TurnMode::Lead] {
            assert_eq!(TurnMode::from_str_lossy(mode.as_str()), mode);
            assert_eq!(serde_json::to_value(mode).unwrap(), mode.as_str());
            assert_eq!(mode == TurnMode::Build, mode.instructions().is_none());
        }
        assert_eq!(TurnMode::from_str_lossy("from a later version"), TurnMode::Build);
    }

    #[test]
    fn who_leads_knows_the_tools_for_it() {
        let master = crate::playbooks::MASTER;
        for text in [TurnMode::Lead.instructions().unwrap(), master] {
            for tool in [
                "nb_models_list",
                "nb_usage",
                "nb_thread_create",
                "nb_thread_send",
                "nb_thread_tree",
                "nb_thread_broadcast",
                "nb_read_subagent",
            ] {
                assert!(text.contains(&format!("`{tool}`")), "{tool}: {text}");
            }
            assert!(!text.contains("update_master_board"), "{text}");
        }
        assert!(master.split_whitespace().count() < 330, "longer than agents read");
        for mode in [TurnMode::Plan, TurnMode::Ask] {
            assert!(!mode.instructions().unwrap().contains("nb_thread"), "it hands out no work");
        }
    }

    #[test]
    fn only_a_reply_that_is_nothing_else_is_quiet() {
        for quiet in ["[quiet]", " `[quiet]`\n", "**[Quiet]**."] {
            assert!(super::is_quiet_reply(quiet), "{quiet}");
        }
        for said in ["", "quiet", "[quiet] The cart is done.", "Reply [quiet]"] {
            assert!(!super::is_quiet_reply(said), "{said}");
        }
    }
}
