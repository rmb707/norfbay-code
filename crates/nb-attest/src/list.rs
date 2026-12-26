//! NEAR's public list of the software that may run on its machines: https://github.com/nearai/golden-measurements.
//! NEAR publishes a new one about once a day. Its signature comes from Sigstore: a public log has written down that NEAR's
//! own workflow on GitHub made this list, so NEAR can't show one customer another list than everyone else.

use crate::compose::{self, Image, Programs};
use crate::public::{Place, Public};
use crate::sigstore::Material;
use crate::{CLOCK, DAY, Open, Problem, Refusal, sha256, time, unlisted};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Deserializer, de::Error};
use serde_json::json;
use sha1::{Digest, Sha1};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// The workflow that signs NEAR's list.
const SIGNER: &str = "https://github.com/nearai/golden-measurements/.github/workflows/publish.yml@refs/heads/main";
/// How old a receipt may be for a program that isn't on the list. NEAR's list has everything older that it wants to have.
const RECEIPT_LASTS: u64 = 30 * DAY;
/// How long a list counts without a look at whether NEAR has a newer one, which may withdraw something.
const LIST_LASTS: u64 = 3 * DAY;
/// NEAR's own programs. It publishes their code, so each needs a receipt that says from which code it was built.
const OWN: &str = "nearaidev/";

/// The list exactly as it was signed, and its Sigstore bundle.
#[derive(Deserialize)]
pub struct Signed {
    list: String,
    signature: String,
}

#[derive(Deserialize)]
pub struct List {
    schema_version: u32,
    environment: String,
    #[serde(deserialize_with = "seconds")]
    pub published_at: u64,
    keys: Keys,
    os_images: BTreeMap<String, System>,
    /// The programs: hashes by name.
    images: BTreeMap<String, BTreeMap<String, Program>>,
    /// The setups of models by their hash.
    compose_files: BTreeMap<String, Setup>,
    #[serde(skip)]
    now: u64,
    /// The texts of setups by their hash, from anyone.
    #[serde(skip)]
    texts: BTreeMap<String, String>,
    #[serde(skip)]
    public: Public,
    /// What came up on the way that the customer should know.
    #[serde(skip)]
    open: RefCell<BTreeSet<Open>>,
}

#[derive(Deserialize)]
struct Keys {
    app_ids: BTreeMap<String, String>,
    accepted_mr_kms: BTreeSet<String>,
}

#[derive(Deserialize)]
struct System {
    #[serde(flatten)]
    window: Window,
    id: String,
    kind: String,
    shapes: Vec<Shape>,
}

/// What a processor measures when it starts this system. It depends on the size of the machine.
#[derive(Deserialize)]
struct Shape {
    #[serde(default, deserialize_with = "maybe_seconds")]
    valid_from: Option<u64>,
    /// Intel
    mrtd: Option<String>,
    rtmr0: Option<String>,
    rtmr1: Option<String>,
    rtmr2: Option<String>,
    /// AMD
    measurement: Option<String>,
}

#[derive(Deserialize)]
struct Program {
    #[serde(flatten)]
    window: Window,
    /// Where NEAR's own programs are built.
    repo: Option<String>,
    workflow: Option<String>,
}

#[derive(Deserialize)]
struct Setup {
    #[serde(flatten)]
    window: Window,
    path: String,
}

#[derive(Deserialize)]
struct Window {
    #[serde(deserialize_with = "seconds")]
    valid_from: u64,
    #[serde(default, deserialize_with = "maybe_seconds")]
    revoked_at: Option<u64>,
}

fn seconds<'de, D: Deserializer<'de>>(input: D) -> Result<u64, D::Error> {
    time(&String::deserialize(input)?).map_err(D::Error::custom)
}

fn maybe_seconds<'de, D: Deserializer<'de>>(input: D) -> Result<Option<u64>, D::Error> {
    Option::<String>::deserialize(input)?.map(|text| time(&text).map_err(D::Error::custom)).transpose()
}

/// Checks NEAR's list. `texts` are setups that came with the evidence, and `public` is what this device looked up itself.
pub fn open(signed: &Signed, texts: Vec<String>, public: Public, now: u64) -> Result<List> {
    check_signature(signed, SIGNER).context("The signature of NEAR’s list of approved software doesn’t hold")?;
    let list: List = serde_json::from_str(&signed.list).context("NEAR’s list of approved software can’t be read")?;
    let list = list.at(texts, public, now)?;
    let newest = now <= list.published_at + LIST_LASTS || list.public.is_newest_list(&hex::encode(sha256(&signed.list)), now)?;
    ensure!(newest, "NEAR’s list of approved software is too old");
    Ok(list)
}

fn check_signature(Signed { list, signature }: &Signed, signer: &str) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Bundle {
        verification_material: Material,
        message_signature: Message,
    }
    #[derive(Deserialize)]
    struct Message {
        signature: String,
    }

    let Bundle { verification_material: material, message_signature: message } = serde_json::from_str(signature)?;
    let vouched = material.check("hashedrekord")?;
    ensure!(vouched.signer == signer, "Someone else signed it");
    let (data, noted) = (&vouched.note["data"], &vouched.note["signature"]);
    ensure!(
        data["hash"] == json!({ "algorithm": "sha256", "value": hex::encode(sha256(list)) }),
        "The public log’s note is about another list"
    );
    vouched.signed(list.as_bytes(), &message.signature, [&noted["content"], &noted["publicKey"]["content"]])
}

impl List {
    fn at(mut self, texts: Vec<String>, public: Public, now: u64) -> Result<Self> {
        ensure!(self.schema_version == 1 && self.environment == "prod", "NEAR’s list of approved software is of another kind");
        ensure!(self.published_at <= now + CLOCK, "NEAR’s list of approved software is from the future, or this device’s clock is wrong");
        self.now = now;
        self.texts = texts.into_iter().map(|text| (hex::encode(sha256(&text)), text)).collect();
        self.public = public;
        Ok(self)
    }

    /// What the customer should know about the software that was checked.
    pub fn open(&self) -> BTreeSet<Open> {
        self.open.borrow().clone()
    }

    pub fn note(&self, open: Open) {
        self.open.borrow_mut().insert(open);
    }

    /// Whether an entry counts. NEAR's new entries only count after four hours, so that others can object. They are signed
    /// and public until then, but newer than NEAR would like.
    fn counts(&self, window: &Window, what: &str) -> Result<()> {
        ensure!(
            window.revoked_at.is_none_or(|end| self.now < end),
            Refusal { kind: Problem::Unlisted, reason: format!("NEAR has withdrawn {what}"), wanted: None }
        );
        if window.valid_from > self.now + CLOCK {
            self.note(Open::New);
        }
        Ok(())
    }

    /// The name under which NEAR's key server knows the machines of models.
    pub fn app_id(&self) -> Result<&str> {
        self.keys.app_ids.get("inference").map(String::as_str).context("NEAR’s list names no machines for models")
    }

    pub fn has_key_server(&self, id: &str) -> bool {
        self.keys.accepted_mr_kms.contains(id)
    }

    fn system<'a>(&'a self, systems: impl Iterator<Item = &'a System>, fits: impl Fn(&Shape) -> bool) -> Result<String> {
        let what = "the machine’s operating system";
        let mut found = systems
            .filter(|system| system.kind == "inference")
            .filter_map(|system| Some((system, system.shapes.iter().find(|shape| fits(shape))?)));
        let (system, shape) = found.next().ok_or_else(|| unlisted(what))?;
        let Window { valid_from, revoked_at } = system.window;
        self.counts(&Window { valid_from: shape.valid_from.map_or(valid_from, |from| from.max(valid_from)), revoked_at }, what)?;
        Ok(system.id.trim_start_matches("os:").to_owned())
    }

    /// The operating system with this hash, if the processor measured what the list says it should.
    pub fn intel_system(&self, hash: &str, measured: [String; 4]) -> Result<String> {
        self.system(self.os_images.get(hash).into_iter(), |shape| {
            let Shape { mrtd: Some(a), rtmr0: Some(b), rtmr1: Some(c), rtmr2: Some(d), .. } = shape else { return false };
            [a, b, c, d] == measured.each_ref()
        })
    }

    pub fn amd_system(&self, measured: &str) -> Result<String> {
        self.system(self.os_images.values(), |shape| shape.measurement.as_deref() == Some(measured))
    }

    /// A program that runs on the machine. `public` says that it belongs to a setup which this device found in NEAR's public
    /// code. Programs of others only need their hash there, as on NEAR's list.
    pub fn program(&self, image: &Image, public: bool) -> Result<()> {
        let what = format!("this version of the program “{}”", image.name);
        let versions = self.images.get(&image.name);
        if let Some(program) = versions.and_then(|versions| versions.get(&image.digest)) {
            return self.counts(&program.window, &what);
        }
        if !image.name.starts_with(OWN) {
            return if public { Ok(()) } else { Err(unlisted(what)) };
        }
        let receipts = self.public.receipts(&image.digest)?;
        let receipt = receipts.iter().find(|receipt| receipt.is_for(image)).ok_or_else(|| unlisted(&what))?;
        ensure!(receipt.built_at + RECEIPT_LASTS >= self.now, unlisted(what));
        // It has to come from the same public code as the versions on the list.
        let known = versions.into_iter().flat_map(BTreeMap::values).any(|program| {
            let (Some(repo), Some((_, branch))) = (&program.repo, program.workflow.as_ref().and_then(|workflow| workflow.rsplit_once('@')))
            else {
                return false;
            };
            let workflow = receipt
                .builder
                .strip_prefix(repo.as_str())
                .and_then(|rest| rest.strip_prefix("/.github/workflows/"))
                .and_then(|rest| rest.split_once('@'));
            workflow.is_some_and(|(file, at)| !file.contains('/') && at == branch)
        });
        ensure!(known, "Someone else than NEAR built the program “{}”", image.name);
        self.note(Open::New);
        Ok(())
    }

    /// A setup that a machine has loaded, by the hash that it signed. `started` are the parts of it that it started, or
    /// nothing for all.
    pub fn setup(&self, hash: &str, path: &str, started: Option<&BTreeSet<&str>>, allowed_envs: &BTreeSet<String>) -> Result<()> {
        let what = format!("the setup “{path}”");
        let public = || self.public.setup(hash, Place::Path(path))?.ok_or_else(|| unlisted(&what));
        let listed = self.compose_files.get(hash);
        let text = if let Some(setup) = listed {
            ensure!(setup.path == path, unlisted(&what));
            self.counts(&setup.window, &what)?;
            self.texts.get(hash).map_or_else(public, |text| Ok(text))?
        } else {
            self.note(Open::New);
            public()?
        };
        let Programs { images, built } = compose::programs(text, allowed_envs, compose::Parts::Started(started))?;
        if built {
            self.note(Open::Built);
        }
        images.iter().try_for_each(|image| self.program(image, listed.is_none()))
    }

    /// The setup that an AMD machine started with. NEAR's tool drops the empty line at the end, and one program may already
    /// have a newer version than in the listed file, as long as the list has that version too.
    pub fn setup_text(&self, text: &str, allowed_envs: &BTreeSet<String>) -> Result<()> {
        let what = "the model’s setup";
        let Programs { images, .. } = compose::programs(text, allowed_envs, compose::Parts::AllFixed)?;
        let text = format!("{}\n", text.trim_end_matches('\n'));
        let entry = |text: &str| self.compose_files.get(&hex::encode(sha256(text)));
        let with_other_version = |image: &Image| {
            let versions = self.images.get(&image.name).filter(|versions| versions.contains_key(&image.digest));
            versions.into_iter().flatten().any(|(digest, _)| {
                entry(&text.replace(&image.digest, digest)).is_some_and(|setup| self.counts(&setup.window, what).is_ok())
            })
        };
        let public = if let Some(setup) = entry(&text) {
            self.counts(&setup.window, what)?;
            false
        } else if images.iter().any(with_other_version) {
            false
        } else {
            let hash = hex::encode(sha256(&text));
            let blob = hex::encode(Sha1::digest(format!("blob {}\0{text}", text.len())));
            ensure!(self.public.setup(&hash, Place::Blob(&blob))?.is_some(), unlisted(what));
            self.note(Open::New);
            true
        };
        images.iter().try_for_each(|image| self.program(image, public))
    }
}

#[cfg(test)]
impl Signed {
    /// The list with a change, as if NEAR had signed it.
    pub fn changed(&self, texts: &[String], change: impl FnOnce(&mut serde_json::Value)) -> Result<List> {
        let mut list = serde_json::from_str(&self.list).unwrap();
        change(&mut list);
        serde_json::from_value::<List>(list).unwrap().at(texts.to_vec(), Public::default(), crate::real::NOW)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::{self, assert_refused};
    use serde_json::Value;

    const OLD: &str = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
    const NEW: &str = "sha256:2222222222222222222222222222222222222222222222222222222222222222";
    const GONE: &str = "sha256:3333333333333333333333333333333333333333333333333333333333333333";
    const OTHER: &str = "sha256:4444444444444444444444444444444444444444444444444444444444444444";
    /// 2026-12-24, noon UTC.
    const NOW: u64 = 1_798_113_600;

    /// A list like NEAR's, on which one part can be changed.
    fn list(change: impl FnOnce(&mut Value)) -> List {
        let setup = |image: &str| hex::encode(sha256(setup_text(image)));
        let mut list = json!({
            "schema_version": 1, "environment": "prod", "published_at": "2026-12-23T22:10:15Z",
            "keys": { "app_ids": { "inference": "a1", "cloud_api": "a2" }, "accepted_mr_kms": ["k1", "k2"] },
            "os_images": {
                "h1": { "id": "os:one", "kind": "inference", "valid_from": "2026-12-01T00:00:00Z", "shapes": [{ "mrtd": "1", "rtmr0": "2", "rtmr1": "3", "rtmr2": "4" }] },
                "h2": { "id": "os:two", "kind": "cloud_api", "valid_from": "2026-12-01T00:00:00Z", "shapes": [{ "mrtd": "5", "rtmr0": "6", "rtmr1": "7", "rtmr2": "8" }] },
                "h3": { "id": "os:three", "kind": "inference", "valid_from": "2026-12-01T00:00:00Z", "shapes": [{ "measurement": "9" }] },
            },
            "images": {
                "nearaidev/vllm": {
                    OLD: { "valid_from": "2026-12-01T00:00:00Z" },
                    NEW: { "valid_from": "2026-12-01T00:00:00Z" },
                    GONE: { "valid_from": "2026-12-01T00:00:00Z", "revoked_at": "2026-12-24T11:59:59Z" },
                },
                "other": { OLD: { "valid_from": "2026-12-01T00:00:00Z" } },
            },
            "compose_files": { setup(OLD): { "path": "prod/a.yaml", "valid_from": "2026-12-01T00:00:00Z" } },
        });
        change(&mut list);
        serde_json::from_value::<List>(list).unwrap().at(vec![setup_text(OLD)], Public::default(), NOW).unwrap()
    }

    fn setup_text(image: &str) -> String {
        format!("services: {{ a: {{ image: nearaidev/vllm@{image} }}, b: {{ image: other@{OLD} }} }}\n")
    }

    fn image(name: &str, digest: &str) -> Image {
        Image { name: name.into(), digest: digest.into() }
    }

    #[test]
    fn only_systems_for_models_count() {
        let intel = |hash: &str, measured: &str| list(|_| ()).intel_system(hash, std::array::from_fn(|at| measured[at..=at].to_owned()));
        assert_eq!(intel("h1", "1234").unwrap(), "one");
        for (hash, measured) in [("h1", "1235"), ("h1", "5678"), ("h2", "5678"), ("h3", "9999"), ("h4", "1234")] {
            assert!(intel(hash, measured).is_err(), "{hash} {measured}");
        }
        assert_eq!(list(|_| ()).amd_system("9").unwrap(), "three");
        assert!(list(|_| ()).amd_system("1").is_err());
        assert!(list(|list| list["os_images"]["h3"]["revoked_at"] = "2026-12-24T00:00:00Z".into()).amd_system("9").is_err());
        assert!(list(|list| list["os_images"]["h3"]["kind"] = "cloud_api".into()).amd_system("9").is_err());
        // It is on the list, but would only count later.
        for later in ["/os_images/h3/valid_from", "/os_images/h3/shapes/0/valid_from"] {
            let list = list(|list| {
                list["os_images"]["h3"]["shapes"][0]["valid_from"] = "2026-12-01T00:00:00Z".into();
                *list.pointer_mut(later).unwrap() = "2026-12-25T00:00:00Z".into();
            });
            assert_eq!((list.amd_system("9").unwrap().as_str(), list.open()), ("three", [Open::New].into()));
        }
    }

    #[test]
    fn programs_count_until_they_are_withdrawn() {
        let known = |name: &str, digest: &str| list(|_| ()).program(&image(name, digest), false);
        known("nearaidev/vllm", OLD).unwrap();
        known("nearaidev/vllm", NEW).unwrap();
        assert_refused(known("nearaidev/vllm", GONE), "NEAR has withdrawn");
        assert_refused(known("other", NEW), "public list doesn’t have");
        assert_refused(known("nearaidev/sglang", OLD), &format!("attestations/{OLD}"));
        // A program of others only needs its hash in a public setup. One of NEAR's needs a receipt there too.
        let public = |name: &str, digest: &str| list(|_| ()).program(&image(name, digest), true);
        public("other", NEW).unwrap();
        assert_refused(public("nearaidev/vllm", GONE), "NEAR has withdrawn");
        assert_refused(public("nearaidev/vllm", OTHER), &format!("attestations/{OTHER}"));
        // GitHub has no receipt for it.
        let mut list = list(|_| ());
        list.public.0.insert(format!("https://api.github.com/orgs/nearai/attestations/{OTHER}"), None);
        assert_refused(
            list.program(&image("nearaidev/vllm", OTHER), true),
            "public list doesn’t have this version of the program “nearaidev/vllm”",
        );
    }

    #[test]
    fn what_is_listed_but_does_not_count_yet_is_new() {
        let open = |time: &str| {
            let list = list(|list| list["images"]["other"][OLD]["valid_from"] = time.into());
            list.program(&image("other", OLD), false).unwrap();
            list.open().into_iter().collect::<Vec<_>>()
        };
        assert_eq!((open("2026-12-24T12:05:00Z"), open("2026-12-24T12:05:01Z")), (vec![], vec![Open::New]));
    }

    #[test]
    fn a_receipt_only_counts_for_near_s_own_workflow_and_for_a_month() {
        const PROXY: &str = "sha256:da494a7dc83f9e686d1f0d5b3d4fdf493d58e4a9bc8d7a442c74d3635c273a90";
        let answer = format!(r#"{{ "attestations": [{{ "bundle": {} }}] }}"#, include_str!("../tests/evidence/receipt.json"));
        let evidence = real::evidence("kimi-k3.1-pro");
        let list = |change: &dyn Fn(&mut Value)| -> Result<List> {
            let mut list = evidence.software.changed(&[], |list| {
                let versions = list["images"]["nearaidev/vllm-proxy-rs"].as_object_mut().unwrap();
                versions.remove(PROXY).unwrap();
                versions.values_mut().for_each(change);
            })?;
            list.public.0.insert(format!("https://api.github.com/orgs/nearai/attestations/{PROXY}"), Some(answer.clone()));
            Ok(list)
        };
        let program = |change: &dyn Fn(&mut Value)| {
            let list = list(change)?;
            list.program(&image("nearaidev/vllm-proxy-rs", PROXY), false).map(|()| list.open())
        };
        assert_eq!(program(&|_| ()).unwrap(), [Open::New].into());
        for (part, value) in [
            ("repo", json!("https://github.com/nearai/inference")),
            ("repo", json!("https://github.com/evil/inference-proxy")),
            ("repo", Value::Null),
            ("workflow", json!(".github/workflows/build.yml@refs/heads/test")),
            ("workflow", Value::Null),
        ] {
            assert_refused(program(&|version| version[part] = value.clone()), "Someone else than NEAR built");
        }
        let mut late = list(&|_| ()).unwrap();
        late.now += RECEIPT_LASTS;
        assert_refused(late.program(&image("nearaidev/vllm-proxy-rs", PROXY), false), "public list doesn’t have");
    }

    #[test]
    fn a_list_only_counts_for_real_machines() {
        let evidence = real::evidence("kimi-k3.1-pro");
        let with = |name: &str, value: Value| evidence.software.changed(&[], |list| list[name] = value.clone());
        assert!(with("schema_version", json!(1)).is_ok());
        assert_refused(with("schema_version", json!(2)), "of another kind");
        assert_refused(with("environment", json!("staging")), "of another kind");
        assert_refused(with("published_at", json!("2026-12-24T08:25:01Z")), "clock is wrong");
    }

    #[test]
    fn a_list_has_to_be_the_newest_after_three_days() {
        let signed = real::evidence("kimi-k3.1-pro").software;
        // It is from December 23, 22:10:15 UTC.
        let last = time("2026-12-26T22:10:15Z").unwrap();
        open(&signed, vec![], Public::default(), last).unwrap();
        let asked = open(&signed, vec![], Public::default(), last + 1).err().unwrap().downcast::<Refusal>().unwrap().wanted.unwrap();
        let answer = |hash: &str| json!([{ "tag_name": "prod-1", "published_at": "2026-12-23T22:10:33Z", "assets": [{ "name": "golden-measurements.json", "digest": format!("sha256:{hash}") }] }]);
        let with = |answer: Option<String>| open(&signed, vec![], Public([(asked.clone(), answer)].into()), last + 30 * DAY);
        with(Some(answer(&hex::encode(sha256(&signed.list))).to_string())).unwrap();
        assert_refused(with(Some(answer(&"0".repeat(64)).to_string())), "too old");
        assert_refused(with(None), "too old");
    }

    #[test]
    fn only_near_s_own_workflow_can_sign_a_list() {
        let signed = real::evidence("kimi-k3.1-pro").software;
        check_signature(&signed, SIGNER).unwrap();
        assert_refused(check_signature(&signed, &SIGNER.replace("publish", "test")), "Someone else signed it");
        let other = Signed { list: signed.list.replace("prod", "test"), signature: signed.signature.clone() };
        assert_refused(check_signature(&other, SIGNER), "about another list");
        // A real signature of another workflow for something else.
        let other = Signed { list: signed.list, signature: include_str!("../tests/evidence/receipt.json").into() };
        assert!(check_signature(&other, SIGNER).is_err());
    }

    #[test]
    fn a_setup_may_only_differ_by_a_newer_listed_program() {
        let check = |text: &str| list(|_| ()).setup_text(text, &BTreeSet::new());
        let text =
            |vllm: &str, other: &str| setup_text(vllm).replace(&format!("other@{OLD}"), &format!("other@{other}")).trim_end().to_owned();
        check(&text(OLD, OLD)).unwrap();
        check(&(text(OLD, OLD) + "\n")).unwrap();
        check(&text(NEW, OLD)).unwrap();
        for text in [text(OLD, OLD) + " ", text(NEW, OLD) + "\n# more", text(OLD, OTHER), text(OLD, OLD).replace("b:", "c:")] {
            assert_refused(check(&text), "commits?sha=main&path=prod&per_page=12");
        }
        // It is in NEAR's public code.
        let new = text(OLD, OTHER) + "\n";
        let mut public = list(|_| ());
        let blob = hex::encode(Sha1::digest(format!("blob {}\0{new}", new.len())));
        let answers = [
            (
                "https://api.github.com/repos/nearai/cvm-compose-files/commits?sha=main&path=prod&per_page=12",
                r#"[{ "sha": "aa" }]"#.to_owned(),
            ),
            (
                "https://api.github.com/repos/nearai/cvm-compose-files/git/trees/aa:prod",
                json!({ "tree": [{ "path": "a.yaml", "sha": blob }] }).to_string(),
            ),
            ("https://raw.githubusercontent.com/nearai/cvm-compose-files/aa/prod/a.yaml", new.clone()),
        ];
        public.public.0.extend(answers.into_iter().map(|(address, answer)| (address.to_owned(), Some(answer))));
        public.setup_text(new.trim_end(), &BTreeSet::new()).unwrap();
        assert_eq!(public.open(), [Open::New].into());
        assert_refused(check(&text(GONE, OLD)), "NEAR has withdrawn this version of the program “nearaidev/vllm”");
        let gone = |list: &mut Value| list["images"]["other"][OLD]["revoked_at"] = "2026-12-24T00:00:00Z".into();
        assert_refused(list(gone).setup_text(&text(OLD, OLD), &BTreeSet::new()), "NEAR has withdrawn");
    }

    #[test]
    fn a_loaded_setup_is_looked_up_by_its_hash_and_path() {
        let hash = hex::encode(sha256(setup_text(OLD)));
        let all = BTreeSet::new();
        let setup = |list: List, hash: &str, path: &str| list.setup(hash, path, None, &all);
        setup(list(|_| ()), &hash, "prod/a.yaml").unwrap();
        assert_refused(setup(list(|_| ()), &hash, "prod/b.yaml"), "public list doesn’t have");
        let gone = |list: &mut Value| list["compose_files"][&hash]["revoked_at"] = "2026-12-24T00:00:00Z".into();
        assert_refused(setup(list(gone), &hash, "prod/a.yaml"), "NEAR has withdrawn the setup");
        // Its programs count too, because NEAR may withdraw one of them only.
        let gone = |list: &mut Value| list["images"]["other"][OLD]["revoked_at"] = "2026-12-24T00:00:00Z".into();
        assert_refused(setup(list(gone), &hash, "prod/a.yaml"), "NEAR has withdrawn this version");
        // The router didn't send its text.
        let mut silent = list(|_| ());
        silent.texts.clear();
        assert_refused(setup(silent, &hash, "prod/a.yaml"), "commits?sha=main&path=prod/a.yaml&per_page=12");

        // One that isn't on the list has to come from this device, not from the router.
        let text = setup_text(NEW);
        let new = hex::encode(sha256(&text));
        let mut list = list(|_| ());
        list.texts.insert(new.clone(), text.clone());
        assert_refused(list.setup(&new, "prod/a.yaml", None, &all), "commits?sha=main&path=prod/a.yaml&per_page=12");
        let commits = "https://api.github.com/repos/nearai/cvm-compose-files/commits?sha=main&path=prod/a.yaml&per_page=12".to_owned();
        list.public.0.insert(commits, Some(r#"[{ "sha": "aa" }]"#.into()));
        list.public.0.insert("https://raw.githubusercontent.com/nearai/cvm-compose-files/aa/prod/a.yaml".into(), Some(text));
        list.setup(&new, "prod/a.yaml", None, &all).unwrap();
        assert_eq!(list.open(), [Open::New].into());
        assert_refused(list.setup(&"0".repeat(64), "prod/a.yaml", None, &all), "public list doesn’t have the setup “prod/a.yaml”");
    }
}
