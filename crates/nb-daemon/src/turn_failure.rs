//! Why a turn failed, in words for the person and as a cause the page can offer a next step for.
use chrono::{DateTime, Local};
use nb_providers::{PoolQuota, QuotaWindowSummary};
use serde::Serialize;

/// Percent of a plan. With less, requests of several chats at once are already refused.
const NEARLY_EMPTY: f64 = 10.0;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TurnFailure {
    /// `overloaded`, `rate_limit`, `usage_limit`, `spending_limit`, `sign_in`, `model_unavailable`, `context_full`,
    /// `network`, `cut_off`, `no_machine`, `project_settings`, `app_closed`, `connection_lost`, `place` or `unknown`.
    pub cause: &'static str,
    pub reason: String,
    /// What the provider answered, word for word.
    pub detail: String,
}

/// The user's own limit, as `metering` words it.
const OWN_LIMIT: &str = "our spending limit of $";

/// What `nb_providers::makers` says of a limit at one of the makers it knows, with its name and when it is back.
const USED_UP: &str = " stopped here: ";

impl TurnFailure {
    /// `code` is the provider's own error code when it sent one, `error` the text it failed with.
    pub fn from_error(provider: &str, code: Option<&str>, error: &str) -> Self {
        let cause = cause_of(code.unwrap_or_default(), error);
        // Command-line agents print what they like, and this is saved with the conversation.
        let error = nb_core::redact_text(error);
        let error = error.as_str();
        // These already say what is wrong and what to do about it.
        let explained = [
            " is signed out.",
            " before you use it here",
            "Nothing answers at ",
            "broke before the reply",
            " stopped answering.",
            " could not be reached: ",
            " doesn't answer: ",
            "models can't be reached",
            OWN_LIMIT,
            USED_UP,
            nb_providers::CUT_OFF,
        ]
        .iter()
        .any(|said| error.contains(said))
            || (cause == "unknown" && error.starts_with(provider));
        let wait = error.find("Try again in about ").map_or("Wait a moment, then try again.", |at| first_sentence(&error[at..]));
        let reason = match cause {
            // It names files and says what to do with them, so nothing of it may be cut.
            "project_settings" => error.to_string(),
            _ if explained => first_line(error),
            "overloaded" => format!("{provider} is overloaded right now. Try again in a moment."),
            "rate_limit" => format!("{provider} is getting too many requests. {wait}"),
            "usage_limit" if says_credit(error) => {
                format!(
                    "Your {provider} account has no quota or credit left. Switch to another model, add credit, or wait until it resets."
                )
            }
            "usage_limit" => format!("Your {provider} usage limit is reached. Switch to another model, or wait until it resets."),
            "sign_in" => format!("{provider} did not accept your sign-in. Sign in again or check its key in Settings, then retry."),
            "model_unavailable" => format!("{provider} does not offer this model. Pick another model and try again."),
            "context_full" => {
                "This conversation is too long for the model. Compact it or pick a model with a larger context window.".into()
            }
            "no_machine" => "No machine is free for this right now. Try again in a while.".into(),
            "network" => format!("NB Code could not reach {provider}. Check your connection, then try again."),
            _ => format!("{provider} stopped with an error: {}", first_line(error)),
        };
        Self { cause, reason, detail: error.to_string() }
    }

    /// Whether trying again after a while makes sense without knowing more. Of a used-up plan that is so, of credit it
    /// isn't. A maker whose limit has a name here can mean a month or nothing but a payment: `retries::opens` asks when.
    pub fn passes(&self) -> bool {
        match self.cause {
            "overloaded" | "rate_limit" | "network" | "cut_off" | "no_machine" => true,
            "usage_limit" => !says_credit(&self.detail) && !self.detail.contains(USED_UP),
            _ => false,
        }
    }

    /// The reason without the advice that follows it.
    pub fn what_happened(&self) -> &str {
        self.reason.split_inclusive(". ").next().unwrap_or_default().trim_end()
    }

    /// "Too many requests" is also what a nearly empty plan answers. Waiting a moment doesn't help then, so this says
    /// what is left and when there is more.
    pub fn with_limits(mut self, provider: &str, pool: Option<&PoolQuota>) -> Self {
        if self.cause != "rate_limit" {
            return self;
        }
        let Some(pool) = pool else { return self };
        let accounts: Vec<&[QuotaWindowSummary]> = match pool.subscriptions.as_slice() {
            [] => vec![&pool.windows],
            several => several.iter().filter(|one| one.on).map(|one| one.windows.as_slice()).collect(),
        };
        // What each account has left, and when it has more: once all its nearly empty windows are back. A limit of a
        // single model says nothing about the others, and neither does one that came back since it was read.
        let resets_at = |w: &QuotaWindowSummary| DateTime::parse_from_rfc3339(w.resets_at_utc.as_deref()?).ok();
        let now = Local::now();
        let account = |windows: &&[QuotaWindowSummary]| {
            let known = || windows.iter().filter(|w| w.model.is_none() && resets_at(w).is_none_or(|at| at > now));
            let left = known().map(|w| w.left_percent).min_by(f64::total_cmp)?;
            let more: Option<Vec<_>> = known().filter(|w| w.left_percent <= NEARLY_EMPTY).map(resets_at).collect();
            Some((left, more.and_then(|all| all.into_iter().max())))
        };
        let tightest: Option<Vec<_>> = accounts.iter().map(account).collect();
        let Some(tightest) = tightest.filter(|all| !all.is_empty()) else { return self };
        let most = tightest.iter().map(|(left, _)| *left).fold(0.0, f64::max);
        if most > NEARLY_EMPTY {
            return self;
        }
        let left = if most < 1.0 { "nothing left".to_string() } else { format!("only {most:.0}% left") };
        let whose = if tightest.len() > 1 { format!(" across its {} accounts", tightest.len()) } else { String::new() };
        let resets = tightest.iter().filter_map(|(_, more)| *more).min();
        let more = resets.map_or(String::new(), |at| format!(" More comes {}.", at.with_timezone(&Local).format("%b %-d at %-I:%M %p")));
        self.cause = "usage_limit";
        self.reason = format!("{provider} has {left}{whose}.{more} Switch to another model to go on now.");
        self
    }

    /// To the computer the agent works on.
    pub fn connection_lost(error: &str) -> Self {
        Self { cause: "connection_lost", reason: error.into(), detail: String::new() }
    }

    /// Where the agent works, which isn't this computer. The error says what to do about it.
    pub fn in_its_place(error: &str) -> Self {
        match cause_of("", error) {
            "no_machine" => Self::from_error("Boat", None, error),
            // It can be there again by itself.
            cause @ "network" => Self { cause, reason: nb_core::redact_text(error), detail: String::new() },
            _ => Self { cause: "place", reason: nb_core::redact_text(error), detail: String::new() },
        }
    }

    /// For a conversation that is too long, when NB Code sums it up and goes on.
    pub fn makes_room(error: &str) -> Self {
        Self { cause: "makes_room", reason: "The conversation got too long for the model.".into(), detail: error.into() }
    }

    pub fn app_closed() -> Self {
        Self { cause: "app_closed", reason: "NB Code closed before this reply was finished.".into(), detail: String::new() }
    }
}

fn first_sentence(text: &str) -> &str {
    text.split_inclusive('.').next().unwrap_or(text)
}

/// Whether an account pays for what it uses, so that waiting alone may not help.
pub fn says_credit(error: &str) -> bool {
    let text = error.to_lowercase();
    ["credit", "billing", "insufficient", "http 402", "spend limit", "extra usage", "plan has expired"]
        .iter()
        .any(|word| text.contains(word))
}

fn first_line(error: &str) -> String {
    let line = error.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no details were given");
    let mut short: String = line.chars().take(200).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

fn cause_of(code: &str, error: &str) -> &'static str {
    let text = error.to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|n| text.contains(n));
    let status = code.strip_prefix("anthropic_http_").and_then(|s| s.parse().ok()).or_else(|| http_status(&text));

    if code == "project_settings" {
        return "project_settings";
    }
    // Behind it stands what the program printed, which can be anything.
    if error.contains(nb_providers::CUT_OFF) {
        return "cut_off";
    }
    if error.contains(OWN_LIMIT) {
        return "spending_limit";
    }
    if error.contains(USED_UP) {
        return "usage_limit";
    }
    if has(&["active vms already"]) {
        return "no_machine";
    }
    if text.contains("not your usage limit") {
        return "rate_limit";
    }
    // The words say more than the status: a used-up plan and a busy server are both sent as 429.
    if has(&[
        "usage limit",
        "quota",
        "credit balance",
        "insufficient credit",
        "insufficient_quota",
        "insufficient balance",
        "billing",
        "limit reached",
        "out of usage credits",
        "out of extra usage",
    ]) || hit_a_limit(&text)
        || status == Some(402)
    {
        return "usage_limit";
    }
    if has(&["overloaded", "at capacity", "server is busy"]) || status == Some(529) {
        return "overloaded";
    }
    // "Too many tokens" is also what a server says that got too many within a minute.
    let is_too_fast = status == Some(429) || code == "rate_limited";
    if code == "context_exceeded" || (!is_too_fast && nb_providers::says_too_long(&text)) {
        return "context_full";
    }
    if code == "auth_failed"
        || status == Some(401)
        || has(&[
            "not logged in",
            "please log in",
            "please run /login",
            "unauthorized",
            "authentication",
            "invalid api key",
            "api key not valid",
            "incorrect api key",
            "invalid x-api-key",
            "no api key",
            "sign in",
            "login required",
        ])
    {
        return "sign_in";
    }
    if code == "rate_limited" || status == Some(429) || has(&["rate limit", "rate_limit", "too many requests"]) {
        return "rate_limit";
    }
    if has(&[
        "model not found",
        "model_not_found",
        "unknown model",
        "no such model",
        "does not exist or you do not have access",
        "invalid model",
        "not a valid model",
        "model not exist",
    ]) || (status == Some(404) && text.contains("model"))
    {
        return "model_unavailable";
    }
    if code == "endpoint_unreachable"
        || has(&[
            "nothing answers at",
            "broke before the reply",
            "stopped answering",
            // Of the computer the agent works on.
            "could not be reached: ",
            " doesn't answer: ",
            "models can't be reached",
            "network error",
            "failed posting to",
            "connection refused",
            "connection reset",
            "connection error",
            "connection was closed",
            "econnreset",
            "socket hang up",
            "fetch failed",
            // With a colon it is a certificate that is refused, which stays so.
            "unable to connect to api (",
            "unable to connect to api.",
            "dns error",
            "error sending request",
            "error decoding response body",
            "timed out",
            "stream ended",
        ])
    {
        return "network";
    }
    if code == "upstream_unavailable" || matches!(status, Some(500..=599)) {
        return "overloaded";
    }
    "unknown"
}

/// "You've hit your session limit", as a plan says it. One for fast answers alone stops nothing.
fn hit_a_limit(text: &str) -> bool {
    ["hit your ", "reached your "].iter().any(|said| {
        text.split(said).skip(1).any(|rest| {
            let words = rest.split(['.', '·', '\n']).next().unwrap_or_default();
            words.split_whitespace().take(5).any(|word| word == "limit") && !words.starts_with("fast ")
        })
    })
}

/// The status in "Name HTTP 503: …", "API Error: 503 …" or "Request rejected (429)".
fn http_status(text: &str) -> Option<u16> {
    ["http ", "api error: ", "request rejected ("]
        .iter()
        .find_map(|before| text.split(before).skip(1).find_map(|rest| rest.get(..3)?.parse().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_errors_become_causes() {
        for (code, error, cause) in [
            ("upstream_unavailable", "Router HTTP 503: overloaded", "overloaded"),
            ("anthropic_http_529", "Anthropic API HTTP 529 <unknown status code>: {\"type\":\"overloaded_error\"}", "overloaded"),
            ("upstream_unavailable", "Router HTTP 500: oops", "overloaded"),
            ("rate_limited", "Router HTTP 429: slow down", "rate_limit"),
            ("anthropic_http_429", "Too many tokens in this minute", "rate_limit"),
            ("rate_limited", "OpenAI HTTP 429: You exceeded your current quota", "usage_limit"),
            ("claude_cli_failed", "Claude usage limit reached. Your limit will reset at 3pm", "usage_limit"),
            ("auth_failed", "Router HTTP 401: no", "sign_in"),
            ("claude_cli_failed", "Invalid API key · Please run /login", "sign_in"),
            ("anthropic_http_401", "Anthropic API HTTP 401 Unauthorized: bad key", "sign_in"),
            ("http_error", "Router HTTP 404: model `x` was not found", "model_unavailable"),
            ("context_exceeded", "Router HTTP 400: maximum context length is 8192", "context_full"),
            ("endpoint_unreachable", "Router: network error calling http://x: refused", "network"),
            ("", "failed posting to https://api.anthropic.com/v1/messages", "network"),
            ("", "Boat could not create: {\"error\": \"24 active VMs already (cap 20)\"}", "no_machine"),
            ("", "Boat could not create: {\"error\": \"no such size\"}", "unknown"),
            ("cursor_cli_failed", "exit status 3", "unknown"),
            ("acp_error", "Grok exited before it answered.", "unknown"),
            ("acp_error", "Grok was cut off, because its program ended. The last thing it printed: 401 unauthorized", "cut_off"),
        ] {
            assert_eq!(cause_of(code, error), cause, "{error}");
        }
    }

    #[test]
    fn a_place_that_can_come_back_by_itself_is_waited_for() {
        for (error, cause) in [
            ("dev could not be reached: ssh: connect to host dev port 22: Operation timed out", "network"),
            ("Boat could not create: {\"error\": \"24 active VMs already (cap 20)\"}", "no_machine"),
            ("Docker is not installed. Install Docker Desktop, OrbStack or Docker Engine, then try again.", "place"),
            (".devcontainer/devcontainer.json needs your approval before its container can start.", "place"),
        ] {
            let failure = TurnFailure::in_its_place(error);
            assert_eq!((failure.cause, failure.passes()), (cause, cause != "place"), "{error}");
        }
    }

    #[test]
    fn a_limit_that_is_named_stays_named() {
        for (error, passes) in [
            ("Mistral stopped here: the workspace spending limit of 50 EUR is used up and resets Jan 1 at 1:00 AM.", false),
            ("GLM stopped here: the weekly or monthly limit is used up.", false),
            ("Mistral stopped here: a limit of your account is used up.", false),
            ("Kimi stopped here: the credit on your account is used up.", false),
            ("GLM stopped here: your plan has expired.", false),
        ] {
            let failure = TurnFailure::from_error("Mine", None, error);
            assert_eq!((failure.cause, failure.reason.as_str(), failure.passes()), ("usage_limit", error, passes));
        }
    }

    /// Claude Code words its refusals itself. On another computer than this one they are all there is to go by.
    #[test]
    fn what_claude_code_says_is_understood() {
        for (error, cause, passes) in [
            ("You've hit your limit · resets 5pm (UTC)", "usage_limit", true),
            ("You've hit your session limit · resets 3:30pm (UTC)", "usage_limit", true),
            ("You've hit your weekly limit · resets Dec 26, 4am (UTC)", "usage_limit", true),
            ("You've reached your Opus limit for this week.", "usage_limit", true),
            ("You've hit your monthly spend limit.", "usage_limit", false),
            ("You're out of usage credits. Switch models to continue.", "usage_limit", false),
            ("API Error: Request rejected (429)", "rate_limit", true),
            ("API Error: Server is temporarily limiting requests (not your usage limit) · Rate limited", "rate_limit", true),
            ("API Error: Repeated 529 Overloaded errors", "overloaded", true),
            ("API Error: 500 Internal server error", "overloaded", true),
            ("API Error: Connection error.", "network", true),
            ("API Error: Unable to connect to API (ECONNRESET)", "network", true),
            ("Unable to connect to API. Check your internet connection", "network", true),
            ("nb-page could not be reached: Connection to nb-page closed by remote host.", "network", true),
            ("The models can't be reached from nb-page", "network", true),
            ("Unable to connect to API: SSL certificate has been revoked", "unknown", false),
            ("Unable to connect to API: sign in to network or proxy.", "sign_in", false),
            ("API Error: 400 duplicate tool_use ID in conversation history.", "unknown", false),
            ("API Error: 401 Invalid bearer token", "sign_in", false),
            ("Prompt is too long", "context_full", false),
        ] {
            let failure = TurnFailure::from_error("Claude Code", Some("claude_cli_failed"), error);
            assert_eq!((failure.cause, failure.passes()), (cause, passes), "{error}");
        }
    }

    #[test]
    fn an_error_that_says_what_to_do_is_shown_as_it_is() {
        for (code, error, cause) in [
            ("auth_failed", "Codex is signed out. Press Test in Settings, Providers to sign in again.", "sign_in"),
            ("", "Nothing answers at http://127.0.0.1:9. Check that Ollama is running.", "network"),
            ("", "Your spending limit of $5 for today is reached. Raise it in Settings → Usage, or go on tomorrow.", "spending_limit"),
            (
                "",
                "This thread reached your spending limit of $0.50. Raise it in Settings → Usage, or start a new thread.",
                "spending_limit",
            ),
        ] {
            let failure = TurnFailure::from_error("Codex", Some(code), error);
            assert_eq!((failure.cause, failure.reason.as_str()), (cause, error));
        }
    }

    #[test]
    fn settings_to_allow_first_are_named_in_full() {
        let files = [
            ".claude/settings.json",
            ".cursor/hooks.json",
            "opencode.json",
            ".opencode/plugin",
            ".factory/quota/mcp.json",
            ".github/hooks",
        ]
        .join(", ");
        let error = format!(
            "Tool may follow this project's own settings in {files}, which can start programs. Look at them, then allow them under Changes."
        );
        let failure = TurnFailure::from_error("Tool", Some("project_settings"), &error);
        assert_eq!((failure.cause, failure.reason), ("project_settings", error));
        let error = "Codex 0.135.0 is older than 0.150. Update it in Settings before you use it here: it would start the programs this project names in .codex/config.toml.";
        assert_eq!(TurnFailure::from_error("OpenAI Codex", Some("codex_cli_failed"), error).reason, error);
    }

    #[test]
    fn an_unknown_error_is_quoted_short_and_kept_whole() {
        let error = format!("\n  boom {}\nstack", "x".repeat(400));
        let failure = TurnFailure::from_error("Cursor", None, &error);
        assert!(failure.reason.starts_with("Cursor stopped with an error: boom x"));
        assert!(failure.reason.chars().count() < 240 && failure.reason.ends_with('…'));
        assert_eq!(failure.detail, error);
    }

    /// The wording is what `nb-providers` really sends.
    #[test]
    fn every_way_a_provider_fails_is_named_for_what_it_is() {
        for (code, error, cause, says) in [
            (
                "auth_failed",
                "OpenAI refused the API key (HTTP 401): Incorrect API key provided. Check the key in Settings → Providers.",
                "sign_in",
                "key in Settings",
            ),
            ("http_error", "xAI refused the request (HTTP 400): Incorrect API key provided: ab***.", "sign_in", "key in Settings"),
            (
                "http_error",
                "Gemini refused the request (HTTP 400): API key not valid. Please pass a valid API key.",
                "sign_in",
                "key in Settings",
            ),
            (
                "rate_limited",
                "OpenAI is limiting requests (HTTP 429): You exceeded your current quota, please check your plan and billing details.",
                "usage_limit",
                "add credit",
            ),
            ("http_error", "DeepSeek needs credit on the account (HTTP 402): Insufficient Balance.", "usage_limit", "add credit"),
            (
                "anthropic_http_400",
                "Anthropic refused the request (HTTP 400): Your credit balance is too low to access the Anthropic API.",
                "usage_limit",
                "add credit",
            ),
            (
                "anthropic_http_429",
                "Anthropic is limiting requests (HTTP 429): Slow down. Try again in about 60 minutes.",
                "rate_limit",
                "in about 60 minutes",
            ),
            ("connection_lost", "The connection to OpenAI broke before the reply was finished. Try again.", "network", "broke before"),
            ("connection_lost", "OpenAI stopped answering. Try again.", "network", "stopped answering"),
            (
                "endpoint_unreachable",
                "Nothing answers at https://api.openai.com. Check this computer's internet connection, and the base URL in Settings → Providers.",
                "network",
                "internet connection",
            ),
            (
                "http_error",
                "OpenAI has nothing at this address (HTTP 404). Check the base URL in Settings → Providers.",
                "unknown",
                "Check the base URL",
            ),
            ("http_error", "Ollama does not offer this model (HTTP 404): model 'x' not found.", "model_unavailable", "Pick another model"),
            (
                "http_error",
                "OpenRouter refused the request (HTTP 400): x/y is not a valid model ID.",
                "model_unavailable",
                "Pick another model",
            ),
            (
                "http_error",
                "OpenAI does not allow this (HTTP 403): Country, region, or territory not supported.",
                "unknown",
                "Country, region",
            ),
            (
                "http_error",
                "xAI refused the request (HTTP 400): This model's maximum prompt length is 131072 but the request contains 200000 tokens.",
                "context_full",
                "too long",
            ),
            (
                "http_error",
                "Gemini refused the request (HTTP 400): The input token count (1100000) exceeds the maximum number of tokens allowed (1048576).",
                "context_full",
                "too long",
            ),
        ] {
            let provider = error.split(' ').next().unwrap();
            let failure =
                TurnFailure::from_error(if provider == "The" || provider == "Nothing" { "OpenAI" } else { provider }, Some(code), error);
            assert_eq!(failure.cause, cause, "{error}");
            assert!(failure.reason.contains(says), "{error}\n→ {}", failure.reason);
            assert!(!failure.reason.contains("stopped with an error"), "{}", failure.reason);
        }
    }

    #[test]
    fn a_key_in_an_error_is_not_saved_with_the_message() {
        let key = format!("sk-proj-{}", "aB3".repeat(16));
        let failure = TurnFailure::from_error("Codex", None, &format!("Codex stopped: bad key {key}"));
        assert!(!failure.detail.contains(&key) && !failure.reason.contains(&key), "{failure:?}");
    }

    #[test]
    fn a_nearly_empty_plan_says_so_instead_of_asking_to_wait_a_moment() {
        let pool = |left: &[f64]| -> PoolQuota {
            let account = |left: &f64| {
                let window = |left: f64, model: Option<&str>| {
                    serde_json::json!({ "id": "seven_day", "label": "Weekly", "model": model, "used_percent": 100.0 - left, "left_percent": left,
                        "duration_minutes": 10080, "resets_at_utc": "2027-01-02T12:00:00Z", "will_deplete_before_reset": false, "pace_state": "" })
                };
                serde_json::json!({ "name": "a", "on": true, "left_percent": left, "windows": [window(*left, None), window(54.0, Some("Fable"))] })
            };
            let accounts: Vec<_> = left.iter().map(account).collect();
            serde_json::from_value(serde_json::json!({ "pool": "claude-second", "subscriptions": accounts, "windows": [] })).unwrap()
        };
        let refused = || TurnFailure::from_error("Claude Hub", None, "Claude Code stopped: rate_limit: API Error: Request rejected (429)");
        let failure = refused().with_limits("Claude Hub", Some(&pool(&[0.0, 3.0, 0.0])));
        assert_eq!(failure.cause, "usage_limit");
        assert!(failure.reason.starts_with("Claude Hub has only 3% left across its 3 accounts. More comes Jan "), "{}", failure.reason);
        assert!(refused().with_limits("Claude Hub", Some(&pool(&[0.0]))).reason.starts_with("Claude Hub has nothing left. "));
        for enough in [Some(pool(&[0.0, 40.0])), None] {
            assert_eq!(refused().with_limits("Claude Hub", enough.as_ref()), refused());
        }
    }

    #[test]
    fn a_plan_comes_back_when_all_its_limits_do() {
        let at = |hours: i64| (chrono::Utc::now() + chrono::Duration::hours(hours)).to_rfc3339();
        let shown = |hours: i64| {
            let at = chrono::Local::now() + chrono::Duration::hours(hours);
            format!("More comes {}", at.format("%b %-d at "))
        };
        let refused = || TurnFailure::from_error("Claude", None, "Claude Code stopped: rate_limit: API Error: Request rejected (429)");
        let with = |windows: &[(f64, Option<String>)]| {
            let windows: Vec<_> = windows
                .iter()
                .map(|(left, resets)| {
                    serde_json::json!({ "id": "w", "label": "W", "model": null, "used_percent": 100.0 - left, "left_percent": left,
                        "duration_minutes": 300, "resets_at_utc": resets, "will_deplete_before_reset": false, "pace_state": "" })
                })
                .collect();
            let pool: PoolQuota = serde_json::from_value(serde_json::json!({ "pool": "claude-code", "windows": windows })).unwrap();
            refused().with_limits("Claude", Some(&pool))
        };
        // The short limit is back first, but the weekly one is used up too.
        let both = with(&[(0.0, Some(at(2))), (1.0, Some(at(96)))]);
        assert!(both.reason.contains(&shown(96)), "{}", both.reason);
        let short = with(&[(0.0, Some(at(30))), (60.0, Some(at(96)))]);
        assert!(short.reason.contains(&shown(30)), "{}", short.reason);
        // What was read before a limit came back says nothing about now.
        assert_eq!(with(&[(0.0, Some(at(-1))), (60.0, Some(at(96)))]), refused());
        // No promise when one of them doesn't say when.
        assert!(!with(&[(0.0, Some(at(2))), (0.0, None)]).reason.contains("More comes"));
    }
}
