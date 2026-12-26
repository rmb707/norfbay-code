//! What went wrong on a page, for whoever can fix it: errors with the project's own lines, and failed requests.

use crate::browser::{BrowserController, BrowserNetworkEntry, CdpClient};
use crate::browser_source::Sources;
use anyhow::Result;
use std::path::Path;

/// More than these are most likely the same mistake again.
const MOST: usize = 8;

impl BrowserController {
    /// Only what happened since the page opened, the newest last. Doesn't wait for what an agent does there.
    pub async fn problems(&self, session_id: &str, project: Option<&Path>) -> Result<Vec<String>> {
        let page = self.desk(session_id)?.page.borrow().clone();
        let (mut errors, mut failed) = page.cdp.mistakes().await;
        for all in [&mut errors, &mut failed] {
            all.drain(..all.len().saturating_sub(MOST));
        }

        let cdp = CdpClient::open(&page.cdp.place).await?;
        let mut sources = Sources::new(&cdp, project);
        let mut problems = Vec::new();
        for (error, times) in errors {
            problems.push(format!("{}{}", sources.explain(&error).await, again(times)));
        }
        problems.extend(failed.into_iter().map(|(request, times)| format!("{request}{}", again(times))));
        Ok(problems)
    }
}

impl CdpClient {
    /// The errors and the failed requests of the page that is open now, each once with how often it came.
    pub(crate) async fn mistakes(&self) -> (Vec<(String, usize)>, Vec<(String, usize)>) {
        let (console, requests) = self.since_it_opened().await;
        let errors = console.into_iter().filter(|entry| entry.level == "error").map(|entry| entry.text);
        (once(errors), once(requests.iter().filter_map(failed_request)))
    }
}

fn failed_request(entry: &BrowserNetworkEntry) -> Option<String> {
    let answer = match (entry.status, &entry.error) {
        (Some(status), _) if status >= 400 => status.to_string(),
        // The page or the person gave up on it, which is no mistake.
        (_, Some(error)) if !entry.ok && !error.contains("ERR_ABORTED") => error.clone(),
        _ => return None,
    };
    Some(format!("{} {} failed: {answer}", entry.method, entry.url))
}

/// Each text once, with how often it came.
fn once(texts: impl Iterator<Item = String>) -> Vec<(String, usize)> {
    let mut all: Vec<(String, usize)> = Vec::new();
    for text in texts {
        match all.iter_mut().find(|(known, _)| *known == text) {
            Some((_, times)) => *times += 1,
            None => all.push((text, 1)),
        }
    }
    all
}

fn again(times: usize) -> String {
    if times > 1 { format!("\n({times} times)") } else { String::new() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_same_error_is_told_once() {
        assert_eq!(once(["a", "b", "a"].map(String::from).into_iter()), [("a".to_string(), 2), ("b".to_string(), 1)]);
        assert_eq!(again(3), "\n(3 times)");
    }

    #[test]
    fn a_request_that_was_given_up_is_no_mistake() {
        let entry = |status, error: Option<&str>| BrowserNetworkEntry {
            url: "http://localhost:3000/api/plan".into(),
            method: "POST".into(),
            status,
            resource_type: "Fetch".into(),
            ok: error.is_none(),
            error: error.map(String::from),
            set_cookie: false,
            timestamp: String::new(),
        };
        assert_eq!(failed_request(&entry(Some(500), None)).unwrap(), "POST http://localhost:3000/api/plan failed: 500");
        assert!(failed_request(&entry(None, Some("net::ERR_CONNECTION_REFUSED"))).unwrap().ends_with("ERR_CONNECTION_REFUSED"));
        assert!(failed_request(&entry(None, Some("net::ERR_ABORTED"))).is_none());
        assert!(failed_request(&entry(Some(200), None)).is_none());
    }
}
