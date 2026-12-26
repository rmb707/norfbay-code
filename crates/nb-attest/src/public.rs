//! What NEAR publishes on GitHub. It lists new software only hours after starting it, so for something that isn't on its
//! list yet, this device looks in NEAR's public code itself.
//!
//! This crate doesn't use the network. When it needs an address, the check ends with [`Refusal::wanted`], and the caller
//! fetches it and checks the same evidence again.

use crate::receipt::Receipt;
use crate::{DAY, Problem, Refusal, sha256, time};
use anyhow::{Context, Result};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::Value;
use std::collections::BTreeMap;

const LISTS: &str = "https://api.github.com/repos/nearai/golden-measurements/releases?per_page=20";
const LIST: &str = "golden-measurements.json";
const SETUPS: &str = "https://api.github.com/repos/nearai/cvm-compose-files";
const SETUP: &str = "https://raw.githubusercontent.com/nearai/cvm-compose-files";
const RECEIPTS: &str = "https://api.github.com/orgs/nearai/attestations";
/// How many of the last changes to NEAR's setups are looked at. NEAR makes about three a day, and its list has the older ones.
const CHANGES: usize = 12;

/// What is known about where a setup file is.
#[derive(Debug, Clone, Copy)]
pub enum Place<'a> {
    Path(&'a str),
    /// Git's own hash of the text. AMD's machines don't say more, but it finds the file.
    Blob(&'a str),
}

/// Answers from GitHub by their address. Nothing stands for one that couldn't be fetched.
#[derive(Default)]
pub struct Public(pub BTreeMap<String, Option<String>>);

impl Public {
    fn text(&self, address: String) -> Result<Option<&str>> {
        match self.0.get(&address) {
            Some(answer) => Ok(answer.as_deref()),
            None => Err(Refusal {
                kind: Problem::Unlisted,
                reason: format!("This device hasn’t looked at {address} yet"),
                wanted: Some(address),
            }
            .into()),
        }
    }

    fn read<T: DeserializeOwned>(&self, address: String) -> Result<Option<T>> {
        self.text(address)?.map(serde_json::from_str).transpose().context("GitHub’s answer can’t be read")
    }

    /// Whether NEAR has no newer list than the one with this hash. A newer one counts after a day, so that everyone has time
    /// to fetch it.
    pub fn is_newest_list(&self, hash: &str, now: u64) -> Result<bool> {
        #[derive(Deserialize)]
        struct Release {
            tag_name: String,
            published_at: String,
            assets: Vec<Asset>,
        }
        #[derive(Deserialize)]
        struct Asset {
            name: String,
            digest: Option<String>,
        }
        let releases: Vec<Release> = self.read(LISTS.into())?.unwrap_or_default();
        let mut next_at = None;
        for release in releases.iter().filter(|release| release.tag_name.starts_with("prod-")) {
            if next_at.is_some_and(|next: u64| next + DAY < now) {
                return Ok(false);
            }
            if release
                .assets
                .iter()
                .any(|asset| asset.name == LIST && asset.digest.as_deref().and_then(|digest| digest.strip_prefix("sha256:")) == Some(hash))
            {
                return Ok(true);
            }
            next_at = Some(time(&release.published_at)?);
        }
        Ok(false)
    }

    /// The setup file with this SHA-256 from the main branch, if one of the last changes there has it.
    pub fn setup(&self, hash: &str, place: Place) -> Result<Option<&str>> {
        #[derive(Deserialize)]
        struct Commit {
            sha: String,
        }
        #[derive(Deserialize)]
        struct Folder {
            tree: Vec<File>,
        }
        #[derive(Deserialize)]
        struct File {
            path: String,
            sha: String,
        }
        let changed = match place {
            Place::Path(path) if !path.strip_prefix("prod/").is_some_and(is_file) => return Ok(None),
            Place::Path(path) => path,
            Place::Blob(_) => "prod",
        };
        let commits: Vec<Commit> = self.read(format!("{SETUPS}/commits?sha=main&path={changed}&per_page={CHANGES}"))?.unwrap_or_default();
        for Commit { sha: commit } in commits.iter().filter(|commit| is_file(&commit.sha)) {
            let path = match place {
                Place::Path(path) => path.to_owned(),
                Place::Blob(blob) => {
                    let folder: Option<Folder> = self.read(format!("{SETUPS}/git/trees/{commit}:prod"))?;
                    let Some(file) = folder.and_then(|folder| folder.tree.into_iter().find(|file| file.sha == blob && is_file(&file.path)))
                    else {
                        continue;
                    };
                    format!("prod/{}", file.path)
                }
            };
            if let Some(text) = self.text(format!("{SETUP}/{commit}/{path}"))?.filter(|text| hex::encode(sha256(text)) == hash) {
                return Ok(Some(text));
            }
        }
        Ok(None)
    }

    /// GitHub's receipts for the program with this hash.
    pub fn receipts(&self, digest: &str) -> Result<Vec<Receipt>> {
        #[derive(Deserialize)]
        struct Answer {
            attestations: Vec<Attestation>,
        }
        #[derive(Deserialize)]
        struct Attestation {
            bundle: Value,
        }
        let answer: Option<Answer> = self.read(format!("{RECEIPTS}/{digest}"))?;
        // There may be others that say something else about the program.
        Ok(answer
            .into_iter()
            .flat_map(|answer| answer.attestations)
            .filter_map(|one| Receipt::read(&one.bundle.to_string()).ok())
            .collect())
    }
}

/// Whether a name can stand in an address as it is.
fn is_file(name: &str) -> bool {
    !name.starts_with('.')
        && !name.is_empty()
        && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::NOW;
    use serde_json::json;

    /// Asks as often as something new is needed. GitHub's answers are found by a part of their address.
    fn ask<T>(answers: &[(&str, Option<String>)], question: impl Fn(&Public) -> Result<T>) -> (T, usize) {
        let mut public = Public::default();
        loop {
            let error = match question(&public) {
                Ok(answer) => return (answer, public.0.len()),
                Err(error) => error,
            };
            let address = error.downcast::<Refusal>().unwrap().wanted.unwrap();
            let answer = answers.iter().find(|(part, _)| address.contains(part)).unwrap_or_else(|| panic!("{address}"));
            assert!(public.0.insert(address, answer.1.clone()).is_none(), "asked twice");
        }
    }

    #[test]
    fn a_setup_is_found_in_the_last_changes() {
        const TEXT: &str = "services: {}\n";
        let (hash, other) = (hex::encode(sha256(TEXT)), "services: {} # older\n");
        let commits = Some(json!([{ "sha": "aa" }, { "sha": "../evil" }, { "sha": "bb" }]).to_string());
        let tree = |blob: &str| Some(json!({ "tree": [{ "path": "a.yaml", "sha": blob }, { "path": "b.yaml", "sha": "0" }] }).to_string());
        let answers = [
            ("commits?sha=main&path=prod", commits),
            ("trees/aa:prod", tree("1")),
            ("trees/bb:prod", tree("2")),
            ("compose-files/aa/prod/a.yaml", Some(other.into())),
            ("compose-files/bb/prod/a.yaml", Some(TEXT.into())),
            ("path=prod/gone.yaml", None),
        ];
        let find = |hash: &str, place: Place| ask(&answers, |public| Ok(public.setup(hash, place)?.map(str::to_owned)));
        assert_eq!(find(&hash, Place::Path("prod/a.yaml")), (Some(TEXT.into()), 3));
        assert_eq!(find(&hash, Place::Blob("2")), (Some(TEXT.into()), 4));
        // Git's hash only says where to look.
        assert_eq!(find(&hash, Place::Blob("1")), (None, 4));
        assert_eq!(find(&hash, Place::Blob("3")), (None, 3));
        assert_eq!(find(&"0".repeat(64), Place::Path("prod/a.yaml")), (None, 3));
        // Nothing else gets into an address.
        for path in ["a.yaml", "prod/", "prod/../a.yaml", "prod/..", "prod/a/b.yaml", "prod/a.yaml?ref=evil", "prod/a.yaml#", "test/a.yaml"]
        {
            assert_eq!(find(&hash, Place::Path(path)), (None, 0), "{path}");
        }
        // GitHub can't be reached.
        let silent = [("commits", None)];
        assert_eq!(ask(&silent, |public| Ok(public.setup(&hash, Place::Blob("2"))?.map(str::to_owned))), (None, 1));
        assert!(
            Public([(format!("{SETUPS}/commits?sha=main&path=prod&per_page=12"), Some("<html>".into()))].into())
                .setup(&hash, Place::Blob("2"))
                .is_err()
        );
    }

    #[test]
    fn a_newer_list_counts_after_a_day() {
        let release = |tag: &str, at: &str, name: &str| json!({ "tag_name": tag, "published_at": at, "assets": [{ "name": "SHA256SUMS", "digest": "sha256:x" }, { "name": name, "digest": format!("sha256:{tag}") }] });
        let releases = json!([
            release("test-1", "2026-12-24T07:00:00Z", LIST),
            release("prod-4", "2026-12-24T07:00:00Z", LIST),
            release("prod-3", "2026-12-23T07:00:00Z", LIST),
            release("prod-2", "2026-12-20T07:00:00Z", LIST),
            release("prod-1", "2026-12-19T07:00:00Z", "other.json"),
        ]);
        let answers = [("golden-measurements/releases", Some(releases.to_string()))];
        let newest = |hash: &str| ask(&answers, |public| public.is_newest_list(hash, NOW)).0;
        assert!(newest("prod-4") && newest("prod-3"));
        assert!(!newest("prod-2") && !newest("test-1") && !newest("x") && !newest("prod-1"));
        assert!(!ask(&[("releases", None)], |public| public.is_newest_list("prod-4", NOW)).0);
    }

    #[test]
    fn only_receipts_for_how_it_was_built_count() {
        let real: Value = serde_json::from_str(include_str!("../tests/evidence/receipt.json")).unwrap();
        let answers = [
            ("attestations/sha256:1", Some(json!({ "attestations": [{ "bundle": {} }, { "bundle": real }] }).to_string())),
            ("attestations/sha256:2", None),
        ];
        assert_eq!(ask(&answers, |public| Ok(public.receipts("sha256:1")?.len())), (1, 1));
        assert_eq!(ask(&answers, |public| Ok(public.receipts("sha256:2")?.len())), (0, 1));
    }
}
