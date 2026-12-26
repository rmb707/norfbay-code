//! What is left of a GitHub Copilot plan, as Copilot's own server reports it for the account in use there.

use crate::cli_process::command_for;
use crate::usage::{PoolQuota, compute_window_pace, format_pacific_reset, pool_from_windows};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Months, Utc};
use nb_core::agents::{AddedAgent, added_agent};
use nb_core::{ProviderDriverKind, ProviderInstanceConfig};
use serde_json::{Value, json};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::Mutex;

const COPILOT: &str = "github-copilot-cli";
/// It asks GitHub each time.
const FRESH: Duration = Duration::from_secs(300);
/// More than any answer to this question has.
const LONGEST: usize = 1 << 20;

/// The plan of the Copilot account in use here. An answer is kept for a while, and so is none.
pub(crate) async fn probe_copilot_limits(providers: &[ProviderInstanceConfig]) -> Option<PoolQuota> {
    static KEPT: Mutex<Option<(AddedAgent, Instant, Option<PoolQuota>)>> = Mutex::const_new(None);
    let provider = providers.iter().find(|p| p.enabled && p.driver == ProviderDriverKind::AcpAgent && p.id == COPILOT)?;
    let mut agent = added_agent(&provider.id).filter(|agent| agent.said.signed_in == Some(true))?;
    // What it said last changes with every turn and has nothing to do with the plan.
    agent.said = Default::default();
    let mut kept = KEPT.lock().await;
    if let Some((asked, at, pool)) = kept.as_ref()
        && *asked == agent
        && at.elapsed() < FRESH
    {
        return pool.clone();
    }
    let answer = tokio::time::timeout(Duration::from_secs(15), ask(&agent)).await.unwrap_or_else(|_| bail!("it took too long"));
    let pool = answer.map(|answer| pool_of(&provider.id, &answer, Utc::now())).unwrap_or_else(|error| {
        tracing::debug!("Copilot did not tell its limits: {error:#}");
        None
    });
    *kept = Some((agent, Instant::now(), pool.clone()));
    pool
}

async fn ask(agent: &AddedAgent) -> Result<Value> {
    let program = agent.find_program()?;
    let owner = agent.clone();
    let envs = tokio::task::spawn_blocking(move || owner.environment()).await??;
    let args = agent.args.iter().map(String::as_str).filter(|arg| !["--acp", "--stdio"].contains(arg));
    let mut cmd = command_for(&program);
    cmd.args(args).args(["--headless", "--stdio", "--no-auto-update"]).envs(envs).current_dir(std::env::temp_dir());
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).kill_on_drop(true);
    let mut server = cmd.spawn()?;
    let mut to = server.stdin.take().context("no way to ask it")?;
    let mut from = BufReader::new(server.stdout.take().context("no way to hear it")?);
    for (id, method) in [(1, "connect"), (2, "account.getQuota")] {
        let question = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": {} }).to_string();
        to.write_all(format!("Content-Length: {}\r\n\r\n{question}", question.len()).as_bytes()).await?;
        let answer = loop {
            let message = read_message(&mut from).await?;
            if message["id"] == id && message["method"].is_null() {
                break message;
            }
        };
        if !answer["error"].is_null() {
            bail!("it refused {method}: {}", answer["error"]["message"]);
        }
        if id == 2 {
            let _ = server.kill().await;
            return Ok(answer["result"].clone());
        }
    }
    unreachable!("the second question returns")
}

/// One message, with its length in front of it as in the Language Server Protocol.
async fn read_message(from: &mut BufReader<impl AsyncRead + Unpin>) -> Result<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).await? == 0 {
            bail!("it ended without an answer");
        }
        let line = line.trim();
        if line.is_empty() && length.is_some() {
            break;
        }
        if let Some((_, count)) = line.split_once(':').filter(|(name, _)| name.eq_ignore_ascii_case("content-length")) {
            length = Some(count.trim().parse::<usize>()?);
        }
    }
    let length = length.filter(|length| *length <= LONGEST).context("its answer is too long")?;
    let mut body = vec![0; length];
    from.read_exact(&mut body).await?;
    Ok(serde_json::from_slice(&body)?)
}

/// Paid plans count what goes to the better models. The free one has none of that and counts all chats together.
fn pool_of(provider_id: &str, answer: &Value, now: DateTime<Utc>) -> Option<PoolQuota> {
    let kinds = &answer["quotaSnapshots"];
    let counts =
        |kind: &&Value| kind["entitlementRequests"].as_f64().is_some_and(|all| all > 0.0) && kind["isUnlimitedEntitlement"] != true;
    let plan = ["premium_interactions", "chat"].iter().map(|name| &kinds[name]).find(counts)?;
    let left = plan["remainingPercentage"].as_f64()?.clamp(0.0, 100.0);
    let resets = ["premium_interactions", "chat", "completions"].iter().find_map(|name| kinds[name]["resetDate"].as_str());
    let resets = resets.and_then(|at| DateTime::parse_from_rfc3339(at).ok()).map(|at| at.with_timezone(&Utc));
    let minutes = resets.and_then(|at| Some((at - at.checked_sub_months(Months::new(1))?).num_minutes())).unwrap_or(43_200);
    let label = if plan["tokenBasedBilling"] == true { "Monthly credits" } else { "Monthly requests" };
    let (utc, pacific) = (resets.map(|at| at.to_rfc3339()), resets.map(format_pacific_reset));
    let window = compute_window_pace(now, "monthly", label, None, 100.0 - left, left, minutes as u64, utc, pacific);
    // Some companies let people go on and pay for it.
    let goes_on = plan["usageAllowedWithExhaustedQuota"] == true || plan["overageAllowedWithExhaustedQuota"] == true;
    let mut pool = pool_from_windows(provider_id.into(), vec![window], None, None, None, left <= 0.0 && !goes_on);
    if goes_on && pool.status == "exhausted" {
        (pool.status, pool.pace_state) = ("low".into(), "low".into());
    }
    Some(pool)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(all: u32, left: f64, more: Value) -> Value {
        let mut kind = json!({ "isUnlimitedEntitlement": false, "entitlementRequests": all, "remainingPercentage": left,
            "overageAllowedWithExhaustedQuota": false, "usageAllowedWithExhaustedQuota": false, "tokenBasedBilling": true });
        kind.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        kind
    }

    #[test]
    fn a_plan_is_what_counts_for_chats() {
        let now = DateTime::parse_from_rfc3339("2026-12-24T21:40:00Z").unwrap().with_timezone(&Utc);
        // What Copilot 1.0.129 answered for a free account.
        let free = json!({ "quotaSnapshots": {
            "chat": kind(200, 99.9, json!({ "resetDate": "2027-01-01T00:00:00.000Z" })),
            "completions": kind(2000, 100.0, json!({})), "premium_interactions": kind(0, 0.0, json!({})) } });
        let pool = pool_of(COPILOT, &free, now).unwrap();
        assert_eq!((pool.left_percent, pool.status.as_str()), (Some(99.9), "healthy"));
        assert_eq!((pool.windows[0].label.as_str(), pool.windows[0].duration_minutes), ("Monthly credits", 31 * 24 * 60));
        assert!(pool.resets_at_utc.unwrap().starts_with("2027-01-01T00:00:00"));

        let paid = |more| json!({ "quotaSnapshots": { "chat": kind(0, 100.0, json!({ "isUnlimitedEntitlement": true })), "premium_interactions": kind(300, 0.0, more) } });
        let requests = pool_of(COPILOT, &paid(json!({ "tokenBasedBilling": false })), now).unwrap();
        assert_eq!((requests.status.as_str(), requests.windows[0].label.as_str()), ("exhausted", "Monthly requests"));
        let goes_on = pool_of(COPILOT, &paid(json!({ "overageAllowedWithExhaustedQuota": true })), now).unwrap();
        assert_ne!(goes_on.pace_state, "exhausted");
        assert_ne!(goes_on.status, "exhausted");
        let unlimited = json!({ "quotaSnapshots": { "chat": kind(0, 100.0, json!({ "isUnlimitedEntitlement": true })) } });
        assert!(pool_of(COPILOT, &unlimited, now).is_none(), "nothing runs out, so there is nothing to show");
        assert!(pool_of(COPILOT, &json!({}), now).is_none());
    }

    #[tokio::test]
    async fn an_answer_is_read_by_its_length() {
        let said = "Content-Length: 7\r\n\r\n{\"a\":1}content-length: 2\r\nX: y\r\n\r\n{}";
        let mut from = BufReader::new(said.as_bytes());
        assert_eq!(read_message(&mut from).await.unwrap(), json!({ "a": 1 }));
        assert_eq!(read_message(&mut from).await.unwrap(), json!({}));
        assert!(read_message(&mut from).await.is_err());
        assert!(read_message(&mut BufReader::new("Content-Length: 99999999\r\n\r\n".as_bytes())).await.is_err());
    }
}
