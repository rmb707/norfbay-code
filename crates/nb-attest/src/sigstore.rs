//! Signatures that a workflow on GitHub made with Sigstore. Its key lives for minutes. Sigstore certifies which workflow
//! it belongs to, and a public log writes the signature down, so nobody can sign something for one customer in secret.

use crate::certificate::Certificate;
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};
use p256::pkcs8::DecodePublicKey;
use serde::Deserialize;
use serde_json::{Value, json};

/// The key and the name of Sigstore's log, and the certificate that Sigstore signs with. From
/// https://github.com/sigstore/root-signing, `targets/trusted_root.json`.
const LOG_KEY: &[u8] = include_bytes!("sigstore/rekor.der");
const LOG_NAME: &str = "c0d23d6ad406973f9559f3ba2d1ca01f84147d8ffc5b8445c224f98b9591801d";
const AUTHORITY: &[u8] = include_bytes!("sigstore/fulcio.der");
/// GitHub, which told Sigstore the workflow's name.
const VOUCHER: &str = "https://token.actions.githubusercontent.com";

/// What comes with a signature.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Material {
    certificate: Raw,
    tlog_entries: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw {
    raw_bytes: String,
}

/// The log's note about a signature.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    log_index: String,
    integrated_time: String,
    inclusion_promise: Promise,
    canonicalized_body: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Promise {
    signed_entry_timestamp: String,
}

/// A certificate that Sigstore and the log vouch for, and what the log noted.
pub struct Vouched {
    /// The workflow, like `https://github.com/nearai/x/.github/workflows/build.yml@refs/heads/main`.
    pub signer: String,
    /// When the log noted the signature, in seconds since 1970.
    pub noted_at: u64,
    /// The note's content, which depends on its kind.
    pub note: Value,
    certificate: Certificate,
    der: Vec<u8>,
}

impl Material {
    pub fn check(&self, kind: &str) -> Result<Vouched> {
        let [entry] = self.tlog_entries.as_slice() else { anyhow::bail!("It isn’t in the public log") };
        let (mut body, noted_at) = entry.noted()?;
        ensure!(body["kind"] == kind && body["apiVersion"] == "0.0.1", "The public log’s note is of another kind");
        let der = STANDARD.decode(&self.certificate.raw_bytes)?;
        let certificate = Certificate::read(&der)?;
        let signer = workflow(&certificate, noted_at)?;
        Ok(Vouched { signer, noted_at, note: body["spec"].take(), certificate, der })
    }
}

impl Entry {
    fn noted(&self) -> Result<(Value, u64)> {
        let (index, noted_at): (u64, u64) = (self.log_index.parse()?, self.integrated_time.parse()?);
        // The log promises that it has this note. The names are in alphabetical order, as in the text that it signed.
        let note =
            format!(r#"{{"body":{},"integratedTime":{noted_at},"logID":"{LOG_NAME}","logIndex":{index}}}"#, json!(self.canonicalized_body));
        let promise = Signature::from_der(&STANDARD.decode(&self.inclusion_promise.signed_entry_timestamp)?)?;
        let log = VerifyingKey::from_public_key_der(LOG_KEY).ok().context("bad key")?;
        log.verify(note.as_bytes(), &promise).ok().context("The public log didn’t sign its note")?;
        Ok((serde_json::from_slice(&STANDARD.decode(&self.canonicalized_body)?)?, noted_at))
    }
}

/// The workflow that a certificate belongs to, if the certificate was valid when the log noted the signature.
fn workflow(certificate: &Certificate, noted_at: u64) -> Result<String> {
    certificate.signed_by_p384(&Certificate::read(AUTHORITY)?.p384()?)?;
    certificate.valid_at(noted_at)?;
    // A text in DER. Its length is below 128.
    let voucher = [&[0x0c, VOUCHER.len() as u8], VOUCHER.as_bytes()].concat();
    ensure!(certificate.extension("1.3.6.1.4.1.57264.1.8")? == voucher, "Someone else than GitHub vouches for the signer");
    certificate.web_address()
}

impl Vouched {
    /// Whether the certificate's key signed this text with this signature, and the log noted exactly these two.
    pub fn signed(&self, text: &[u8], signature: &str, noted: [&Value; 2]) -> Result<()> {
        let [noted_signature, noted_certificate] = noted;
        let pem = STANDARD.decode(noted_certificate.as_str().unwrap_or_default())?;
        let pem: String = std::str::from_utf8(&pem)?.lines().filter(|line| !line.starts_with("-----")).collect();
        ensure!(noted_signature == signature && STANDARD.decode(pem)? == self.der, "The public log’s note is about another signature");
        let signature = Signature::from_der(&STANDARD.decode(signature)?)?;
        self.certificate.p256()?.verify(text, &signature).ok().context("It belongs to another text")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A real receipt from GitHub for one of NEAR's programs.
    const RECEIPT: &str = include_str!("../tests/evidence/receipt.json");

    fn material() -> Material {
        let mut bundle: Value = serde_json::from_str(RECEIPT).unwrap();
        serde_json::from_value(bundle["verificationMaterial"].take()).unwrap()
    }

    #[test]
    fn the_log_and_the_certificate_have_to_be_real() {
        let vouched = material().check("dsse").unwrap();
        assert_eq!(vouched.signer, "https://github.com/nearai/inference-proxy/.github/workflows/build.yml@refs/heads/main");
        let refused = |change: &dyn Fn(&mut Material), reason: &str| {
            let mut material = material();
            change(&mut material);
            let error = format!("{:#}", material.check("dsse").err().expect(reason));
            assert!(error.contains(reason), "{error} instead of {reason}");
        };
        refused(&|material| material.tlog_entries.clear(), "isn’t in the public log");
        refused(&|material| material.tlog_entries[0].log_index = "1".into(), "didn’t sign its note");
        refused(&|material| material.tlog_entries[0].integrated_time = (vouched.noted_at + 1).to_string(), "didn’t sign its note");
        refused(&|material| material.tlog_entries[0].canonicalized_body = STANDARD.encode("{}"), "didn’t sign its note");
        assert!(material().check("hashedrekord").is_err());
    }

    #[test]
    fn a_workflow_only_counts_with_a_certificate_from_sigstore_that_was_valid() {
        let vouched = material().check("dsse").unwrap();
        workflow(&vouched.certificate, vouched.noted_at).unwrap();
        for late in [vouched.noted_at + 3600, vouched.noted_at - 3600] {
            assert!(format!("{:#}", workflow(&vouched.certificate, late).unwrap_err()).contains("isn’t valid at this time"));
        }
        // One that Sigstore gave to somebody with a Google account.
        let google = Certificate::read(include_bytes!("../tests/certificates/google.der")).unwrap();
        assert!(format!("{:#}", workflow(&google, 1_727_977_500).unwrap_err()).contains("Someone else than GitHub"));
        // Its own signature is broken, or it is from another authority.
        let mut der = vouched.der.clone();
        *der.last_mut().unwrap() ^= 1;
        assert!(workflow(&Certificate::read(&der).unwrap(), vouched.noted_at).is_err());
        assert!(workflow(&Certificate::read(AUTHORITY).unwrap(), vouched.noted_at).is_err());
    }

    #[test]
    fn a_signature_only_counts_for_what_the_log_noted() {
        let vouched = material().check("dsse").unwrap();
        let bundle: Value = serde_json::from_str(RECEIPT).unwrap();
        let envelope = &bundle["dsseEnvelope"];
        let (payload, signature) =
            (STANDARD.decode(envelope["payload"].as_str().unwrap()).unwrap(), envelope["signatures"][0]["sig"].as_str().unwrap());
        let text = [format!("DSSEv1 28 application/vnd.in-toto+json {} ", payload.len()).as_bytes(), &payload].concat();
        let noted = &vouched.note["signatures"][0];
        vouched.signed(&text, signature, [&noted["signature"], &noted["verifier"]]).unwrap();
        let reason =
            |text: &[u8], signature: &str, noted: [&Value; 2]| format!("{:#}", vouched.signed(text, signature, noted).unwrap_err());
        assert!(reason(b"another", signature, [&noted["signature"], &noted["verifier"]]).contains("another text"));
        assert!(reason(&text, signature, [&json!("another"), &noted["verifier"]]).contains("another signature"));
        let other =
            json!(STANDARD.encode(format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----", STANDARD.encode(AUTHORITY))));
        assert!(reason(&text, signature, [&noted["signature"], &other]).contains("another signature"));
    }
}
