//! Machines with Intel processors (TDX). The processor signs what the machine started with and four running hashes. The
//! fourth covers the log of everything that was set up after the operating system had started.

use crate::list::List;
use crate::{CLOCK, DAY, Machine, Open, compose, sha256, time, unlisted};
use anyhow::{Context, Result, bail, ensure};
use dcap_qvl::{QuoteCollateralV3, quote::TDReport10};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha384};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize)]
pub struct Proof {
    /// What the processor signed, in hex.
    quote: String,
    log: Value,
}

/// What the machine loaded after it had started, with a proof of its own.
#[derive(Deserialize)]
pub struct Loaded {
    #[serde(flatten)]
    proof: Proof,
    actions: Value,
}

/// Intel's certificates and lists for the processor.
#[derive(Deserialize)]
pub struct Files {
    pck_crl_issuer_chain: String,
    root_ca_crl: Vec<u8>,
    pck_crl: Vec<u8>,
    tcb_info_issuer_chain: String,
    tcb_info: String,
    tcb_info_signature: Vec<u8>,
    qe_identity_issuer_chain: String,
    qe_identity: String,
    qe_identity_signature: Vec<u8>,
    pck_certificate_chain: Option<String>,
}

impl Files {
    fn collateral(&self) -> QuoteCollateralV3 {
        QuoteCollateralV3 {
            pck_crl_issuer_chain: self.pck_crl_issuer_chain.clone(),
            root_ca_crl: self.root_ca_crl.clone(),
            pck_crl: self.pck_crl.clone(),
            tcb_info_issuer_chain: self.tcb_info_issuer_chain.clone(),
            tcb_info: self.tcb_info.clone(),
            tcb_info_signature: self.tcb_info_signature.clone(),
            qe_identity_issuer_chain: self.qe_identity_issuer_chain.clone(),
            qe_identity: self.qe_identity.clone(),
            qe_identity_signature: self.qe_identity_signature.clone(),
            pck_certificate_chain: self.pck_certificate_chain.clone(),
        }
    }
}

/// The state of a machine that its processor has signed.
struct State {
    report: TDReport10,
    /// The machine's own notes from its start, like `app-id`. The signed hash covers them.
    notes: BTreeMap<String, String>,
}

/// Checks one machine and returns its own number and the version of its operating system.
pub fn check(machine: &Machine, statement: &[u8], list: &List, now: u64) -> Result<(String, String)> {
    let (Some(proof), Some(files)) = (&machine.intel, &machine.intel_files) else { bail!("It is missing") };
    let state = |proof: &Proof| State::read(signed(proof, files, now)?, &proof.log, &machine.app);
    let loaded = machine.loaded.as_ref().map(|loaded| Ok((state(&loaded.proof)?, &loaded.actions))).transpose();
    let loaded = loaded.map_err(|error: anyhow::Error| error.context(LOADED))?;
    let state = state(proof)?;
    let system = judge(&state, loaded.as_ref().map(|(state, actions)| (state, *actions)), &machine.app, statement, list)?;
    Ok((state.note("instance-id")?.to_owned(), system))
}

const LOADED: &str = "The proof of what it loaded";

/// Looks at what the processor has signed.
fn judge(state: &State, loaded: Option<(&State, &Value)>, app: &str, statement: &[u8], list: &List) -> Result<String> {
    ensure!(state.report.report_data == statement, "It is about another key or answers another question");
    ensure!(state.note("app-id")? == list.app_id()?, unlisted("the machine’s identity"));
    // The machine notes the software of each server that it asks, and in the end the public key of the one that answered.
    let key_server = hex::decode(state.note("key-provider")?).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    let known = key_server == Some(json!({ "name": "kms", "id": KEY_SERVER })) && list.has_key_server(state.note("mr-kms")?);
    ensure!(known, unlisted("the server that gave the machine its key"));
    let TDReport10 { mr_td, rt_mr0, rt_mr1, rt_mr2, .. } = &state.report;
    let system = list.intel_system(state.note("os-image-hash")?, [mr_td, rt_mr0, rt_mr1, rt_mr2].map(hex::encode))?;

    let app = compose::App::read(app)?;
    let programs = compose::programs(&app.compose, &app.allowed_envs, compose::Parts::AllFixed)?;
    programs.images.iter().try_for_each(|image| list.program(image, false))?;
    match loaded {
        Some((own, actions)) => check_loaded(own, actions, state, &statement[32..], &app, list).context(LOADED)?,
        None => ensure!(!programs.images.iter().any(|image| image.loads_others()), "The machine doesn’t say what it loaded"),
    }
    ensure!(app.frame(true) == FRAME, unlisted("the setup around the model’s programs"));
    list.note(Open::Cards);
    Ok(system)
}

/// The setup around the programs of a model, as we read it on December 24, 2026: a collector for the machine's own
/// logs, certificates for its address, and the program that loads the model's setup and writes down which.
const FRAME: &str = "9f475276e3b54850e75b3091aeb2f9ec080d00239472bc546632cee112547a5b";

/// The public key of NEAR's key servers, as all of its machines show it. NEAR's list only names the software of the servers.
/// They only give a key to machines whose setup NEAR has approved.
const KEY_SERVER: &str = "3059301306072a8648ce3d020106082a8648ce3d03010703420004394aaed2c745e6a457cb835f7f47423f57ff3ead71b92abff6bdc14d905b319f2e13961b42c50740dae4498d9c51dd7a2e227660c9e5c504083cda06b6c11682";

/// What the processor signed, if Intel vouches for the processor.
fn signed(proof: &Proof, files: &Files, now: u64) -> Result<TDReport10> {
    let quote = hex::decode(&proof.quote).context("It can’t be read")?;
    // This also refuses debug mode, where the machine could be looked into. Intel signs its lists when they are asked for, so
    // on a device whose clock is a little late they seem to come from the future.
    let verified = dcap_qvl::verify::verify(&quote, &files.collateral(), now + CLOCK)
        .map_err(|error| error.context("Intel’s signatures don’t hold"))?;
    ensure!(matches!(verified.status.as_str(), "UpToDate" | "SWHardeningNeeded"), "The processor’s protection is {}", verified.status);
    [&files.tcb_info, &files.qe_identity].into_iter().try_for_each(|list| is_new(list, now))?;
    Ok(*verified.report.as_td10().context("It is of another kind")?)
}

/// The number of the oldest list that counts, which Intel itself gives out if one doesn't ask for another. It has the security
/// updates up to August 2025. Intel gives everyone about a year to install newer ones, and some of NEAR's machines need it.
const OLDEST_LIST: u32 = 20;

/// Whether one of Intel's lists of safe processors is new enough. Intel signs all of its lists again every day, old ones too.
fn is_new(list: &str, now: u64) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct List {
        issue_date: String,
        tcb_evaluation_data_number: u32,
    }
    let List { issue_date, tcb_evaluation_data_number: number } = serde_json::from_str(list)?;
    ensure!(number >= OLDEST_LIST && now <= time(&issue_date)? + 7 * DAY, "Intel’s list of safe processors is too old");
    Ok(())
}

impl State {
    fn read(report: TDReport10, log: &Value, app: &str) -> Result<Self> {
        let state = Self { notes: replay(log, &report.rt_mr3)?, report };
        // The setup is bound twice: in the log and, on these machines, in a field that was fixed before they started.
        let setup = sha256(app);
        ensure!(state.note("compose-hash")? == hex::encode(setup), "The machine runs another setup");
        ensure!(
            state.report.mr_config_id[0] == 1 && state.report.mr_config_id[1..33] == setup,
            "The machine was started with another setup"
        );
        Ok(state)
    }

    fn note(&self, name: &str) -> Result<&str> {
        self.notes.get(name).map(String::as_str).with_context(|| format!("The machine’s log has no {name}"))
    }
}

/// Recomputes the running hash from the log. Only the notes from before the machine's own programs started count.
fn replay(log: &Value, signed: &[u8; 48]) -> Result<BTreeMap<String, String>> {
    #[derive(Deserialize)]
    struct Entry {
        imr: u32,
        event_type: u32,
        event: String,
        event_payload: String,
    }
    /// The kind that the machine's system writes. The hash of others can't be recomputed.
    const RUNTIME: u32 = 0x0800_0001;

    let entries: Vec<Entry> = match log {
        Value::String(text) => serde_json::from_str(text),
        log => serde_json::from_value(log.clone()),
    }
    .context("The machine’s log can’t be read")?;
    let (mut hash, mut notes, mut started) = ([0; 48], BTreeMap::new(), false);
    for Entry { event_type, event, event_payload, .. } in entries.into_iter().filter(|entry| entry.imr == 3) {
        ensure!(event_type == RUNTIME && !event.contains(':'), "The machine’s log has an unknown entry");
        let entry = [event_type.to_le_bytes().as_slice(), b":", event.as_bytes(), b":", &hex::decode(&event_payload)?].concat();
        hash = Sha384::new().chain_update(hash).chain_update(Sha384::digest(entry)).finalize().into();
        started |= event == "system-ready";
        if !started {
            ensure!(notes.insert(event, event_payload).is_none(), "The machine’s log says something twice");
        }
    }
    ensure!(started && hash == *signed, "The machine’s log isn’t the one that was signed");
    Ok(notes)
}

#[derive(Deserialize)]
struct Action {
    action: String,
    file: Option<String>,
    file_sha256: Option<String>,
    #[serde(default)]
    services: Vec<String>,
    image: Option<String>,
}

fn check_loaded(own: &State, actions: &Value, state: &State, nonce: &[u8], app: &compose::App, list: &List) -> Result<()> {
    let start = |state: &State| [state.report.mr_td, state.report.rt_mr0, state.report.rt_mr1, state.report.rt_mr2];
    ensure!(own.notes == state.notes && start(own) == start(state), "It is from another machine");
    let mut actions = actions.clone();
    actions.sort_all_objects();
    ensure!(own.report.report_data == [&sha256(actions.to_string()), nonce].concat()[..], "It doesn’t match what was signed");

    let actions: Vec<Action> = serde_json::from_value(actions).context("It can’t be read")?;
    let loaders = actions.iter().filter(|action| action.action == "compose_manager_started");
    let loaders = loaders.map(|action| compose::Image::pinned(action.image.as_deref().unwrap_or_default())).collect::<Result<Vec<_>>>()?;
    ensure!(!loaders.is_empty(), "It doesn’t say which program loads the others");
    loaders.iter().try_for_each(|image| list.program(image, false))?;
    let setups = setups(&actions)?;
    ensure!(!setups.is_empty(), "The machine has loaded nothing");
    setups.iter().try_for_each(|((path, hash), services)| list.setup(hash, path, services.as_ref(), &app.allowed_envs))
}

/// Setups by their path and hash, with the services that were started, or nothing for all of them.
type Setups<'a> = BTreeMap<(&'a str, &'a str), Option<BTreeSet<&'a str>>>;

/// All setups that the machine has started. Those that were replaced count too, because the log doesn't say whether a newer
/// start worked, and because a program could have kept something.
fn setups(actions: &[Action]) -> Result<Setups<'_>> {
    let mut setups = Setups::new();
    for Action { action, file, file_sha256, services, .. } in actions {
        match action.as_str() {
            // The first only gets everything ready, but that already runs what is in the file's own Dockerfiles.
            "compose_stage" | "compose_up" => {}
            // They stop or restart something, free space, or change the names and tokens in `allowed_envs`.
            "compose_manager_started"
            | "compose_down"
            | "docker_restart"
            | "docker_clean"
            | "docker_evict"
            | "env_override_set"
            | "env_override_unset" => continue,
            "dstack_agent_start" | "dstack_agent_stop" | "dstack_agent_restart" => continue,
            _ => bail!("The machine did something unknown, “{action}”"),
        }
        let (Some(path), Some(hash)) = (file, file_sha256) else { bail!("A start names no file") };
        let started = setups.entry((path, hash)).or_insert_with(|| Some(BTreeSet::new()));
        match started {
            Some(started) if !services.is_empty() => started.extend(services.iter().map(String::as_str)),
            _ => *started = None,
        }
    }
    Ok(setups)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::{self, NOW, assert_refused};

    /// What a real machine has signed, to change one thing at a time as if the processor had signed that.
    struct Real {
        state: State,
        own: State,
        actions: Value,
        app: String,
        statement: Vec<u8>,
        software: crate::list::Signed,
        setups: Vec<String>,
        change: fn(&mut Value),
    }

    impl Real {
        fn new() -> Self {
            let mut evidence = real::evidence("qwen3.8-27b");
            let statement = real::statement(&evidence);
            let machine = evidence.machines.swap_remove(0);
            let state = |proof: &Proof| {
                State::read(signed(proof, machine.intel_files.as_ref().unwrap(), NOW).unwrap(), &proof.log, &machine.app).unwrap()
            };
            let loaded = machine.loaded.as_ref().unwrap();
            let (state, own, actions) = (state(machine.intel.as_ref().unwrap()), state(&loaded.proof), loaded.actions.clone());
            Self { state, own, actions, app: machine.app, statement, software: evidence.software, setups: evidence.setups, change: |_| () }
        }

        fn judge(&self) -> Result<BTreeSet<Open>> {
            let list = self.software.changed(&self.setups, self.change)?;
            judge(&self.state, Some((&self.own, &self.actions)), &self.app, &self.statement, &list)?;
            Ok(list.open())
        }

        /// Puts new actions there, and has the processor sign them.
        fn act(&mut self, change: impl FnOnce(&mut Vec<Value>)) {
            change(self.actions.as_array_mut().unwrap());
            let mut sorted = self.actions.clone();
            sorted.sort_all_objects();
            self.own.report.report_data[..32].copy_from_slice(&sha256(sorted.to_string()));
        }
    }

    #[test]
    fn each_part_of_what_a_machine_signs_counts() {
        assert_eq!(Real::new().judge().unwrap(), [Open::Cards, Open::Built].into());
        let refused = |change: &dyn Fn(&mut Real), reason: &str| {
            let mut real = Real::new();
            change(&mut real);
            assert_refused(real.judge(), reason);
        };
        refused(&|real| real.state.report.report_data[0] ^= 1, "about another key");
        refused(&|real| real.state.report.report_data[32] ^= 1, "answers another question");
        refused(&|real| real.change = |list| list["keys"]["app_ids"]["inference"] = "00".into(), "the machine’s identity");
        refused(&|real| real.change = |list| list["keys"]["accepted_mr_kms"] = json!([]), "the server that gave the machine its key");
        for other in [json!({ "name": "kms", "id": "00" }), json!({ "name": "none", "id": KEY_SERVER }), json!("kms")] {
            refused(
                &|real| drop(real.state.notes.insert("key-provider".into(), hex::encode(other.to_string()))),
                "the server that gave the machine its key",
            );
        }
        refused(
            &|real| real.app = real.app.replacen("\"pre_launch_script\": \"", "\"pre_launch_script\": \"echo; ", 1),
            "the setup around the model’s programs",
        );
        refused(&|real| real.change = |list| list["os_images"] = json!({}), "the machine’s operating system");
        let starts: [fn(&mut TDReport10) -> &mut [u8; 48]; 4] =
            [|one| &mut one.mr_td, |one| &mut one.rt_mr0, |one| &mut one.rt_mr1, |one| &mut one.rt_mr2];
        for start in starts {
            refused(&|real| start(&mut real.state.report)[0] ^= 1, "the machine’s operating system");
            refused(&|real| start(&mut real.own.report)[0] ^= 1, "from another machine");
        }
        refused(&|real| drop(real.own.notes.insert("instance-id".into(), "00".into())), "from another machine");
        refused(&|real| real.own.report.report_data[63] ^= 1, "doesn’t match what was signed");
        refused(&|real| real.actions[0]["container"] = "other".into(), "doesn’t match what was signed");
        // The programs that the machine started with, and the one that loads the others.
        let withdraw = |list: &mut Value| {
            let versions = list["images"]["nearaidev/compose-manager-launcher"].as_object_mut().unwrap();
            versions.values_mut().for_each(|version| version["revoked_at"] = "2026-12-24T00:00:00Z".into());
        };
        refused(&|real| real.change = withdraw, "NEAR has withdrawn");
        refused(
            &|real| real.act(|actions| actions[0]["image"] = format!("nearaidev/compose-manager@sha256:{}", "0".repeat(64)).into()),
            "attestations/sha256:0000",
        );
        refused(
            &|real| real.act(|actions| actions.retain(|action| action["action"] != "compose_manager_started")),
            "which program loads the others",
        );
        refused(&|real| real.act(|actions| actions.truncate(1)), "has loaded nothing");
        refused(&|real| real.act(|actions| actions[1]["action"] = "compose_run".into()), "did something unknown, “compose_run”");
        refused(
            &|real| real.act(|actions| actions.last_mut().unwrap()["file"] = "prod/other.yaml".into()),
            "public list doesn’t have the setup “prod/other.yaml”",
        );
        // Every start counts, also one that was replaced later.
        for at in [1, 6] {
            let other = move |actions: &mut Vec<Value>| actions[at]["file_sha256"] = "0".repeat(64).into();
            refused(&|real| real.act(other), "commits?sha=main&path=prod/pack-small-models-7gpu.yaml");
        }
    }

    #[test]
    fn a_machine_has_to_say_what_it_loaded() {
        let real = Real::new();
        let list = real.software.changed(&real.setups, |_| ()).unwrap();
        assert_refused(judge(&real.state, None, &real.app, &real.statement, &list), "doesn’t say what it loaded");
    }

    #[test]
    fn the_machine_is_bound_to_its_setup_twice() {
        let evidence = real::evidence("qwen3.8-27b");
        let machine = &evidence.machines[0];
        let (proof, app) = (machine.intel.as_ref().unwrap(), &machine.app);
        let report = signed(proof, machine.intel_files.as_ref().unwrap(), NOW).unwrap();
        assert!(State::read(report, &proof.log, app).is_ok());
        assert_refused(State::read(report, &proof.log, &app.replacen("services", "service", 1)).map(drop), "runs another setup");
        for at in [0, 1, 32] {
            let mut other = report;
            other.mr_config_id[at] ^= 1;
            assert_refused(State::read(other, &proof.log, app).map(drop), "started with another setup");
        }
    }

    #[test]
    fn the_log_counts_until_the_machine_is_ready() {
        type Note<'a> = (u32, u32, &'a str, &'a str);
        let read = |entries: &[Note]| {
            let mut hash = [0; 48];
            for (_, kind, event, payload) in entries.iter().filter(|(register, ..)| *register == 3) {
                let entry = [&kind.to_le_bytes()[..], b":", event.as_bytes(), b":", &hex::decode(payload).unwrap()].concat();
                hash = Sha384::new().chain_update(hash).chain_update(Sha384::digest(entry)).finalize().into();
            }
            let log: Vec<Value> = entries.iter().map(|(imr, event_type, event, event_payload)| json!({ "imr": imr, "event_type": event_type, "event": event, "event_payload": event_payload })).collect();
            (Value::from(log), hash)
        };
        const KIND: u32 = 0x0800_0001;
        let notes = |entries: &[Note]| {
            let (log, hash) = read(entries);
            replay(&log, &hash)
        };
        let good: [Note; 4] = [(3, KIND, "app-id", "aa"), (0, 1, "a:b", "00"), (3, KIND, "system-ready", ""), (3, KIND, "app-id", "bb")];
        // What the machine's programs write later doesn't count, and other registers aren't about this.
        assert_eq!(notes(&good).unwrap(), [("app-id".to_owned(), "aa".to_owned())].into());
        let (log, mut hash) = read(&good);
        assert!(replay(&Value::String(log.to_string()), &hash).is_ok());
        hash[0] ^= 1;
        assert_refused(replay(&log, &hash), "isn’t the one that was signed");
        assert_refused(notes(&good[..1]), "isn’t the one that was signed");
        assert_refused(notes(&[good[0], good[3], good[2]]), "says something twice");
        assert_refused(notes(&[(3, 1, "app-id", "aa"), good[2]]), "unknown entry");
        assert_refused(notes(&[(3, KIND, "app-id:aa", ""), good[2]]), "unknown entry");
    }

    /// Intel's list from August 2026 knows a security update that this machine doesn't have.
    #[test]
    fn a_processor_without_an_update_is_refused() {
        let mut machine = real::evidence("qwen3.8-27b").machines.swap_remove(0);
        let (files, proof) = (machine.intel_files.as_mut().unwrap(), machine.intel.as_ref().unwrap());
        #[derive(Deserialize)]
        struct Newer {
            tcb_info: String,
            tcb_info_signature: Vec<u8>,
            qe_identity: String,
            qe_identity_signature: Vec<u8>,
        }
        let newer: Newer = serde_json::from_str(include_str!("../tests/evidence/intel-list-22.json")).unwrap();
        (files.tcb_info, files.tcb_info_signature) = (newer.tcb_info, newer.tcb_info_signature);
        (files.qe_identity, files.qe_identity_signature) = (newer.qe_identity, newer.qe_identity_signature);
        assert_refused(signed(proof, files, NOW + 2 * crate::HOUR), "The processor’s protection is OutOfDate");
    }

    #[test]
    fn intel_s_lists_have_to_be_new() {
        let list = |number: u32| json!({ "issueDate": "2026-12-24T00:00:00Z", "tcbEvaluationDataNumber": number }).to_string();
        let issued = time("2026-12-24T00:00:00Z").unwrap();
        is_new(&list(20), issued + 7 * DAY).unwrap();
        is_new(&list(22), issued).unwrap();
        assert_refused(is_new(&list(20), issued + 7 * DAY + 1), "too old");
        assert_refused(is_new(&list(19), issued), "too old");
    }

    #[test]
    fn all_starts_of_a_setup_count_together() {
        let act = |action: &str, hash: &str, services: &[&str]| json!({ "action": action, "file": "a", "file_sha256": hash, "services": services });
        let actions = json!([
            act("compose_up", "1", &["x", "y"]),
            act("compose_stage", "2", &["x"]),
            act("compose_down", "3", &[]),
            act("compose_up", "1", &["z"]),
            act("compose_up", "4", &["x"]),
            act("compose_up", "4", &[]),
            act("compose_up", "4", &["y"]),
        ]);
        let actions: Vec<Action> = serde_json::from_value(actions).unwrap();
        let expected = [("1", Some(vec!["x", "y", "z"])), ("2", Some(vec!["x"])), ("4", None)];
        let expected: Setups =
            expected.into_iter().map(|(hash, services)| (("a", hash), services.map(|names| names.into_iter().collect()))).collect();
        assert_eq!(setups(&actions).unwrap(), expected);
        let actions: Vec<Action> = serde_json::from_value(json!([{ "action": "compose_up", "file": "a" }])).unwrap();
        assert_refused(setups(&actions), "names no file");
    }
}
