//! The handshake of the NorfBay link and the encryption that follows it, as `docs/link.md` has them.
//!
//! The relay passes the messages on and could change them. So both devices sign what was said in the handshake with a
//! key that stays on them, and the six digits a person compares the first time come from the keys of this one session.

use anyhow::{Context, Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{self, ECDH_P256, EphemeralPrivateKey};
use ring::hkdf::{self, HKDF_SHA256};
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED, ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair, UnparsedPublicKey};
use sha2::{Digest, Sha256};

/// A public key, uncompressed.
pub const KEY: usize = 65;
const SIGNATURE: usize = 64;
pub const SESSION: usize = 16;

/// The first byte of a payload.
pub const COMMIT: u8 = 1;
pub const OFFER: u8 = 2;
pub const REVEAL: u8 = 3;
pub const CONFIRM: u8 = 4;
pub const SEALED: u8 = 5;

pub const AS_GUEST: &[u8] = b"nb-link guest";
pub const AS_HOST: &[u8] = b"nb-link host";

fn hash(parts: &[&[u8]]) -> [u8; 32] {
    let mut all = Sha256::new();
    for part in parts {
        all.update(part);
    }
    all.finalize().into()
}

/// What a device or a computer is known by.
pub fn id_of(identity: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(identity))
}

/// What the guest sends before it has seen the host's keys, so that it can't choose its own to fit them.
pub fn commitment(guest_session: &[u8], guest: &[u8], r: &[u8]) -> [u8; 32] {
    hash(&[b"nb-link commit", guest_session, guest, r])
}

/// Everything both sides said, which both sign.
pub fn transcript(
    session: &[u8],
    commit: &[u8],
    host_session: &[u8],
    host: &[u8],
    guest_session: &[u8],
    guest: &[u8],
    r: &[u8],
) -> [u8; 32] {
    hash(&[b"nb-link/1", session, commit, host_session, host, guest_session, guest, r])
}

/// The key that stays on this computer.
pub struct Identity(EcdsaKeyPair);

impl Identity {
    /// A new one, in the form it is kept in.
    pub fn generate() -> Result<Vec<u8>> {
        let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new());
        Ok(made.ok().context("this computer could not make a key")?.as_ref().to_vec())
    }

    pub fn read(kept: &[u8]) -> Result<Self> {
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, kept, &SystemRandom::new());
        Ok(Self(key.ok().context("the saved key of this computer can't be used")?))
    }

    pub fn public(&self) -> &[u8] {
        self.0.public_key().as_ref()
    }

    pub fn sign(&self, role: &[u8], transcript: &[u8; 32]) -> Result<Vec<u8>> {
        let signed = self.0.sign(&SystemRandom::new(), &[role, &transcript[..]].concat());
        Ok(signed.ok().context("this computer could not sign")?.as_ref().to_vec())
    }
}

pub fn signed_by(identity: &[u8], role: &[u8], transcript: &[u8; 32], signature: &[u8]) -> bool {
    UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, identity).verify(&[role, &transcript[..]].concat(), signature).is_ok()
}

struct Length(usize);

impl hkdf::KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

/// What both sides make of the secret they agreed on.
pub struct Keys {
    pub guest_to_host: [u8; 32],
    pub host_to_guest: [u8; 32],
    /// The six digits a person compares.
    pub code: String,
}

impl Keys {
    pub fn derive(transcript: &[u8; 32], secret: &[u8]) -> Result<Self> {
        let from = hkdf::Salt::new(HKDF_SHA256, transcript).extract(secret);
        let make = |info: &[u8], out: &mut [u8]| {
            let made = from.expand(&[info], Length(out.len())).and_then(|made| made.fill(out));
            made.ok().context("the keys could not be made")
        };
        let (mut guest_to_host, mut host_to_guest, mut number) = ([0; 32], [0; 32], [0; 4]);
        make(b"nb-link g2h", &mut guest_to_host)?;
        make(b"nb-link h2g", &mut host_to_guest)?;
        make(b"nb-link code", &mut number)?;
        Ok(Self { guest_to_host, host_to_guest, code: format!("{:06}", u32::from_be_bytes(number) % 1_000_000) })
    }
}

/// One direction of an open session. Each message has the number of those before it, so one that is missing, twice or
/// out of order doesn't open.
pub struct Cipher {
    key: LessSafeKey,
    counter: u64,
}

impl Cipher {
    pub fn new(key: &[u8; 32]) -> Self {
        let key = UnboundKey::new(&AES_256_GCM, key).expect("a key of the right length");
        Self { key: LessSafeKey::new(key), counter: 0 }
    }

    fn nonce(&self) -> Nonce {
        let mut nonce = [0; 12];
        nonce[4..].copy_from_slice(&self.counter.to_be_bytes());
        Nonce::assume_unique_for_key(nonce)
    }

    /// `before ‖ 05 ‖ sealed`.
    pub fn seal(&mut self, before: &[u8], plain: &[u8]) -> Result<Vec<u8>> {
        ensure!(self.counter < u64::MAX, "the session has sent too many messages");
        let mut payload = Vec::with_capacity(before.len() + 1 + plain.len() + AES_256_GCM.tag_len());
        payload.extend_from_slice(before);
        payload.push(SEALED);
        let start = payload.len();
        payload.extend_from_slice(plain);
        let tag = self.key.seal_in_place_separate_tag(self.nonce(), Aad::empty(), &mut payload[start..]);
        payload.extend_from_slice(tag.ok().context("the message could not be encrypted")?.as_ref());
        self.counter += 1;
        Ok(payload)
    }

    pub fn open(&mut self, payload: &[u8]) -> Result<Vec<u8>> {
        ensure!(self.counter < u64::MAX, "the session has received too many messages");
        ensure!(payload.first() == Some(&SEALED), "not an encrypted message");
        let mut sealed = payload[1..].to_vec();
        let plain = self.key.open_in_place(self.nonce(), Aad::empty(), &mut sealed).ok().context("the message doesn't open")?.len();
        sealed.truncate(plain);
        self.counter += 1;
        Ok(sealed)
    }
}

/// The host's part of a handshake, from the guest's first message on.
pub struct Offer {
    session: [u8; SESSION],
    commit: [u8; 32],
    private: EphemeralPrivateKey,
    public: Vec<u8>,
}

/// A session whose keys both sides have.
pub struct Agreed {
    /// The guest's identity key.
    pub guest: Vec<u8>,
    pub code: String,
    pub seal: Cipher,
    pub open: Cipher,
}

impl Offer {
    pub fn new(session: [u8; SESSION], commit: &[u8]) -> Result<Self> {
        let commit = commit.try_into().ok().context("the first message has the wrong length")?;
        let private = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).ok().context("this computer could not make a key")?;
        let public = private.compute_public_key().ok().context("this computer could not make a key")?.as_ref().to_vec();
        Ok(Self { session, commit, private, public })
    }

    /// The second message.
    pub fn message(&self, host: &[u8]) -> Vec<u8> {
        [&[OFFER][..], &self.public, host].concat()
    }

    /// Checks the guest's third message. Gives the fourth one and what the session goes on with.
    pub fn accept(self, identity: &Identity, reveal: &[u8]) -> Result<(Vec<u8>, Agreed)> {
        ensure!(reveal.len() == KEY + KEY + 32 + SIGNATURE, "the third message has the wrong length");
        let (guest_session, rest) = reveal.split_at(KEY);
        let (guest, rest) = rest.split_at(KEY);
        let (r, signature) = rest.split_at(32);
        ensure!(commitment(guest_session, guest, r) == self.commit, "the keys are not the ones that were promised");
        let said = transcript(&self.session, &self.commit, &self.public, identity.public(), guest_session, guest, r);
        ensure!(signed_by(guest, AS_GUEST, &said, signature), "the signature of the other device is wrong");
        let theirs = agreement::UnparsedPublicKey::new(&ECDH_P256, guest_session);
        let keys = agreement::agree_ephemeral(self.private, &theirs, |secret| Keys::derive(&said, secret));
        let keys = keys.ok().context("the key of the other device can't be used")??;
        let confirm = [&[CONFIRM][..], &identity.sign(AS_HOST, &said)?].concat();
        let agreed = Agreed {
            guest: guest.to_vec(),
            code: keys.code,
            seal: Cipher::new(&keys.host_to_guest),
            open: Cipher::new(&keys.guest_to_host),
        };
        Ok((confirm, agreed))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn vectors() -> Value {
        serde_json::from_str(include_str!("../../../docs/link-vectors.json")).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        hex::decode(value.as_str().unwrap()).unwrap()
    }

    /// The identity of the example, which ring only takes together with its public half.
    fn example_identity(vectors: &Value, who: &str) -> EcdsaKeyPair {
        let (scalar, public) = (bytes(&vectors["example_scalars"][who]), bytes(&vectors[who]));
        EcdsaKeyPair::from_private_key_and_public_key(&ECDSA_P256_SHA256_FIXED_SIGNING, &scalar, &public, &SystemRandom::new()).unwrap()
    }

    #[test]
    fn the_example_holds_for_the_host_and_for_the_guest() {
        let v = vectors();
        let of = |name: &str| bytes(&v[name]);
        let (session, r) = (of("session"), of("r"));
        let (ge, gi, he, hi) = (of("guest_ephemeral"), of("guest_identity"), of("host_ephemeral"), of("host_identity"));
        assert_eq!((ge.len(), gi.len(), he.len(), hi.len(), session.len()), (KEY, KEY, KEY, KEY, SESSION));
        assert_eq!(id_of(&hi), v["host_id"].as_str().unwrap());

        // What the guest sends first, and what both sign.
        let commit = commitment(&ge, &gi, &r);
        assert_eq!(commit.to_vec(), of("commit"));
        let said = transcript(&session, &commit, &he, &hi, &ge, &gi, &r);
        assert_eq!(said.to_vec(), of("transcript"));

        // The host checks the guest's signature and the guest the host's. Neither takes the other's.
        assert!(signed_by(&gi, AS_GUEST, &said, &of("guest_signature")));
        assert!(signed_by(&hi, AS_HOST, &said, &of("host_signature")));
        assert!(!signed_by(&gi, AS_HOST, &said, &of("guest_signature")), "a signature counts for one role only");
        assert!(!signed_by(&hi, AS_GUEST, &said, &of("host_signature")));
        assert!(!signed_by(&hi, AS_GUEST, &said, &of("guest_signature")), "another key");
        let mut other = said;
        other[0] ^= 1;
        assert!(!signed_by(&gi, AS_GUEST, &other, &of("guest_signature")), "another handshake");

        // Each side signs with its own key from the example, and the other one accepts it.
        for (who, role) in [("guest_identity", AS_GUEST), ("host_identity", AS_HOST)] {
            let key = example_identity(&v, who);
            let signature = key.sign(&SystemRandom::new(), &[role, &said[..]].concat()).unwrap();
            assert!(signed_by(&of(who), role, &said, signature.as_ref()), "{who}");
        }

        let keys = Keys::derive(&said, &of("shared_secret")).unwrap();
        assert_eq!(keys.guest_to_host.to_vec(), of("key_g2h"));
        assert_eq!(keys.host_to_guest.to_vec(), of("key_h2g"));
        assert_eq!(keys.code, v["code"].as_str().unwrap());

        // The host opens what the guest sealed and seals what the guest opens, and the other way round.
        for (direction, key) in [("guest_to_host", keys.guest_to_host), ("host_to_guest", keys.host_to_guest)] {
            let (mut seals, mut opens) = (Cipher::new(&key), Cipher::new(&key));
            for message in v[direction].as_array().unwrap() {
                let (plain, payload) = (bytes(&message["plain"]), bytes(&message["payload"]));
                assert_eq!(seals.seal(&[], &plain).unwrap(), payload, "{direction}");
                assert_eq!(opens.open(&payload).unwrap(), plain, "{direction}");
            }
        }
    }

    #[test]
    fn a_message_opens_once_in_its_place_and_unchanged() {
        let key = [7; 32];
        let mut seals = Cipher::new(&key);
        let (first, second) = (seals.seal(&[], b"one").unwrap(), seals.seal(&[], b"two").unwrap());
        let mut opens = Cipher::new(&key);
        assert!(opens.open(&second).is_err(), "out of order");
        assert_eq!(opens.open(&first).unwrap(), b"one");
        assert!(opens.open(&first).is_err(), "twice");
        let mut changed = second.clone();
        *changed.last_mut().unwrap() ^= 1;
        assert!(opens.open(&changed).is_err());
        assert!(opens.open(&second[..second.len() - 1]).is_err() && opens.open(&[SEALED]).is_err() && opens.open(&[]).is_err());
        assert!(Cipher::new(&[8; 32]).open(&first).is_err(), "another key");
        assert_eq!(opens.open(&second).unwrap(), b"two", "what failed before did not count");
        assert_eq!(seals.seal(b"to", b"").unwrap().len(), 2 + 1 + 16);
    }

    #[test]
    fn the_six_digits_keep_their_zeroes() {
        for _ in 0..50 {
            let secret = hash(&[&Identity::generate().unwrap()[..]]);
            let code = Keys::derive(&[1; 32], &secret).unwrap().code;
            assert!(code.len() == 6 && code.bytes().all(|digit| digit.is_ascii_digit()), "{code}");
        }
    }

    #[test]
    fn host_offer_accepts_a_valid_guest_and_refuses_tampering() {
        let host = Identity::read(&Identity::generate().unwrap()).unwrap();
        let guest = Identity::read(&Identity::generate().unwrap()).unwrap();
        let session = [0x42u8; SESSION];
        let r = [0x11u8; 32];
        let guest_priv = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
        let guest_pub = guest_priv.compute_public_key().unwrap().as_ref().to_vec();
        let commit = commitment(&guest_pub, guest.public(), &r);

        let offer = Offer::new(session, &commit).unwrap();
        let msg2 = offer.message(host.public());
        assert_eq!(msg2.len(), 1 + KEY + KEY);
        assert_eq!(msg2[0], OFFER);
        let host_ephem = &msg2[1..1 + KEY];
        let host_id = &msg2[1 + KEY..];
        assert_eq!(host_id, host.public());

        let said = transcript(&session, &commit, host_ephem, host_id, &guest_pub, guest.public(), &r);
        let guest_sig = guest.sign(AS_GUEST, &said).unwrap();
        let reveal = [guest_pub.as_slice(), guest.public(), &r, &guest_sig].concat();

        let (msg4, mut agreed) = offer.accept(&host, &reveal).unwrap();
        assert_eq!(msg4.len(), 1 + SIGNATURE);
        assert_eq!(msg4[0], CONFIRM);
        assert!(signed_by(host.public(), AS_HOST, &said, &msg4[1..]));
        assert_eq!(agreed.guest, guest.public());

        let guest_keys = agreement::agree_ephemeral(guest_priv, &agreement::UnparsedPublicKey::new(&ECDH_P256, host_ephem), |secret| {
            Keys::derive(&said, secret)
        })
        .unwrap()
        .unwrap();
        assert_eq!(agreed.code, guest_keys.code);

        let mut guest_seal = Cipher::new(&guest_keys.guest_to_host);
        let mut guest_open = Cipher::new(&guest_keys.host_to_guest);
        let wire = guest_seal.seal(&[], b"hello host").unwrap();
        assert_eq!(agreed.open.open(&wire).unwrap(), b"hello host");
        let reply = agreed.seal.seal(&[], b"hello guest").unwrap();
        assert_eq!(guest_open.open(&reply).unwrap(), b"hello guest");

        // Tampered reveal: wrong commitment, wrong signature, wrong length.
        let bad_offer = Offer::new(session, &[0u8; 32]).unwrap();
        assert!(bad_offer.accept(&host, &reveal).is_err(), "wrong commitment");

        let bad_sig_offer = Offer::new(session, &commit).unwrap();
        let mut bad_reveal = reveal.clone();
        *bad_reveal.last_mut().unwrap() ^= 1;
        assert!(bad_sig_offer.accept(&host, &bad_reveal).is_err(), "wrong signature");

        let short_offer = Offer::new(session, &commit).unwrap();
        assert!(short_offer.accept(&host, &reveal[..10]).is_err(), "truncated reveal");
    }
}
