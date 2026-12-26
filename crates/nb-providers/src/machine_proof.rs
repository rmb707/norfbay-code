//! Has the machines of a private model prove what they are before anything is sent to them. `nb-attest` does the checking.
//! The router only passes the proof on. For software that is newer than NEAR's list, this computer asks GitHub itself.

use crate::http::{self, Failure};
use crate::machine_seal::SealedMachine;
use nb_attest::{Hardware, Open, Question, Refusal, Verdict};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How long a proof counts, in seconds. After that the machines have to prove themselves again.
const LASTS: u64 = 60 * 60;
/// From this age a new proof is fetched while the old one still counts, so nobody has to wait for it.
const RENEW_AFTER: u64 = 45 * 60;
/// A refusal is looked at again this soon, because NEAR may have fixed it.
const REFUSED_FOR: u64 = 60;
/// The router needs up to 30 seconds to ask the machines, Intel, AMD and NVIDIA.
const TIMEOUT: Duration = Duration::from_secs(45);
const MOST_BYTES: usize = 16 << 20;
/// Where [`Refusal::wanted`] may point to. Nothing about the user goes there, only what NEAR's machines run.
const GITHUB: [&str; 2] = ["https://api.github.com/", "https://raw.githubusercontent.com/"];
/// More than one check needs. GitHub answers 60 questions an hour for each internet connection.
const MOST_QUESTIONS: usize = 40;
/// How long an answer counts.
const ANSWER_LASTS: Duration = Duration::from_secs(5 * 60);
/// How long one is kept that can't change, because its address names the content by a hash.
const FIXED_LASTS: Duration = Duration::from_secs(24 * 60 * 60);
/// In the body of a [`Failure`], like the router's own codes there.
pub(crate) const UNPROVEN: &str = "machine_unproven";

/// What came out for a model, and when.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Checked {
    /// Seconds since 1970.
    pub at: u64,
    #[serde(flatten)]
    pub result: Outcome,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    Verdict(Verdict),
    Refusal(Refusal),
}

impl Checked {
    fn counts(&self, now: u64) -> bool {
        let lasts = if matches!(self.result, Outcome::Verdict(_)) { LASTS } else { REFUSED_FOR };
        // A clock that was set back must not make a proof last longer.
        self.at <= now && now < self.at + lasts
    }
}

#[derive(Default)]
struct Known {
    checked: Option<Checked>,
    renewing: bool,
}

/// One entry for each router and model. Whoever comes while a check is running waits for its result.
type Shared = Arc<tokio::sync::Mutex<Known>>;
static KNOWN: LazyLock<Mutex<HashMap<(String, String), Shared>>> = LazyLock::new(Mutex::default);

/// GitHub's answers by address, and nothing where it had none.
type Answers = HashMap<String, (Instant, Option<String>)>;
static ANSWERS: LazyLock<Mutex<Answers>> = LazyLock::new(Mutex::default);

/// Where to ask for the proof of a model.
#[derive(Clone)]
pub(crate) struct Source {
    /// The router's address up to `/v1`.
    pub(crate) base: String,
    pub(crate) key: Option<String>,
    /// The router's name in messages.
    pub(crate) name: String,
    pub(crate) machine: &'static SealedMachine,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_secs())
}

/// The result for a model, from the last hour or new. `starting` is called when someone has to wait for it.
pub(crate) async fn check(source: &Source, attempt: u32, starting: impl AsyncFnOnce()) -> Result<Checked, Failure> {
    #[cfg(test)]
    if let Some(checked) = tests::pretended(&source.base, &source.machine.id) {
        return checked;
    }
    let shared = KNOWN.lock().unwrap().entry((source.base.clone(), source.machine.id.clone())).or_default().clone();
    let mut known = shared.lock().await;
    let now = now();
    if let Some(checked) = known.checked.clone().filter(|checked| checked.counts(now)) {
        if now >= checked.at + RENEW_AFTER && !known.renewing {
            known.renewing = true;
            let (source, shared) = (source.clone(), shared.clone());
            tokio::spawn(async move {
                let renewed = ask(&source, 0, self::now()).await;
                let mut known = shared.lock().await;
                known.renewing = false;
                match renewed {
                    Ok(checked) => known.checked = Some(checked),
                    Err(failure) => {
                        tracing::warn!(model = %source.machine.id, error = %failure.message, "the machines could not be checked again yet")
                    }
                }
            });
        }
        return Ok(checked);
    }
    starting().await;
    let checked = ask(source, attempt, now).await?;
    known.checked = Some(checked.clone());
    Ok(checked)
}

/// Lets a prompt through only when the machines have proven themselves. A refusal looks like a failure of the router, so
/// the backup model takes over.
pub(crate) async fn prove(source: &Source, attempt: u32, starting: impl AsyncFnOnce()) -> Result<Verdict, Failure> {
    let id = &source.machine.id;
    match check(source, attempt, starting).await?.result {
        Outcome::Verdict(verdict) => Ok(verdict),
        Outcome::Refusal(refusal) => {
            tracing::warn!(model = %id, %refusal, "the machines did not prove themselves");
            let message =
                format!("{id} couldn't prove that it runs on locked hardware with public software, so nothing was sent. {refusal}.");
            let mut failure = Failure::broken(message, None);
            failure.body = UNPROVEN.into();
            Err(failure)
        }
    }
}

async fn ask(source: &Source, attempt: u32, now: u64) -> Result<Checked, Failure> {
    let Source { base, key, name, machine } = source;
    let mut nonce = [0; 32];
    SystemRandom::new().fill(&mut nonce).map_err(|_| Failure::broken("This computer has no random numbers".into(), None))?;
    let nonce = hex::encode(nonce);
    let mut request = http::stream_client()
        .get(format!("{base}/machines/evidence"))
        .query(&[("model", machine.id.as_str()), ("nonce", nonce.as_str())])
        .timeout(TIMEOUT);
    if let Some(key) = key {
        request = request.bearer_auth(key);
    }
    let mut response = http::send(request, name, base, attempt, |status, _| matches!(status, 429 | 500..=599)).await?;
    let mut evidence = Vec::new();
    while let Some(piece) =
        response.chunk().await.map_err(|error| Failure::broken(http::network_error(name, base, &error), Some(http::backoff(attempt))))?
    {
        evidence.extend_from_slice(&piece);
        if evidence.len() > MOST_BYTES {
            return Err(Failure::broken(format!("{name} sent a proof that is too long"), None));
        }
    }
    let question = Question { key: machine.key.clone(), nonce, now, found: Default::default() };
    let result = settle(evidence.into(), question).await;
    let result = result.map_err(|error| Failure::broken(format!("The proof of {} could not be checked: {error}", machine.id), None))?;
    Ok(Checked { at: now, result })
}

/// Checks the evidence, and looks up what the check still wants to know.
async fn settle(evidence: Arc<[u8]>, mut question: Question) -> Result<Outcome, tokio::task::JoinError> {
    loop {
        let (evidence, asked) = (evidence.clone(), question.clone());
        let refusal = match tokio::task::spawn_blocking(move || nb_attest::check(&evidence, &asked)).await? {
            Ok(verdict) => return Ok(Outcome::Verdict(verdict)),
            Err(refusal) => refusal,
        };
        match &refusal.wanted {
            Some(address) if question.found.len() < MOST_QUESTIONS => {
                let answer = look_up(address).await;
                question.found.insert(address.clone(), answer);
            }
            _ => return Ok(Outcome::Refusal(refusal)),
        }
    }
}

/// How long the answer from an address counts.
fn lasts(address: &str, found: bool) -> Duration {
    let fixed = found && address.split(|letter: char| !letter.is_ascii_hexdigit()).any(|part| part.len() >= 40);
    if fixed { FIXED_LASTS } else { ANSWER_LASTS }
}

/// What GitHub has at an address.
async fn look_up(address: &str) -> Option<String> {
    let counts = |address: &str, (at, answer): &(Instant, Option<String>)| at.elapsed() < lasts(address, answer.is_some());
    let known = ANSWERS.lock().unwrap().get(address).filter(|known| counts(address, known)).cloned();
    if let Some((_, answer)) = known {
        return answer;
    }
    let answer = fetch(address).await;
    let mut answers = ANSWERS.lock().unwrap();
    answers.retain(|address, known| counts(address, known));
    answers.insert(address.into(), (Instant::now(), answer.clone()));
    answer
}

async fn fetch(address: &str) -> Option<String> {
    if !GITHUB.iter().any(|start| address.starts_with(start)) {
        return None;
    }
    let read = async {
        let mut response = http::stream_client().get(address).timeout(Duration::from_secs(15)).send().await?.error_for_status()?;
        let mut answer = Vec::new();
        while let Some(piece) = response.chunk().await? {
            answer.extend_from_slice(&piece);
            anyhow::ensure!(answer.len() <= MOST_BYTES / 4, "It is too long");
        }
        Ok(String::from_utf8(answer)?)
    };
    read.await.inspect_err(|error| tracing::warn!(address, %error, "GitHub did not answer")).ok()
}

/// The proof in one or two sentences.
pub(crate) fn in_words(Verdict { hardware, machines, cards, card_models, open, .. }: &Verdict) -> String {
    let processors = match hardware {
        Hardware::Intel => "Intel TDX",
        Hardware::Amd => "AMD SEV-SNP",
    };
    let machines = if *machines == 1 { "1 locked machine".into() } else { format!("{machines} locked machines") };
    let models = card_models.iter().map(String::as_str).collect::<Vec<_>>().join(" and ");
    let cards_word = if *cards == 1 { "card" } else { "cards" };
    let mut text = format!("{machines} ({processors}, {cards} NVIDIA {models} {cards_word}), with software that NEAR has made public.");
    for open in open {
        text.push_str(match open {
            Open::KeyServer => " AMD's proof doesn't show which server gave the machines their key.",
            Open::Cards => " Intel's proof doesn't show that the cards are in these machines.",
            Open::New => " Some of the software is too new for NEAR's signed list, so this computer looked it up in NEAR's public code.",
            Open::Built => " A program beside the model was put together on the machine, so nobody else can check exactly what is in it.",
        });
    }
    text
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::http::fake;
    use crate::machine_seal::machine;
    use nb_attest::Problem;
    use serde_json::json;

    /// Real machines can't prove anything to a test, so tests of whole chats say here what comes out at an address.
    static PRETENDED: LazyLock<Mutex<HashMap<(String, String), Result<Checked, String>>>> = LazyLock::new(Mutex::default);

    pub(crate) fn verdict() -> Verdict {
        let [card_models, systems] = [["GB100".to_owned()].into(), ["dstack-0.6.8".to_owned()].into()];
        Verdict { hardware: Hardware::Amd, machines: 2, cards: 16, card_models, systems, listed_at: 0, open: [Open::KeyServer].into() }
    }

    pub(crate) fn refusal() -> Refusal {
        Refusal { kind: Problem::Unlisted, reason: "NEAR’s public list doesn’t have the model’s setup".into(), wanted: None }
    }

    pub(crate) fn pretend(base: &str, model: &str, result: Result<Outcome, String>) {
        PRETENDED.lock().unwrap().insert((base.into(), model.into()), result.map(|result| Checked { at: now(), result }));
    }

    pub(super) fn pretended(base: &str, model: &str) -> Option<Result<Checked, Failure>> {
        let known = PRETENDED.lock().unwrap();
        let known = known.get(&(base.into(), model.into())).or_else(|| known.get(&(base.into(), "*".into())))?.clone();
        Some(known.map_err(|message| Failure::broken(message, None)))
    }

    fn source(base: &str) -> Source {
        Source {
            base: base.into(),
            key: Some("nbr_sub_key".into()),
            name: "NBRouter".into(),
            machine: machine("near/kimi-k3.1-pro").unwrap(),
        }
    }

    fn refused(checked: &Checked) -> &str {
        let Outcome::Refusal(refusal) = &checked.result else { panic!("{checked:?}") };
        &refusal.reason
    }

    #[tokio::test]
    async fn every_check_asks_with_a_new_number_and_a_refusal_stops_the_prompt() {
        let answer = || fake::answer(200, "", r#"{"nonces":[],"machines":[],"software":{"list":"","signature":""}}"#);
        let (url, asked) = fake::server(vec![answer(), answer()]).await;
        let source = source(&url);
        let mut waited = 0;
        let failure = prove(&source, 0, async || waited += 1).await.unwrap_err();
        assert!(failure.body == UNPROVEN && !failure.can_retry());
        assert_eq!(
            failure.message,
            "near/kimi-k3.1-pro couldn't prove that it runs on locked hardware with public software, so nothing was sent. \
             The proof doesn’t answer this device."
        );
        // The result counts for a minute, so the router isn't asked again at once.
        assert!(refused(&check(&source, 0, async || waited += 1).await.unwrap()).contains("this device"));
        assert_eq!(waited, 1);
        ask(&source, 0, now()).await.unwrap();
        let asked = asked.await.unwrap();
        let nonces: Vec<&str> =
            asked.iter().map(|(path, _)| path.strip_prefix("/v1/machines/evidence?model=near%2Fkimi-k3.1-pro&nonce=").unwrap()).collect();
        assert!(nonces.iter().all(|nonce| nonce.len() == 64) && nonces[0] != nonces[1]);
    }

    #[tokio::test]
    async fn without_a_proof_nothing_is_known() {
        let busy = json!({ "error": { "code": "evidence_unavailable", "message": "Not now." } }).to_string();
        let (url, _) = fake::server(vec![fake::answer(503, "", &busy)]).await;
        let failure = prove(&source(&url), 0, async || ()).await.unwrap_err();
        assert!(failure.status == Some(503) && failure.can_retry());
        let known = KNOWN.lock().unwrap()[&(url, "near/kimi-k3.1-pro".to_owned())].clone();
        assert!(known.lock().await.checked.is_none());
    }

    #[test]
    fn a_proof_counts_for_an_hour_and_a_refusal_for_a_minute() {
        let proof = Checked { at: 10_000, result: Outcome::Verdict(verdict()) };
        assert!(proof.counts(10_000) && proof.counts(13_599));
        assert!(!proof.counts(13_600) && !proof.counts(9_999));
        let refusal = Checked { at: 10_000, result: Outcome::Refusal(refusal()) };
        assert!(refusal.counts(10_059) && !refusal.counts(10_060));
    }

    #[tokio::test]
    async fn an_older_proof_is_renewed_while_it_still_counts() {
        let busy = fake::answer(503, "", "");
        let (url, asked) = fake::server(vec![busy, fake::answer(200, "", "{}")]).await;
        let source = source(&url);
        let shared: Shared = Shared::default();
        KNOWN.lock().unwrap().insert((url, source.machine.id.clone()), shared.clone());
        let old = Checked { at: now() - RENEW_AFTER - 1, result: Outcome::Verdict(verdict()) };
        shared.lock().await.checked = Some(old.clone());
        let settled = async || {
            while shared.lock().await.renewing {
                tokio::time::sleep(Duration::from_millis(5)).await
            }
        };
        // The router can't answer right now: the old one stays.
        assert_eq!(check(&source, 0, async || panic!("nobody waits")).await.unwrap().at, old.at);
        settled().await;
        assert_eq!(shared.lock().await.checked.as_ref().unwrap().at, old.at);
        // The new proof doesn't hold: from now on nothing is sent, although the old one would still count.
        check(&source, 0, async || panic!("nobody waits")).await.unwrap();
        settled().await;
        assert!(refused(shared.lock().await.checked.as_ref().unwrap()).contains("can’t be read"));
        assert_eq!(asked.await.unwrap().len(), 2);
    }

    /// What the router collected on December 24, 2026, from a machine that ran a setup before NEAR's list had it.
    #[tokio::test]
    async fn software_that_is_too_new_for_the_list_is_looked_up_on_github() {
        let read = |name: &str| -> serde_json::Value {
            let path = format!("{}/../nb-attest/tests/evidence/{name}.json.gz", env!("CARGO_MANIFEST_DIR"));
            serde_json::from_reader(flate2::read::GzDecoder::new(std::fs::File::open(path).unwrap())).unwrap()
        };
        let mut evidence = read("qwen3.8-27b");
        evidence["software"] = read("older-list");
        evidence["machines"].as_array_mut().unwrap().remove(0);
        let text = |value: &serde_json::Value| value.as_str().unwrap().to_owned();
        let setups: Vec<String> = evidence["setups"].as_array().unwrap().iter().map(text).collect();
        let question = Question {
            key: text(&evidence["machines"][0]["key"]),
            nonce: text(&evidence["nonces"][0]),
            now: 1_798_100_398,
            found: Default::default(),
        };
        let evidence: Arc<[u8]> = serde_json::to_vec(&evidence).unwrap().into();
        let know = |address: String, answer: Option<String>| ANSWERS.lock().unwrap().insert(address, (Instant::now(), answer));

        const PATH: &str = "prod/qwen3.8-27b-sglang-tp1.yaml";
        let changes = format!("https://api.github.com/repos/nearai/cvm-compose-files/commits?sha=main&path={PATH}&per_page=12");
        know(changes.clone(), None);
        let Outcome::Refusal(refusal) = settle(evidence.clone(), question.clone()).await.unwrap() else { panic!() };
        assert!(refusal.reason.contains("NEAR’s public list doesn’t have the setup"), "{refusal}");

        let commit = |at: usize| format!("{at:040}");
        know(changes, Some(json!((0..setups.len()).map(|at| json!({ "sha": commit(at) })).collect::<Vec<_>>()).to_string()));
        for (at, setup) in setups.into_iter().enumerate() {
            know(format!("https://raw.githubusercontent.com/nearai/cvm-compose-files/{}/{PATH}", commit(at)), Some(setup));
        }
        let Outcome::Verdict(verdict) = settle(evidence, question).await.unwrap() else { panic!() };
        assert_eq!(verdict.open, [Open::Cards, Open::New].into());
    }

    #[tokio::test]
    async fn an_answer_from_github_is_kept_for_as_long_as_it_counts() {
        // These addresses don't exist on the internet, so what isn't known ends in no answer.
        let known = async |address: &str, age: Duration, answer: Option<&str>| {
            ANSWERS.lock().unwrap().insert(address.into(), (Instant::now().checked_sub(age).unwrap(), answer.map(str::to_owned)));
            look_up(address).await
        };
        let soon = ANSWER_LASTS - Duration::from_secs(5);
        assert_eq!(known("test:changes", soon, Some("1")).await.as_deref(), Some("1"));
        assert_eq!(known("test:changes", ANSWER_LASTS, Some("1")).await, None);
        let fixed = format!("test:{}", "a".repeat(40));
        assert_eq!(known(&fixed, ANSWER_LASTS, Some("1")).await.as_deref(), Some("1"));
        // A computer that started today can't have one from yesterday.
        assert_eq!(lasts(&fixed, true), FIXED_LASTS);
        // A missing one may still come.
        assert_eq!(known(&fixed, ANSWER_LASTS, None).await, None);
        assert!(ANSWERS.lock().unwrap()[&fixed].0.elapsed() < soon);
        assert_eq!(known(&format!("test:{}", "a".repeat(39)), ANSWER_LASTS, Some("1")).await, None);
    }

    #[test]
    fn a_proof_is_described_with_what_it_leaves_open() {
        assert_eq!(
            in_words(&verdict()),
            "2 locked machines (AMD SEV-SNP, 16 NVIDIA GB100 cards), with software that NEAR has made public. \
             AMD's proof doesn't show which server gave the machines their key."
        );
        let intel = Verdict {
            hardware: Hardware::Intel,
            machines: 1,
            cards: 1,
            card_models: ["GH100".to_owned()].into(),
            open: Default::default(),
            ..verdict()
        };
        assert_eq!(in_words(&intel), "1 locked machine (Intel TDX, 1 NVIDIA GH100 card), with software that NEAR has made public.");
    }
}
