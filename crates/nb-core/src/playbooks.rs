//! How each job is done well. One page each and always told in full: agents don't open what they may leave closed, and
//! more than a page helps less (see docs/agents.md).

use crate::crew::Hands;
use serde::{Deserialize, Serialize};

/// What shows that a job was done, besides the checks every change gets. NB Code looks for itself each time, and takes no
/// agent's word for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Proof {
    /// Nothing more.
    #[default]
    Checks,
    /// A command that passes with the change and not without it.
    Works,
    /// The same, and without the change it fails for the reason the work is about.
    FailedFirst,
    /// A measurement, taken in turns with the change and without it.
    Faster,
    /// A picture made during the task.
    Picture,
    /// Links to pages that were opened.
    Sources,
    /// Findings that someone else tried to disprove.
    Disproved,
}

impl Proof {
    /// Whether an agent that may do this can show it: without a change nothing can be compared with before.
    pub fn fits(self, hands: Hands) -> bool {
        match self {
            Self::Checks => true,
            Self::Works | Self::FailedFirst | Self::Faster => hands == Hands::Change,
            Self::Picture => hands != Hands::Look,
            Self::Sources | Self::Disproved => hands != Hands::Change,
        }
    }
}

#[derive(Debug)]
pub struct Playbook {
    /// What an agent with this job is called, until the person calls it something else.
    pub name: &'static str,
    pub does: &'static str,
    pub text: &'static str,
    pub hands: Hands,
    pub proof: Proof,
}

macro_rules! job {
    ($name:literal, $hands:ident, $proof:ident, $does:literal) => {
        Playbook {
            name: $name,
            does: $does,
            text: include_str!(concat!("playbooks/", $name, ".md")),
            hands: Hands::$hands,
            proof: Proof::$proof,
        }
    };
}

/// The agents that are there from the start, in the order they are offered. Each has something that shows whether its job
/// was done. A job without that is part of another one.
pub static JOBS: [Playbook; 8] = [
    job!("bugs", Change, FailedFirst, "Finds out why it breaks, and fixes the cause"),
    job!("build", Change, Works, "Builds what you ask for, from end to end"),
    job!("review", Look, Disproved, "Finds what will go wrong, before it lands"),
    job!("director", Look, Disproved, "Guards your vision, design direction and craft before work lands"),
    job!("speed", Change, Faster, "Makes it faster, and proves it with numbers"),
    job!("design", Change, Picture, "Makes it look and feel right"),
    job!("tester", Screens, Picture, "Uses it like a person, and says what happened"),
    job!("scout", Look, Sources, "Finds things out, with sources"),
];

/// The agent of a chat, which the person talks to.
pub const THREAD: &str = include_str!("playbooks/thread.md");
pub(crate) const MASTER: &str = include_str!("playbooks/master.md");
pub(crate) const VERIFY: &str = include_str!("playbooks/verify.md");

pub fn find(name: &str) -> Option<&'static Playbook> {
    JOBS.iter().find(|job| job.name.eq_ignore_ascii_case(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_job_fits_an_agent_and_stays_on_a_page() {
        for job in &JOBS {
            let member: crate::CrewMember =
                serde_json::from_value(serde_json::json!({ "name": job.name, "does": job.does, "job": job.text })).unwrap();
            assert_eq!(member.tidy().unwrap().name, job.name);
            assert!(job.text.split_whitespace().count() < 260, "{} is longer than people and agents read", job.name);
        }
    }
}
