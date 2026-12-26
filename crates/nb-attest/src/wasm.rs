//! What the website calls. It makes a new instance for each check, so nothing has to be freed here.

use crate::{Question, Refusal, Verdict, check};
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "lowercase")]
enum Answer {
    Verdict(Verdict),
    Refusal(Refusal),
}

/// Room for the caller to write `length` bytes to.
#[unsafe(no_mangle)]
pub extern "C" fn room(length: usize) -> *mut u8 {
    Box::leak(vec![0; length].into_boxed_slice()).as_mut_ptr()
}

/// Checks the evidence for a question, both JSON. The answer is JSON too, after its length as four bytes.
///
/// # Safety
/// Both must be room from [`room`] with these lengths.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn run(evidence: *const u8, evidence_length: usize, question: *const u8, question_length: usize) -> *const u8 {
    // SAFETY: the caller got both from `room`, and nothing else uses them.
    let (evidence, question) =
        unsafe { (std::slice::from_raw_parts(evidence, evidence_length), std::slice::from_raw_parts(question, question_length)) };
    let answer = serde_json::from_slice::<Question>(question).expect("the website asks a real question");
    let answer = serde_json::to_vec(&match check(evidence, &answer) {
        Ok(verdict) => Answer::Verdict(verdict),
        Err(refusal) => Answer::Refusal(refusal),
    });
    let answer = answer.expect("an answer can always be written");
    Box::leak([&(answer.len() as u32).to_le_bytes()[..], &answer].concat().into_boxed_slice()).as_ptr()
}
