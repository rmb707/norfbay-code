//! GitHub's receipts for programs. When one of NEAR's workflows builds a program, GitHub signs which workflow it was, from
//! which public code. NEAR's own list only repeats that a while later.

use crate::compose::Image;
use crate::sha256;
use crate::sigstore::Material;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use std::collections::BTreeMap;

const STATEMENT: &str = "application/vnd.in-toto+json";
const PROVENANCE: &str = "https://slsa.dev/provenance/v1";

pub struct Receipt {
    /// The workflow that built the program.
    pub builder: String,
    pub built_at: u64,
    programs: Vec<Image>,
}

impl Receipt {
    pub fn is_for(&self, image: &Image) -> bool {
        self.programs.contains(image)
    }

    pub fn read(bundle: &str) -> Result<Self> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Bundle {
            verification_material: Material,
            dsse_envelope: Envelope,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Envelope {
            payload: String,
            payload_type: String,
            signatures: Vec<Signed>,
        }
        #[derive(Deserialize)]
        struct Signed {
            sig: String,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Statement {
            predicate_type: String,
            subject: Vec<Subject>,
        }
        #[derive(Deserialize)]
        struct Subject {
            name: String,
            digest: BTreeMap<String, String>,
        }

        let Bundle { verification_material: material, dsse_envelope: Envelope { payload, payload_type, signatures } } =
            serde_json::from_str(bundle).context("It can’t be read")?;
        let [Signed { sig }] = signatures.as_slice() else { anyhow::bail!("It has {} signatures, not 1", signatures.len()) };
        let vouched = material.check("dsse")?;
        let [noted] = vouched.note["signatures"].as_array().map(Vec::as_slice).unwrap_or_default() else {
            anyhow::bail!("The public log’s note is of another kind")
        };
        let payload = STANDARD.decode(payload)?;
        let text = [format!("DSSEv1 {} {payload_type} {} ", payload_type.len(), payload.len()).as_bytes(), &payload].concat();
        vouched.signed(&text, sig, [&noted["signature"], &noted["verifier"]])?;
        ensure!(vouched.note["payloadHash"]["value"] == hex::encode(sha256(&payload)), "The public log’s note is about another receipt");

        let Statement { predicate_type, subject } = serde_json::from_slice(&payload)?;
        ensure!(payload_type == STATEMENT && predicate_type == PROVENANCE, "It says something else than who built a program");
        let program = |Subject { name, digest }: Subject| {
            Image::pinned(&format!("{name}@sha256:{}", digest.get("sha256").context("It names no program")?))
        };
        Ok(Self { builder: vouched.signer, built_at: vouched.noted_at, programs: subject.into_iter().map(program).collect::<Result<_>>()? })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    const REAL: &str = include_str!("../tests/evidence/receipt.json");
    const DIGEST: &str = "sha256:da494a7dc83f9e686d1f0d5b3d4fdf493d58e4a9bc8d7a442c74d3635c273a90";

    #[test]
    fn a_receipt_names_the_program_and_who_built_it() {
        let receipt = Receipt::read(REAL).unwrap();
        assert_eq!(receipt.builder, "https://github.com/nearai/inference-proxy/.github/workflows/build.yml@refs/heads/main");
        let image = |name: &str, digest: &str| Image { name: name.into(), digest: digest.into() };
        assert!(receipt.is_for(&image("nearaidev/vllm-proxy-rs", DIGEST)));
        assert!(
            !receipt.is_for(&image("nearaidev/vllm", DIGEST))
                && !receipt.is_for(&image("nearaidev/vllm-proxy-rs", &DIGEST.replace("da49", "da48")))
        );
    }

    #[test]
    fn nothing_in_a_receipt_can_be_changed() {
        let refused = |change: &dyn Fn(&mut Value)| {
            let mut bundle: Value = serde_json::from_str(REAL).unwrap();
            change(&mut bundle);
            assert!(Receipt::read(&bundle.to_string()).is_err());
        };
        let payload = |change: &dyn Fn(&str) -> String| {
            let bundle: Value = serde_json::from_str(REAL).unwrap();
            let text = String::from_utf8(STANDARD.decode(bundle["dsseEnvelope"]["payload"].as_str().unwrap()).unwrap()).unwrap();
            let new = change(&text);
            assert_ne!(new, text);
            STANDARD.encode(new)
        };
        refused(&|bundle| bundle["dsseEnvelope"]["payload"] = payload(&|text| text.replace("da494a7d", "da494a7e")).into());
        refused(&|bundle| bundle["dsseEnvelope"]["payloadType"] = "text/plain".into());
        refused(&|bundle| bundle["dsseEnvelope"]["signatures"] = json!([]));
        refused(&|bundle| bundle["verificationMaterial"]["tlogEntries"] = json!([]));
    }
}
