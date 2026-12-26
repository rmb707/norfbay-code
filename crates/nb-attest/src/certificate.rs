//! The few parts of X.509 certificates that NVIDIA's and Sigstore's signatures need.

use anyhow::{Context, Result, ensure};
use rsa::signature::Verifier;
use x509_cert::Certificate as Parsed;
use x509_cert::der::{self, Decode, Encode, Reader, SliceReader};
use x509_cert::ext::pkix::{BasicConstraints, KeyUsage, SubjectAltName, name::GeneralName};
use x509_cert::spki::{DecodePublicKey, ObjectIdentifier};

const ECDSA_SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.10045.4.3.3");
const RSA_SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.1.11");

pub struct Certificate {
    parsed: Parsed,
    /// The part that is signed, byte for byte.
    signed: Vec<u8>,
}

impl Certificate {
    pub fn read(der: &[u8]) -> Result<Self> {
        let parsed = Parsed::from_der(der).context("A certificate can’t be read")?;
        let signed = SliceReader::new(der)?.sequence(|parts| {
            let signed = parts.tlv_bytes()?;
            parts.tlv_bytes()?;
            parts.tlv_bytes()?;
            Ok::<_, der::Error>(signed.to_vec())
        })?;
        Ok(Self { parsed, signed })
    }

    pub fn valid_at(&self, now: u64) -> Result<()> {
        let validity = self.parsed.tbs_certificate().validity();
        let (from, until) = (validity.not_before.to_unix_duration().as_secs(), validity.not_after.to_unix_duration().as_secs());
        ensure!(from <= now + crate::CLOCK && now <= until, "A certificate isn’t valid at this time");
        Ok(())
    }

    /// Whether it may sign other certificates.
    pub fn is_authority(&self) -> Result<bool> {
        let tbs = self.parsed.tbs_certificate();
        let authority = tbs.get_extension::<BasicConstraints>()?.is_some_and(|(_, constraints)| constraints.ca);
        Ok(authority && tbs.get_extension::<KeyUsage>()?.is_some_and(|(_, usage)| usage.key_cert_sign()))
    }

    /// The value of an extension, in DER.
    pub fn extension(&self, id: &str) -> Result<&[u8]> {
        let id = ObjectIdentifier::new(id).ok().context("bad identifier")?;
        let mut found = self.parsed.tbs_certificate().extensions().into_iter().flatten().filter(|extension| extension.extn_id == id);
        let value = found.next().with_context(|| format!("A certificate has no {id}"))?.extn_value.as_bytes();
        ensure!(found.next().is_none(), "A certificate has {id} twice");
        Ok(value)
    }

    /// The web address that the certificate is for.
    pub fn web_address(&self) -> Result<String> {
        let names = self.parsed.tbs_certificate().get_extension::<SubjectAltName>()?.context("A certificate names nobody")?.1.0;
        let [GeneralName::UniformResourceIdentifier(address)] = names.as_slice() else {
            anyhow::bail!("A certificate is for something else than a web address")
        };
        Ok(address.to_string())
    }

    fn key(&self) -> Result<Vec<u8>> {
        Ok(self.parsed.tbs_certificate().subject_public_key_info().to_der()?)
    }

    pub fn p256(&self) -> Result<p256::ecdsa::VerifyingKey> {
        p256::ecdsa::VerifyingKey::from_public_key_der(&self.key()?).ok().context("A certificate has another kind of key")
    }

    pub fn p384(&self) -> Result<p384::ecdsa::VerifyingKey> {
        p384::ecdsa::VerifyingKey::from_public_key_der(&self.key()?).ok().context("A certificate has another kind of key")
    }

    /// The signature, if it was made in this way.
    fn signature(&self, way: ObjectIdentifier) -> Result<&[u8]> {
        let named = [self.parsed.signature_algorithm().oid, self.parsed.tbs_certificate().signature().oid];
        ensure!(named == [way, way], "A certificate is signed in an unknown way");
        self.parsed.signature().as_bytes().context("A certificate has a broken signature")
    }

    pub fn signed_by_p384(&self, key: &p384::ecdsa::VerifyingKey) -> Result<()> {
        let signature = p384::ecdsa::Signature::from_der(self.signature(ECDSA_SHA384)?)?;
        key.verify(&self.signed, &signature).ok().context("A certificate has a wrong signature")
    }

    pub fn signed_by_rsa(&self, issuer: &Self) -> Result<()> {
        ensure!(issuer.is_authority()?, "A certificate comes from someone who may not issue any");
        let key = rsa::PublicKey::from_public_key_der(&issuer.key()?).ok().context("A certificate has another kind of key")?;
        let signature = rsa::pkcs1v15::Signature::try_from(self.signature(RSA_SHA256)?)?;
        rsa::pkcs1v15::VerifyingKey::<rsa::sha2::Sha256>::new(key)
            .verify(&self.signed, &signature)
            .ok()
            .context("A certificate has a wrong signature")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::real::assert_refused;

    fn read(der: &[u8]) -> Certificate {
        Certificate::read(der).unwrap()
    }

    /// The three issuers have the same key, which signed the leaf.
    #[test]
    fn only_an_authority_may_issue_certificates() {
        let leaf = read(include_bytes!("../tests/certificates/leaf.der"));
        leaf.signed_by_rsa(&read(include_bytes!("../tests/certificates/issuer.der"))).unwrap();
        for issuer in [
            &include_bytes!("../tests/certificates/issuer-not-authority.der")[..],
            include_bytes!("../tests/certificates/issuer-other-use.der"),
        ] {
            assert_refused(leaf.signed_by_rsa(&read(issuer)), "may not issue any");
        }
        assert_refused(leaf.signed_by_rsa(&leaf), "may not issue any");
    }

    #[test]
    fn a_certificate_says_nothing_twice() {
        let twice = read(include_bytes!("../tests/certificates/twice.der"));
        assert!(twice.web_address().unwrap().starts_with("https://github.com/nearai/"));
        assert_refused(twice.extension("1.3.6.1.4.1.57264.1.8"), "twice");
        assert_refused(twice.extension("1.2.3"), "has no 1.2.3");
    }
}
