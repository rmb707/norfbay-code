//! What the tools of an agent in the sandbox show to NB Code. The agent can't read the key of the owner's programs, and
//! must not: with it, it could do what a person does. The ticket is good for calling tools only, and says for whom, so
//! no agent can speak for another one.

use nb_core::access_key;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use subtle::ConstantTimeEq;

/// The variable it is in.
pub const VARIABLE: &str = "NB_CODE_TOOLS_TICKET";
/// What it says about the sandbox its agent was started in.
pub const SANDBOX: &str = "NB_CODE_SANDBOX";

/// Another one with each start of NB Code, which starts all agents anew.
fn secret() -> &'static str {
    static SECRET: OnceLock<String> = OnceLock::new();
    SECRET.get_or_init(|| access_key::random().expect("random numbers"))
}

/// `caller` is what `cli_bridges::caller` says about the agent. In the same order each time: an agent that waits for a build
/// it left running is only used again if it would be started with the same ticket.
pub fn write(caller: &[(&str, String)]) -> String {
    let about = hex::encode(serde_json::to_vec(&caller.iter().cloned().collect::<BTreeMap<_, _>>()).unwrap_or_default());
    let tag = access_key::derived(secret(), &about);
    format!("{about}.{tag}")
}

/// Who shows it, unless NB Code didn't write it.
pub fn read(ticket: &str) -> Option<HashMap<String, String>> {
    let (about, tag) = ticket.split_once('.')?;
    if !bool::from(access_key::derived(secret(), about).as_bytes().ct_eq(tag.as_bytes())) {
        return None;
    }
    serde_json::from_slice(&hex::decode(about).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ticket_can_not_be_made_up() {
        let ticket = write(&[("NB_CODE_THREAD_ID", "thr_1".into())]);
        assert_eq!(read(&ticket).unwrap()["NB_CODE_THREAD_ID"], "thr_1");
        let (_, tag) = ticket.split_once('.').unwrap();
        let other = hex::encode(r#"{"NB_CODE_THREAD_ID":"thr_2"}"#);
        let about = ["a", "b", "c", "d", "e", "f"].map(|name| (name, String::new()));
        assert_eq!(write(&about), write(&about), "the same agent has the same ticket");
        assert!([format!("{other}.{tag}"), format!("{other}."), other, String::new()].iter().all(|made_up| read(made_up).is_none()));
    }
}
