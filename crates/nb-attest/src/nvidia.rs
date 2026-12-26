//! NVIDIA looks at the proof of each graphics card and signs its verdict.

use crate::certificate::Certificate;
use crate::{CLOCK, HOUR, sha256};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose as base64_kinds};
use p384::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::{BTreeMap, BTreeSet};

/// The key of “NVIDIA Attestation Service CA 001”. NVIDIA doesn't publish the certificate itself. The key follows from the
/// signature that it made for “GPU Intermediate 004”, and its SHA-1 is the authority key identifier in there.
const ROOT: &str = "0490cf59e1e396121e06d242d67df71d18fa2fa5e0790aeec100e3c666696dc1a08e329dd4abd81efe3bcd332690ee079ebb4ea6c9658912901a5857486e2babf8a09dcaf23086fa3ea64c40705bf3715090a8fb7cd04183ef76bf4757d6b4dfd9";
const ISSUER: &str = "https://nras.attestation.nvidia.com";

#[derive(Deserialize)]
pub struct Proof {
    /// The verdict on all cards together.
    token: String,
    /// The findings about each card.
    cards: BTreeMap<String, String>,
    /// The certificate of the key that signed them, and the one above it. Base64 of DER.
    chain: Vec<String>,
}

pub struct Cards {
    /// The number that each card has from the factory.
    pub ids: BTreeSet<String>,
    pub models: BTreeSet<String>,
}

#[derive(Deserialize)]
struct Overall {
    iss: String,
    eat_nonce: String,
    iat: u64,
    nbf: u64,
    exp: u64,
    #[serde(rename = "x-nvidia-overall-att-result")]
    passed: bool,
    /// The hash of the findings about each card, as `["DIGEST", ["SHA-256", hash]]`.
    submods: BTreeMap<String, (String, (String, String))>,
}

#[derive(Deserialize)]
struct Card {
    eat_nonce: String,
    ueid: String,
    hwmodel: String,
    /// Whether someone could look inside with a debugger.
    dbgstat: String,
    secboot: bool,
    /// Whether the card's own software is a version that NVIDIA published.
    measres: String,
}

pub fn check(proof: &Proof, nonce: &str, now: u64) -> Result<Cards> {
    let [signer, issuer] = proof.chain.as_slice() else { anyhow::bail!("It has {} certificates, not 2", proof.chain.len()) };
    let read = |certificate: &String| Certificate::read(&base64_kinds::STANDARD.decode(certificate)?);
    let (signer, issuer) = (read(signer)?, read(issuer)?);
    issuer.signed_by_p384(&VerifyingKey::from_sec1_bytes(&hex::decode(ROOT)?)?)?;
    signer.signed_by_rsa(&issuer)?;
    issuer.valid_at(now)?;
    signer.valid_at(now)?;

    let (signed, signature) = proof.token.rsplit_once('.').context("It can’t be read")?;
    let signature = Signature::from_slice(&base64_kinds::URL_SAFE_NO_PAD.decode(signature)?)?;
    signer.p384()?.verify(signed.as_bytes(), &signature).ok().context("It has a wrong signature")?;
    judge(claims(&proof.token)?, &proof.cards, nonce, now)
}

/// Looks at what NVIDIA has signed.
fn judge(overall: Overall, cards: &BTreeMap<String, String>, nonce: &str, now: u64) -> Result<Cards> {
    ensure!(overall.iss == ISSUER, "Someone else signed it");
    ensure!(overall.eat_nonce == nonce, "It answers another question");
    ensure!(
        overall.nbf.max(overall.iat) <= now + CLOCK && now <= overall.exp + CLOCK && now <= overall.iat + HOUR + CLOCK,
        "It is too old or from the future"
    );
    ensure!(overall.passed, "The graphics cards failed");

    ensure!(!overall.submods.is_empty() && overall.submods.keys().eq(cards.keys()), "It is about other cards");
    let (mut ids, mut models) = (BTreeSet::new(), BTreeSet::new());
    for ((name, (kind, (hash, digest))), token) in overall.submods.iter().zip(cards.values()) {
        ensure!(
            (kind.as_str(), hash.as_str()) == ("DIGEST", "SHA-256") && *digest == hex::encode(sha256(token)),
            "The findings about {name} were changed"
        );
        let card: Card = claims(token)?;
        let fine = card.eat_nonce == nonce && card.dbgstat == "disabled" && card.secboot && card.measres == "success";
        ensure!(fine, "{name} isn’t locked or runs unknown software");
        ensure!(ids.insert(card.ueid), "It has the same card twice");
        models.insert(card.hwmodel);
    }
    Ok(Cards { ids, models })
}

/// The content of a token. Its signature is checked by the caller.
fn claims<T: DeserializeOwned>(token: &str) -> Result<T> {
    let mut parts = token.split('.');
    let (Some(_), Some(content), Some(_), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        anyhow::bail!("It can’t be read")
    };
    serde_json::from_slice(&base64_kinds::URL_SAFE_NO_PAD.decode(content)?).context("It can’t be read")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::{self, NOW, assert_refused};
    use serde_json::{Value, json};

    #[test]
    fn nvidia_s_certificates_have_to_be_real_and_valid() {
        let evidence = real::evidence("kimi-k3.1-pro");
        let nonce = hex::encode(&real::statement(&evidence)[32..]);
        let real = &evidence.machines[0].nvidia;
        let with = |change: &dyn Fn(&mut Vec<Vec<u8>>, &mut String), now: u64| {
            let mut chain: Vec<Vec<u8>> = real.chain.iter().map(|one| base64_kinds::STANDARD.decode(one).unwrap()).collect();
            let mut token = real.token.clone();
            change(&mut chain, &mut token);
            check(
                &Proof { token, cards: real.cards.clone(), chain: chain.iter().map(|one| base64_kinds::STANDARD.encode(one)).collect() },
                &nonce,
                now,
            )
        };
        assert_eq!(with(&|_, _| (), NOW).unwrap().ids.len(), 8);
        // The last byte of a certificate belongs to its signature.
        for at in [0, 1] {
            assert_refused(with(&|chain, _| *chain[at].last_mut().unwrap() ^= 1, NOW), "A certificate has a wrong signature");
        }
        assert_refused(with(&|chain, _| drop(chain.pop()), NOW), "certificates, not 2");
        assert_refused(with(&|chain, _| chain.swap(0, 1), NOW), "");
        assert_refused(with(&|_, _| (), NOW + 30 * 24 * HOUR), "A certificate isn’t valid at this time");
        let unsigned = |_: &mut Vec<Vec<u8>>, token: &mut String| {
            let (signed, _) = token.rsplit_once('.').unwrap();
            *token =
                format!("{signed}.{}", base64_kinds::URL_SAFE_NO_PAD.encode(Signature::from_scalars([1; 48], [1; 48]).unwrap().to_bytes()));
        };
        assert_refused(with(&unsigned, NOW), "It has a wrong signature");
    }

    #[test]
    fn a_verdict_about_no_card_is_none() {
        let overall = json!({ "iss": ISSUER, "eat_nonce": "1", "iat": 1000, "nbf": 1000, "exp": 1000 + HOUR, "x-nvidia-overall-att-result": true, "submods": {} });
        assert_refused(judge(serde_json::from_value(overall).unwrap(), &BTreeMap::new(), "1", 1000), "about other cards");
    }

    /// The verdict on one card, with one value of the card or of the verdict set to another.
    fn judged(name: &str, value: Value, now: u64) -> Result<Cards> {
        let mut card =
            json!({ "eat_nonce": "1", "ueid": "7", "hwmodel": "GH100", "dbgstat": "disabled", "secboot": true, "measres": "success" });
        let mut overall =
            json!({ "iss": ISSUER, "eat_nonce": "1", "iat": 1000, "nbf": 1000, "exp": 1000 + HOUR, "x-nvidia-overall-att-result": true });
        match name.strip_prefix("card.") {
            Some(name) => card[name] = value.clone(),
            None => overall[name] = value.clone(),
        }
        let card = format!("e30.{}.e30", base64_kinds::URL_SAFE_NO_PAD.encode(card.to_string()));
        if name != "submods" {
            overall["submods"] = json!({ "GPU-0": ["DIGEST", ["SHA-256", hex::encode(sha256(&card))]] });
        }
        judge(serde_json::from_value(overall)?, &[("GPU-0".to_owned(), card)].into(), "1", now)
    }

    #[test]
    fn a_card_that_is_open_or_unknown_is_refused() {
        assert_eq!(judged("eat_nonce", json!("1"), 1000).unwrap().ids.len(), 1);
        for (name, value) in [
            ("iss", json!("https://example.com")),
            ("eat_nonce", json!("2")),
            ("x-nvidia-overall-att-result", json!(false)),
            ("submods", json!({})),
            ("submods", json!({ "GPU-0": ["DIGEST", ["SHA-256", "00"]] })),
            ("submods", json!({ "GPU-1": ["DIGEST", ["SHA-256", "00"]] })),
            ("card.eat_nonce", json!("2")),
            ("card.dbgstat", json!("enabled")),
            ("card.secboot", json!(false)),
            ("card.measres", json!("fail")),
        ] {
            assert!(judged(name, value.clone(), 1000).is_err(), "{name} {value}");
        }
    }

    #[test]
    fn a_card_counts_once() {
        let card = format!(
            "e30.{}.e30",
            base64_kinds::URL_SAFE_NO_PAD.encode(
                json!({ "eat_nonce": "1", "ueid": "7", "hwmodel": "GH100", "dbgstat": "disabled", "secboot": true, "measres": "success" })
                    .to_string()
            )
        );
        let digest = json!(["DIGEST", ["SHA-256", hex::encode(sha256(&card))]]);
        let overall = json!({ "iss": ISSUER, "eat_nonce": "1", "iat": 1000, "nbf": 1000, "exp": 1000 + HOUR, "x-nvidia-overall-att-result": true, "submods": { "GPU-0": digest, "GPU-1": digest } });
        let cards = [("GPU-0".to_owned(), card.clone()), ("GPU-1".to_owned(), card)].into();
        assert_refused(judge(serde_json::from_value(overall).unwrap(), &cards, "1", 1000), "the same card twice");
    }

    #[test]
    fn a_verdict_lasts_an_hour() {
        let at = |now: u64| judged("eat_nonce", json!("1"), now).is_ok();
        assert!(at(1000 - CLOCK) && at(1000 + HOUR + CLOCK));
        assert!(!at(1000 - CLOCK - 1) && !at(1000 + HOUR + CLOCK + 1));
        // Even if NVIDIA should make them last longer one day.
        assert!(judged("exp", json!(1000 + 24 * HOUR), 1000 + 2 * HOUR).is_err());
        assert!(judged("exp", json!(1000), 1000 + CLOCK + 1).is_err());
    }
}
