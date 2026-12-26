//! Checks that a private model runs on locked hardware, with programs that are public, before anything is sent to it.
//!
//! The evidence comes through NBRouter, which doesn't have to be trusted. Each part is signed by the machine itself, by
//! Intel, AMD or NVIDIA, or by NEAR in a public log, and this device's own random number in it shows that it is new. The
//! same code runs in the daemon and, as WebAssembly, on the website. It doesn't use the network.

mod amd;
mod certificate;
mod compose;
mod intel;
mod list;
mod nvidia;
mod public;
mod receipt;
mod sigstore;
#[cfg(target_arch = "wasm32")]
mod wasm;

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// More than any model needs, and little enough to read on a phone.
const MOST_EVIDENCE: usize = 16 << 20;
/// How far the clock of this device or of a machine may be off, in seconds.
const CLOCK: u64 = 5 * 60;
const HOUR: u64 = 60 * 60;
const DAY: u64 = 24 * HOUR;

/// What this device asks about.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Question {
    /// The model's key as this app knows it. Prompts are encrypted to it.
    pub key: String,
    /// The random number that this device sent, as 64 hex digits.
    pub nonce: String,
    /// The time in seconds since 1970.
    pub now: u64,
    /// GitHub's answers by their address, for what [`Refusal::wanted`] named in an earlier check of the same evidence. Nothing
    /// stands for an address that this device couldn't fetch.
    #[serde(default)]
    pub found: BTreeMap<String, Option<String>>,
}

/// The proof holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Verdict {
    pub hardware: Hardware,
    /// How many machines share the key. All of them passed.
    pub machines: usize,
    /// How many graphics cards they have together, and which.
    pub cards: usize,
    pub card_models: BTreeSet<String>,
    /// The versions of the operating system.
    pub systems: BTreeSet<String>,
    /// When NEAR published the list of approved software that was used, in seconds since 1970.
    pub listed_at: u64,
    /// What the proof can't show for this model.
    pub open: BTreeSet<Open>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hardware {
    Intel,
    Amd,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Open {
    /// Which server gave the machine its key. AMD's proof doesn't contain it, so whoever runs NEAR's machines could know the key.
    KeyServer,
    /// Whether the graphics cards are in these machines. Intel's proof doesn't name them, so whoever runs a machine without
    /// locked cards could show the proof of others.
    Cards,
    /// Some software is newer than NEAR's list. It is in NEAR's public code, where this device has looked.
    New,
    /// The machine puts another program together from parts that aren't fixed, like a package from the internet. That
    /// program doesn't get the prompts, but it runs beside the model.
    Built,
}

/// Nothing may be sent to this model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Refusal {
    pub kind: Problem,
    pub reason: String,
    /// An address on GitHub. The check might pass with what is there: fetch it over HTTPS, add it to [`Question::found`] and
    /// check again.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wanted: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Problem {
    /// The proof doesn't hold.
    Unproven,
    /// The hardware is real, but something that runs on it isn't on NEAR's public list. NEAR may just not have listed it yet.
    Unlisted,
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for Refusal {}

/// The error for something that isn't on NEAR's list.
fn unlisted(what: impl std::fmt::Display) -> anyhow::Error {
    Refusal { kind: Problem::Unlisted, reason: format!("NEAR’s public list doesn’t have {what}"), wanted: None }.into()
}

/// What the router collects for a model. `src/crypto/evidence.ts` in the router writes it.
#[derive(Deserialize)]
struct Evidence {
    /// The random numbers of all devices that share this answer.
    nonces: Vec<String>,
    machines: Vec<Machine>,
    /// Files of AMD's certificate service by their path there, in hex.
    #[serde(default)]
    amd: BTreeMap<String, String>,
    software: list::Signed,
    /// The texts of the setups that Intel machines have loaded.
    #[serde(default)]
    setups: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Machine {
    key: String,
    /// The setup of the machine as JSON text. Its hash is part of the machine's proof.
    app: String,
    dstack: Option<String>,
    intel: Option<intel::Proof>,
    intel_files: Option<intel::Files>,
    loaded: Option<intel::Loaded>,
    nvidia: nvidia::Proof,
}

/// Checks all machines behind a model. Whatever is missing, unknown or wrong ends in a refusal.
pub fn check(evidence: &[u8], question: &Question) -> Result<Verdict, Refusal> {
    check_all(evidence, question).map_err(|error| {
        let (kind, wanted) =
            error.downcast_ref::<Refusal>().map_or((Problem::Unproven, None), |refusal| (refusal.kind, refusal.wanted.clone()));
        Refusal { kind, reason: format!("{error:#}"), wanted }
    })
}

fn check_all(evidence: &[u8], Question { key, nonce, now, found }: &Question) -> Result<Verdict> {
    ensure!(evidence.len() <= MOST_EVIDENCE, "The proof is too long");
    let Evidence { nonces, machines, amd, software, setups } = serde_json::from_slice(evidence).context("The proof can’t be read")?;
    // All numbers have the same length, so the text that was hashed can only be split in one way.
    ensure!(is_hash(nonce) && nonces.contains(nonce) && nonces.iter().all(|one| is_hash(one)), "The proof doesn’t answer this device");
    let shared = sha256(format!("nbrouter-evidence-v1:{}", nonces.concat()));
    let list = list::open(&software, setups, public::Public(found.clone()), *now)?;

    let (mut names, mut cards, mut card_models, mut systems) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut hardware = None;
    for machine in &machines {
        ensure!(machine.key == *key, "A machine shows another key");
        // What the machine has to state itself: the key that prompts are encrypted to, and the shared number.
        let statement = [hex::decode(key)?, shared.to_vec()].concat();
        let kind = if machine.dstack.is_some() { Hardware::Amd } else { Hardware::Intel };
        ensure!(hardware.replace(kind).is_none_or(|before| before == kind), "The machines are of different kinds");
        let (name, system) = match &machine.dstack {
            Some(proof) => amd::check(proof, &machine.app, &amd, &statement, &list, *now).context("The proof of AMD’s processor")?,
            None => intel::check(machine, &statement, &list, *now).context("The proof of Intel’s processor")?,
        };
        let found = nvidia::check(&machine.nvidia, &hex::encode(shared), *now).context("NVIDIA’s verdict")?;
        ensure!(names.insert(name), "The proof has the same machine twice");
        ensure!(cards.is_disjoint(&found.ids), "Two machines show the same graphics card");
        cards.extend(found.ids);
        card_models.extend(found.models);
        systems.insert(system);
    }
    let hardware = hardware.context("The proof has no machine")?;
    Ok(Verdict {
        hardware,
        machines: machines.len(),
        cards: cards.len(),
        card_models,
        systems,
        listed_at: list.published_at,
        open: list.open(),
    })
}

fn sha256(data: impl AsRef<[u8]>) -> [u8; 32] {
    Sha256::digest(data).into()
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// Reads a time like `2026-12-24T07:30:00Z`.
fn time(text: &str) -> Result<u64> {
    let time = chrono::DateTime::parse_from_rfc3339(text).ok().with_context(|| format!("“{text}” isn’t a time"))?;
    Ok(time.timestamp().try_into()?)
}

#[cfg(test)]
mod real {
    //! What the router really collected on December 24, 2026, taken apart, so that tests can change what is signed.
    use super::*;
    use std::io::Read;

    pub const NOW: u64 = 1_798_100_398;

    pub fn evidence(name: &str) -> Evidence {
        let file = std::fs::File::open(format!("{}/tests/evidence/{name}.json.gz", env!("CARGO_MANIFEST_DIR"))).unwrap();
        let mut text = String::new();
        flate2::read::GzDecoder::new(file).read_to_string(&mut text).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    /// The text that the machines signed: their key and the shared number.
    pub fn statement(evidence: &Evidence) -> Vec<u8> {
        let shared = sha256(format!("nbrouter-evidence-v1:{}", evidence.nonces.concat()));
        [hex::decode(&evidence.machines[0].key).unwrap(), shared.to_vec()].concat()
    }

    /// Whether an error gives this reason.
    #[track_caller]
    pub fn assert_refused<T>(result: Result<T>, reason: &str) {
        let error = format!("{:#}", result.err().expect(reason));
        assert!(error.contains(reason), "“{error}” instead of “{reason}”");
    }
}
