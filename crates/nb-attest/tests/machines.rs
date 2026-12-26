//! With what the router really collected on December 24, 2026, for three models.

use flate2::read::GzDecoder;
use nb_attest::{Hardware, Open, Problem, Question, Refusal, Verdict, check};
use serde_json::{Value, json};
use sha1::Sha1;
use sha2::Digest;
use std::collections::BTreeMap;
use std::io::Read;

/// When it was collected.
const NOW: u64 = 1_798_100_398;
const HOUR: u64 = 60 * 60;

struct Model {
    evidence: Value,
    question: Question,
}

fn read(name: &str) -> Value {
    let file = std::fs::File::open(format!("{}/tests/evidence/{name}.json.gz", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let mut text = String::new();
    GzDecoder::new(file).read_to_string(&mut text).unwrap();
    serde_json::from_str(&text).unwrap()
}

fn model(name: &str) -> Model {
    let evidence = read(name);
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    let question =
        Question { key: text(&evidence["machines"][0]["key"]), nonce: text(&evidence["nonces"][1]), now: NOW, found: BTreeMap::new() };
    Model { evidence, question }
}

impl Model {
    fn check(&self) -> Result<Verdict, Refusal> {
        check(&serde_json::to_vec(&self.evidence).unwrap(), &self.question)
    }
}

#[test]
fn real_machines_pass() {
    for (name, hardware, cards, card, system, open) in [
        ("qwen3.8-27b", Hardware::Intel, 8, "GH100", vec!["dstack-nvidia-0.5.12", "dstack-nvidia-0.5.15"], vec![Open::Cards, Open::Built]),
        ("kimi-k3.1-pro", Hardware::Amd, 16, "GB100", vec!["dstack-0.6.8"], vec![Open::KeyServer]),
        ("deepseek-v4.1-flash", Hardware::Amd, 16, "GB100", vec!["dstack-0.6.8"], vec![Open::KeyServer]),
    ] {
        let verdict = model(name).check().unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
        assert_eq!((verdict.hardware, verdict.machines, verdict.cards), (hardware, 2, cards), "{name}");
        assert_eq!(verdict.card_models.iter().map(String::as_str).collect::<Vec<_>>(), [card], "{name}");
        assert_eq!(verdict.systems.iter().map(String::as_str).collect::<Vec<_>>(), system, "{name}");
        assert_eq!(verdict.open.into_iter().collect::<Vec<_>>(), open, "{name}");
    }
}

#[test]
fn a_clock_may_be_a_little_off() {
    for name in ["qwen3.8-27b", "kimi-k3.1-pro"] {
        let mut model = model(name);
        for now in [NOW - 4 * 60, NOW + 4 * 60, NOW + 50 * 60] {
            model.question.now = now;
            model.check().unwrap_or_else(|refusal| panic!("{name}: {refusal}"));
        }
    }
}

/// Changes one character to another of the same sort.
fn nudged(text: &str) -> String {
    let at = text.len() / 2;
    let at = (at..text.len()).chain(0..at).find(|at| text.as_bytes()[*at].is_ascii_alphanumeric());
    let Some(at) = at else { return format!("{text}0") };
    let new = match text.as_bytes()[at] {
        b'0' => '1',
        b'1'..=b'9' => '0',
        b'a' => 'b',
        b'A' => 'B',
        b'b'..=b'z' => 'a',
        _ => 'A',
    };
    format!("{}{new}{}", &text[..at], &text[at + 1..])
}

/// Every single value in the evidence with its place, and a copy of the evidence where only this one is different.
fn changed(evidence: &Value) -> Vec<(String, Value)> {
    fn walk(value: &Value, place: &str, found: &mut Vec<(String, Value)>) {
        let mut inner = |key: &str, part: &Value, with: &dyn Fn(Value) -> Value| {
            let mut parts = Vec::new();
            walk(part, &format!("{place}{key}"), &mut parts);
            for (place, part) in parts {
                if !found.iter().any(|(known, _)| *known == place) {
                    found.push((place, with(part)));
                }
            }
        };
        match value {
            Value::Object(map) => {
                for (key, part) in map {
                    let shown = if key.starts_with("/vcek") || key.starts_with("GPU") { "*" } else { key };
                    inner(&format!(".{shown}"), part, &|part| {
                        let mut map = map.clone();
                        map.insert(key.clone(), part);
                        map.into()
                    });
                }
            }
            Value::Array(list) if !list.is_empty() && list.iter().all(Value::is_number) => {
                let mut list = list.clone();
                let middle = list.len() / 2;
                list[middle] = (list[middle].as_u64().unwrap() ^ 1).into();
                found.push((place.into(), list.into()));
            }
            Value::Array(list) => {
                for (at, part) in list.iter().enumerate() {
                    // The running hash that covers the machine's own notes has the number 3.
                    let shown = if part["imr"].is_number() && part["imr"] != 3 { "[start]" } else { "[]" };
                    inner(shown, part, &|part| {
                        let mut list = list.clone();
                        list[at] = part;
                        list.into()
                    });
                }
            }
            Value::String(text) => match serde_json::from_str::<Value>(text) {
                // Texts that are JSON themselves, apart from those that are signed as a whole.
                Ok(json) if json.is_object() || json.is_array() => inner("", &json, &|json| json.to_string().into()),
                _ => found.push((place.into(), nudged(text).into())),
            },
            Value::Number(number) => found.push((place.into(), (number.as_u64().unwrap() ^ 1).into())),
            Value::Bool(flag) => found.push((place.into(), (!flag).into())),
            Value::Null => {}
        }
    }
    let mut found = Vec::new();
    walk(evidence, "", &mut found);
    found
}

/// Parts of the evidence that don't count, because they are copies or because something better is used.
const NOT_USED: [&str; 14] = [
    ".model",
    // The rest of Sigstore's bundle. The log's signed promise says the same.
    ".software.signature.mediaType",
    ".software.signature.messageSignature.messageDigest.algorithm",
    ".software.signature.messageSignature.messageDigest.digest",
    ".software.signature.verificationMaterial.timestampVerificationData.rfc3161Timestamps[].signedTimestamp",
    ".software.signature.verificationMaterial.tlogEntries[].inclusionProof.checkpoint.envelope",
    ".software.signature.verificationMaterial.tlogEntries[].inclusionProof.hashes[]",
    ".software.signature.verificationMaterial.tlogEntries[].inclusionProof.logIndex",
    ".software.signature.verificationMaterial.tlogEntries[].inclusionProof.rootHash",
    ".software.signature.verificationMaterial.tlogEntries[].inclusionProof.treeSize",
    ".software.signature.verificationMaterial.tlogEntries[].kindVersion.kind",
    ".software.signature.verificationMaterial.tlogEntries[].kindVersion.version",
    ".software.signature.verificationMaterial.tlogEntries[].logId.keyId",
    // The settings that the machine was started with, which nobody signs. They stand at the end of AMD's proof.
    ".machines[].dstack",
];
/// Intel's proof carries its own copy of the certificates. The ones that Intel delivers are used, up to a key that is in
/// here. And the log's entries from the start are covered by hashes that are compared with NEAR's list.
const NOT_USED_ON_INTEL: [&str; 5] = [".digest", "[start]", ".quote", "Files.", "_issuer_chain"];

/// Calls `check` with every item, on all of the processor's cores: hundreds of whole proofs take a while.
fn on_all_cores<T: Send + Sync>(items: &[T], check: impl Fn(&T) + Sync) {
    let cores = std::thread::available_parallelism().map_or(1, |cores| cores.get());
    std::thread::scope(|threads| {
        for first in 0..cores {
            let check = &check;
            threads.spawn(move || items.iter().skip(first).step_by(cores).for_each(check));
        }
    });
}

/// Whatever is changed in the evidence, it doesn't pass anymore, apart from the parts above.
#[test]
fn every_part_counts() {
    for name in ["qwen3.8-27b", "kimi-k3.1-pro"] {
        let mut model = model(name);
        if name.starts_with("qwen") {
            // Only the first of two, to be done sooner. Both of AMD's have files of their own in one place.
            model.evidence["machines"].as_array_mut().unwrap().truncate(1);
        }
        let changed = changed(&model.evidence);
        assert!(changed.len() > 40, "{name}: only {} parts", changed.len());
        on_all_cores(&changed, |(place, evidence)| {
            let intel = place.starts_with(".machines[].intel") || place.starts_with(".machines[].loaded");
            let not_used = NOT_USED.contains(&place.as_str()) || intel && NOT_USED_ON_INTEL.iter().any(|part| place.contains(part));
            let refused = || check(&serde_json::to_vec(evidence).unwrap(), &model.question).is_err();
            assert!(not_used || refused(), "{name}: {place} doesn’t count");
        });
    }
}

/// The signed part of a processor's proof counts to the last byte.
#[test]
fn every_byte_of_the_processors_statement_counts() {
    // Intel: from the header to the end of what the processor's own keys signed, without the two fields for lengths. AMD: the
    // report and the hash of the setup.
    for (name, place, start, end, skipped) in
        [("qwen3.8-27b", "/machines/0/intel/quote", 0, 1252, 632..636), ("kimi-k3.1-pro", "/machines/0/dstack", 0, 1188, 0..0)]
    {
        let mut model = model(name);
        model.evidence["machines"].as_array_mut().unwrap().truncate(1);
        let proof = model.evidence.pointer(place).unwrap().as_str().unwrap();
        model.check().unwrap();
        let bytes: Vec<usize> = (start..end).step_by(7).filter(|byte| !skipped.contains(byte)).collect();
        on_all_cores(&bytes, |byte| {
            let mut changed = proof.to_owned().into_bytes();
            changed[2 * byte] = if changed[2 * byte] == b'0' { b'1' } else { b'0' };
            let mut evidence = model.evidence.clone();
            *evidence.pointer_mut(place).unwrap() = String::from_utf8(changed).unwrap().into();
            assert!(check(&serde_json::to_vec(&evidence).unwrap(), &model.question).is_err(), "{name}: byte {byte} doesn’t count");
        });
    }
}

#[test]
fn a_real_proof_for_something_else_is_refused() {
    let refused = |name: &str, change: &dyn Fn(&mut Model), kind: Problem, reason: &str| {
        let mut model = model(name);
        change(&mut model);
        let refusal = model.check().expect_err(reason);
        assert!(refusal.kind == kind && refusal.reason.contains(reason), "{refusal:?} instead of {reason}");
    };
    use Problem::Unproven;
    for name in ["qwen3.8-27b", "kimi-k3.1-pro"] {
        refused(name, &|model| model.question.nonce = "0".repeat(64), Unproven, "doesn’t answer this device");
        refused(name, &|model| model.question.key = "0".repeat(64), Unproven, "shows another key");
        // The router can't put this device's number into an older proof.
        refused(
            name,
            &|model| model.evidence["nonces"].as_array_mut().unwrap().push("0".repeat(64).into()),
            Unproven,
            "answers another question",
        );
        // Nor split the same digits in another way.
        refused(name, &|model| model.evidence["nonces"] = json!([model.question.nonce, ""]), Unproven, "doesn’t answer this device");
        refused(name, &|model| model.evidence["machines"] = json!([]), Unproven, "has no machine");
        refused(name, &|model| model.question.now += 2 * HOUR, Unproven, "too old or from the future");
        refused(name, &|model| model.question.now -= HOUR, Unproven, "the future");
        // The cards of another machine or an older verdict.
        refused(name, &|model| model.evidence["machines"][0]["nvidia"]["cards"] = json!({}), Unproven, "about other cards");
    }
    // Another machine's real proof, which the router calls a machine with this app's key.
    for (name, other) in [("qwen3.8-27b", "kimi-k3.1-pro"), ("kimi-k3.1-pro", "deepseek-v4.1-flash")] {
        let other = model(other).question.key;
        let relabel = |model: &mut Model| {
            model.question.key.clone_from(&other);
            for machine in model.evidence["machines"].as_array_mut().unwrap() {
                machine["key"] = other.clone().into();
            }
        };
        refused(name, &relabel, Unproven, "about another key");
    }
    let mut other = model("kimi-k3.1-pro").evidence["machines"][0].clone();
    other["key"] = model("qwen3.8-27b").question.key.into();
    refused("qwen3.8-27b", &|model| model.evidence["machines"][1] = other.clone(), Unproven, "of different kinds");
    let other = model("deepseek-v4.1-flash").evidence["machines"][0].clone();
    refused("kimi-k3.1-pro", &|model| model.evidence["machines"][1]["dstack"] = other["dstack"].clone(), Unproven, "is missing");
    refused(
        "kimi-k3.1-pro",
        &|model| model.evidence["machines"][1]["nvidia"] = other["nvidia"].clone(),
        Unproven,
        "answers another question",
    );
    refused("kimi-k3.1-pro", &|model| model.evidence["machines"][1]["app"] = other["app"].clone(), Unproven, "runs another setup");
    let swap = |model: &mut Model, part: &str| {
        let (one, two) = (model.evidence["machines"][0][part].clone(), model.evidence["machines"][1][part].clone());
        (model.evidence["machines"][0][part], model.evidence["machines"][1][part]) = (two, one);
    };
    // Each machine and each card counts once, whatever the router says.
    for name in ["qwen3.8-27b", "kimi-k3.1-pro"] {
        refused(name, &|model| model.evidence["machines"][1] = model.evidence["machines"][0].clone(), Unproven, "the same machine twice");
        refused(
            name,
            &|model| model.evidence["machines"][1]["nvidia"] = model.evidence["machines"][0]["nvidia"].clone(),
            Unproven,
            "the same graphics card",
        );
    }
    refused("qwen3.8-27b", &|model| swap(model, "loaded"), Unproven, "");
    refused("qwen3.8-27b", &|model| swap(model, "app"), Unproven, "runs another setup");
    refused(
        "qwen3.8-27b",
        &|model| drop(model.evidence["machines"][0].as_object_mut().unwrap().remove("loaded")),
        Unproven,
        "doesn’t say what it loaded",
    );
    // The proof of the setup in the place of the proof of the key, and the other way round.
    refused(
        "qwen3.8-27b",
        &|model| {
            let loaded = model.evidence["machines"][0]["loaded"].clone();
            model.evidence["machines"][0]["intel"] = json!({ "quote": loaded["quote"], "log": loaded["log"] });
        },
        Unproven,
        "about another key",
    );
    refused(
        "qwen3.8-27b",
        &|model| model.evidence["machines"][0]["loaded"]["quote"] = model.evidence["machines"][0]["intel"]["quote"].clone(),
        Unproven,
        "doesn’t match what was signed",
    );
}

/// What GitHub answers when each of these setups was a change of its own in NEAR's code.
fn github(address: &str, setups: &[String]) -> String {
    let change = |text: &str| -> &String { &setups[text.parse::<usize>().unwrap()] };
    if let Some(file) = address.strip_prefix("https://raw.githubusercontent.com/nearai/cvm-compose-files/") {
        return change(file.split_once("/prod/").unwrap().0).clone();
    }
    let path = address.strip_prefix("https://api.github.com/").unwrap();
    if let Some(digest) = path.strip_prefix("orgs/nearai/attestations/") {
        assert_eq!(digest, "sha256:2652c0481ca941da27dc9dea3557a6e671474dd627e78b0a26594b71b84242a2");
        return format!(r#"{{ "attestations": [{{ "bundle": {} }}] }}"#, include_str!("evidence/receipt-vllm.json"));
    }
    let path = path.strip_prefix("repos/nearai/cvm-compose-files/").unwrap();
    if path.starts_with("commits?sha=main&path=prod") {
        return Value::from_iter((0..setups.len()).map(|change| json!({ "sha": change.to_string() }))).to_string();
    }
    let text = change(path.strip_prefix("git/trees/").unwrap().strip_suffix(":prod").unwrap());
    json!({ "tree": [{ "path": "a.yaml", "sha": hex::encode(Sha1::digest(format!("blob {}\0{text}", text.len()))) }] }).to_string()
}

/// NEAR started this software before it was on a list that counted. The list here is the one from the day before.
#[test]
fn software_that_is_newer_than_the_list_has_to_be_in_near_s_public_code() {
    let mut model = model("qwen3.8-27b");
    model.evidence["software"] = read("older-list");
    let setups: Vec<String> = model.evidence["setups"].as_array().unwrap().iter().map(|text| text.as_str().unwrap().to_owned()).collect();
    let ask = |model: &mut Model, answer: &dyn Fn(&str) -> Option<String>| loop {
        match model.check() {
            Err(Refusal { kind, wanted: Some(address), .. }) => {
                assert_eq!(kind, Problem::Unlisted);
                let answer = answer(&address);
                assert!(model.question.found.insert(address, answer).is_none(), "asked twice");
            }
            done => return done,
        }
    };
    // The first machine also has a new number of graphics cards. NEAR has to sign that, because it isn't in its code.
    let refusal = ask(&mut model, &|address| Some(github(address, &setups))).unwrap_err();
    assert!(refusal.reason.contains("the machine’s operating system"), "{refusal}");
    model.evidence["machines"].as_array_mut().unwrap().remove(0);
    let verdict = ask(&mut model, &|address| Some(github(address, &setups))).unwrap();
    assert!(verdict.open.contains(&Open::New) && !model.question.found.is_empty());
    // What the router sends proves nothing here. The text has to be in NEAR's code, where this device sees it.
    model.question.found.clear();
    let refusal = ask(&mut model, &|address| (!address.contains("raw.")).then(|| github(address, &setups))).unwrap_err();
    assert!(refusal.reason.contains("public list doesn’t have the setup"), "{refusal}");
}

#[test]
fn nothing_else_than_evidence_is_read() {
    let question = model("kimi-k3.1-pro").question;
    for text in ["", "{}", "null", "[]", r#"{"nonces":[],"machines":[],"software":{"list":"{}","signature":"{}"}}"#] {
        assert_eq!(check(text.as_bytes(), &question).unwrap_err().kind, Problem::Unproven, "{text}");
    }
    assert!(check(&vec![b' '; (16 << 20) + 1], &question).unwrap_err().reason.contains("too long"));
}
