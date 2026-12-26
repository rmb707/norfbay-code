//! Encrypts a chat request on this computer for NEAR's protected machines that run the model, and opens the reply. The
//! router and NEAR's gateway pass both on without being able to read them. The form is NEAR's encryption version 4 with
//! Ed25519 keys: <https://github.com/nearai/inference-proxy/blob/main/docs/e2ee.md>. Must match
//! `apps/web/src/web/machineSeal.ts`.

use anyhow::{Context, Result, anyhow, ensure};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use ring::agreement::{EphemeralPrivateKey, UnparsedPublicKey, X25519, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

const PATH: &[u8] = b"/v1/chat/completions";
/// NEAR's number for Ed25519 keys.
const SUITE: u8 = 2;
const STREAMED: u8 = 1;
const EVENT: u8 = 2;
const END: u8 = 3;
const ABORT: u8 = 4;

/// The machines that run one model. They share a key, which we checked against the chip makers' proof of their
/// hardware. The keys ship with the app. One from the router would prove nothing: it could send its own.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SealedMachine {
    /// The model's name at the router.
    pub(crate) id: String,
    /// The model's name at the provider.
    pub(crate) model: String,
    /// The Ed25519 key in the hardware proof.
    pub(crate) key: String,
    /// The same key as X25519, which is what encryption takes.
    seal_key: String,
    /// The model that takes over when this one doesn't answer.
    pub(crate) backup: String,
}

pub(crate) static MACHINES: LazyLock<Vec<SealedMachine>> =
    LazyLock::new(|| serde_json::from_str(include_str!("sealed_machines.json")).expect("the list of machines ships with the app"));

pub(crate) fn machine(id: &str) -> Option<&'static SealedMachine> {
    MACHINES.iter().find(|machine| machine.id == id)
}

pub(crate) struct SealedChat {
    pub(crate) headers: Vec<(&'static str, String)>,
    pub(crate) body: Value,
    pub(crate) opener: ReplyOpener,
}

/// Encrypts `body` for the machine. Every call uses new keys, so requests can't be linked by them. The machine refuses
/// one that it has seen before or that is older than 5 minutes.
pub(crate) fn seal(mut body: Map<String, Value>, machine: &SealedMachine) -> Result<SealedChat> {
    body.insert("model".into(), json!(machine.model));
    body.insert("stream".into(), json!(true));
    let rng = SystemRandom::new();
    let one_time = EphemeralPrivateKey::generate(&X25519, &rng)?;
    let one_time_key = one_time.compute_public_key()?;
    let recipient = UnparsedPublicKey::new(&X25519, hex::decode(&machine.seal_key)?);
    let shared = agree_ephemeral(one_time, &recipient, <[u8]>::to_vec)?;
    let reply_pair = Ed25519KeyPair::from_pkcs8(Ed25519KeyPair::generate_pkcs8(&rng)?.as_ref())?;
    let reply_key = reply_pair.public_key().as_ref().to_vec();
    let (mut request_id, mut nonce) = ([0; 16], [0; 24]);
    rng.fill(&mut request_id)?;
    rng.fill(&mut nonce)?;

    let seconds = u64::try_from(chrono::Utc::now().timestamp())?;
    let framed = frame(&request_id, seconds, &serde_json::to_vec(&body)?);
    let start: &[u8] = b"nearai-e2ee-request-v4";
    let bound = [start, &[SUITE], &reply_key, &[0], PATH, &[0], machine.model.as_bytes(), &[0, STREAMED]].concat();
    let sealed = cipher(&shared, &[], b"ed25519_encryption")?
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: &framed, aad: &bound })
        .map_err(|_| anyhow!("The message could not be encrypted"))?;
    Ok(SealedChat {
        headers: vec![
            ("X-Encryption-Version", "4".into()),
            ("X-Signing-Algo", "ed25519".into()),
            ("X-Model-Pub-Key", machine.key.clone()),
            ("X-Client-Pub-Key", hex::encode(&reply_key)),
        ],
        body: json!({
            "model": machine.model,
            "stream": true,
            "encrypted_request": hex::encode([one_time_key.as_ref(), &nonce, &sealed].concat()),
        }),
        opener: ReplyOpener { shared, reply_key, request_id, key: None, seen: 0, complete: false },
    })
}

fn frame(request_id: &[u8; 16], seconds: u64, inner: &[u8]) -> Vec<u8> {
    let length = inner.len() as u32;
    let mut frame = [&[4], seconds.to_be_bytes().as_slice(), request_id, &length.to_be_bytes(), inner].concat();
    frame.resize(padded_length(frame.len(), 256), 0);
    frame
}

/// Padding hides the exact length. Bigger messages get bigger steps.
fn padded_length(length: usize, block: usize) -> usize {
    let exponent = length.ilog2();
    let step = 1 << exponent.saturating_sub(u32::BITS - exponent.leading_zeros());
    length.next_multiple_of(step).max(block).next_multiple_of(block)
}

fn cipher(shared: &[u8], salt: &[u8], info: &[u8]) -> Result<XChaCha20Poly1305> {
    let mut key = [0; 32];
    Salt::new(HKDF_SHA256, salt).extract(shared).expand(&[info], HKDF_SHA256)?.fill(&mut key)?;
    Ok(XChaCha20Poly1305::new(&key.into()))
}

/// Opens the pieces of one reply in their order. A piece that was changed, repeated, left out or made up is an error.
pub(crate) struct ReplyOpener {
    shared: Vec<u8>,
    reply_key: Vec<u8>,
    request_id: [u8; 16],
    /// The salt the machine chose for this reply, and the key that comes from it.
    key: Option<(Vec<u8>, XChaCha20Poly1305)>,
    seen: u64,
    /// The machine itself said that the reply is whole.
    pub(crate) complete: bool,
}

impl ReplyOpener {
    /// What one piece says, or `None` when it only says that the reply ended. When the machine gave up, that is an
    /// event with an `error`, as an unencrypted reply would have it.
    pub(crate) fn piece(&mut self, outer: &Value) -> Result<Option<Value>> {
        ensure!(!self.complete, "The reply went on after its end.");
        if let Some(sealed) = outer["encrypted_event"].as_str() {
            let event = self.unseal(sealed, EVENT)?;
            self.seen += 1;
            return Ok(Some(event));
        }
        if let Some(sealed) = outer["encrypted_end"].as_str() {
            let end = self.unseal(sealed, END)?;
            ensure!(end["chunk_count"] == self.seen, "Part of the reply is missing.");
            self.complete = true;
            return Ok(None);
        }
        // Anyone on the way could have written what isn't encrypted.
        let aborted = outer["encrypted_abort"].as_str().context("The reply isn't encrypted, so it was dropped.")?;
        self.unseal(aborted, ABORT).map(Some)
    }

    fn unseal(&mut self, sealed: &str, kind: u8) -> Result<Value> {
        const DAMAGED: &str = "The reply is damaged.";
        let blob = hex::decode(sealed).context(DAMAGED)?;
        let (salt, rest) = blob.split_at_checked(16).context(DAMAGED)?;
        let (nonce, sealed) = rest.split_at_checked(24).context(DAMAGED)?;
        let (reply_key, request_id) = (self.reply_key.as_slice(), self.request_id.as_slice());
        let key = match &self.key {
            Some((first_salt, key)) => {
                ensure!(first_salt == salt, DAMAGED);
                key.clone()
            }
            None => {
                let start: &[u8] = b"nearai-e2ee-response-key-v4";
                cipher(&self.shared, salt, &[start, &[SUITE], reply_key, &[0], request_id].concat())?
            }
        };
        let start: &[u8] = b"nearai-e2ee-response-v4";
        let place = self.seen.to_be_bytes();
        let ends = u8::from(kind != EVENT);
        let bound = [
            &[start, &[SUITE], reply_key, &[0], request_id, &[0], salt, &[0], PATH].concat(),
            [0, STREAMED, 0, kind, 0].as_slice(),
            &place,
            &[ends],
        ]
        .concat();
        let frame = key.decrypt(XNonce::from_slice(nonce), Payload { msg: sealed, aad: &bound }).map_err(|_| anyhow!(DAMAGED))?;
        self.key.get_or_insert_with(|| (salt.to_vec(), key));
        let (length, text) = frame.split_first_chunk::<4>().context(DAMAGED)?;
        let text = text.get(..u32::from_be_bytes(*length) as usize).context(DAMAGED)?;
        serde_json::from_slice(text).context(DAMAGED)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Made with NEAR's own library. The web client's tests use the same file.
    pub(crate) fn sample() -> Value {
        serde_json::from_str(include_str!("../testdata/nearai-e2ee-v4.json")).unwrap()
    }

    fn bytes(value: &Value) -> Vec<u8> {
        hex::decode(value.as_str().unwrap()).unwrap()
    }

    pub(crate) fn outer(value: &Value) -> Value {
        serde_json::from_str(value.as_str().unwrap()).unwrap()
    }

    pub(crate) fn opener(sample: &Value) -> ReplyOpener {
        ReplyOpener {
            shared: bytes(&sample["shared"]),
            reply_key: bytes(&sample["reply_key"]),
            request_id: bytes(&sample["request_id"]).try_into().unwrap(),
            key: None,
            seen: 0,
            complete: false,
        }
    }

    #[test]
    fn frames_a_request_as_nears_library_does() {
        let sample = sample();
        let wanted = bytes(&sample["frame"]);
        let seconds = u64::from_be_bytes(wanted[1..9].try_into().unwrap());
        let length = u32::from_be_bytes(wanted[25..29].try_into().unwrap()) as usize;
        let id = wanted[9..25].try_into().unwrap();
        assert_eq!(frame(&id, seconds, &wanted[29..29 + length]), wanted);
        for (length, padded) in [(1, 256), (256, 256), (257, 512), (5_000, 5_120), (100_000, 100_352), (1_000_000, 1_015_808)] {
            assert_eq!(padded_length(length, 256), padded, "{length}");
        }
    }

    #[test]
    fn opens_a_reply_that_nears_library_sealed() {
        let sample = sample();
        let mut opener = opener(&sample);
        let pieces = sample["pieces"].as_array().unwrap();
        for (piece, event) in pieces.iter().zip(sample["events"].as_array().unwrap()) {
            assert_eq!(opener.piece(&outer(piece)).unwrap(), Some(outer(event)));
        }
        assert!(!opener.complete);
        assert_eq!(opener.piece(&outer(&sample["end"])).unwrap(), None);
        assert!(opener.complete);
        assert_eq!(opener.piece(&outer(&pieces[0])).unwrap_err().to_string(), "The reply went on after its end.");
    }

    #[test]
    fn the_machine_says_why_it_gave_up() {
        let sample = sample();
        let mut opener = opener(&sample);
        opener.piece(&outer(&sample["pieces"][0])).unwrap();
        let said = opener.piece(&outer(&sample["abort"])).unwrap().unwrap();
        assert_eq!(said["error"]["message"], "Upstream request failed");
        assert!(!opener.complete);
    }

    #[test]
    fn a_reply_that_someone_changed_is_dropped() {
        let sample = sample();
        let pieces: Vec<Value> = sample["pieces"].as_array().unwrap().iter().map(outer).collect();
        let end = outer(&sample["end"]);
        let sealed = pieces[0]["encrypted_event"].as_str().unwrap();
        let flip = |at: usize| {
            let mut blob = hex::decode(sealed).unwrap();
            blob[at] ^= 1;
            json!({ "encrypted_event": hex::encode(blob) })
        };
        let last = sealed.len() / 2 - 1;
        let first = |piece: &Value| opener(&sample).piece(piece).unwrap_err().to_string();
        // The salt, the nonce, the text and its seal.
        for at in [0, 16, 40, last] {
            assert_eq!(first(&flip(at)), "The reply is damaged.", "byte {at}");
        }
        for bad in ["", "zz", "00", &sealed[..90]] {
            assert_eq!(first(&json!({ "encrypted_event": bad })), "The reply is damaged.", "{bad:?}");
        }
        // Out of order, too early an end, and an end that says it is an event.
        assert_eq!(first(&pieces[1]), "The reply is damaged.");
        assert_eq!(first(&end), "The reply is damaged.");
        assert_eq!(first(&json!({ "encrypted_event": end["encrypted_end"] })), "The reply is damaged.");
        for made_up in [json!({ "choices": [{ "delta": { "content": "Hi" } }] }), json!({ "error": { "message": "x" } }), json!(1)] {
            assert_eq!(first(&made_up), "The reply isn't encrypted, so it was dropped.");
        }
        // The same piece twice.
        let mut opener = opener(&sample);
        opener.piece(&pieces[0]).unwrap();
        assert!(opener.piece(&pieces[0]).is_err());
    }

    /// The other side: a machine with keys of its own.
    struct Machine {
        secret: EphemeralPrivateKey,
        about: SealedMachine,
    }

    impl Machine {
        fn new() -> Self {
            let secret = EphemeralPrivateKey::generate(&X25519, &SystemRandom::new()).unwrap();
            let seal_key = hex::encode(secret.compute_public_key().unwrap());
            let about =
                SealedMachine { id: "near/one".into(), model: "Test/One".into(), key: "aa".into(), seal_key, backup: "near/two".into() };
            Self { secret, about }
        }

        fn open(self, chat: &SealedChat) -> Option<Value> {
            let blob = hex::decode(chat.body["encrypted_request"].as_str()?).ok()?;
            let sender = UnparsedPublicKey::new(&X25519, &blob[..32]);
            let shared = agree_ephemeral(self.secret, &sender, <[u8]>::to_vec).ok()?;
            let reply_key = hex::decode(&chat.headers.iter().find(|(name, _)| *name == "X-Client-Pub-Key")?.1).ok()?;
            let start: &[u8] = b"nearai-e2ee-request-v4";
            let bound = [start, &[SUITE], &reply_key, &[0], PATH, b"\0Test/One\0\x01"].concat();
            let frame = cipher(&shared, &[], b"ed25519_encryption")
                .ok()?
                .decrypt(XNonce::from_slice(&blob[32..56]), Payload { msg: &blob[56..], aad: &bound })
                .ok()?;
            let age = chrono::Utc::now().timestamp() - i64::from_be_bytes(frame[1..9].try_into().ok()?);
            assert!(frame[0] == 4 && (0..60).contains(&age) && frame.len() % 256 == 0);
            assert_eq!(frame[9..25], chat.opener.request_id);
            let length = u32::from_be_bytes(frame[25..29].try_into().ok()?) as usize;
            serde_json::from_slice(&frame[29..29 + length]).ok()
        }
    }

    #[test]
    fn only_the_machine_can_read_a_request() {
        let body = json!({ "model": "near/one", "messages": [{ "role": "user", "content": "secret prompt é" }] });
        let machine = Machine::new();
        let chat = seal(body.as_object().unwrap().clone(), &machine.about).unwrap();
        let fields: Vec<&String> = chat.body.as_object().unwrap().keys().collect();
        assert_eq!(fields, ["encrypted_request", "model", "stream"]);
        let sent = format!("{:?}{}", chat.headers, chat.body);
        assert!(!sent.contains("secret prompt") && !sent.contains(&hex::encode("secret prompt")));
        assert!(Machine::new().open(&chat).is_none());
        let opened = machine.open(&chat).unwrap();
        assert_eq!(opened, json!({ "model": "Test/One", "stream": true, "messages": body["messages"] }));
    }

    #[test]
    fn every_request_has_keys_of_its_own() {
        let machine = &MACHINES[0];
        let [one, two] = [0, 1].map(|_| seal(Map::new(), machine).unwrap());
        assert_ne!(one.opener.shared, two.opener.shared);
        assert_ne!(one.opener.reply_key, two.opener.reply_key);
        assert_ne!(one.opener.request_id, two.opener.request_id);
    }

    #[test]
    fn every_machine_has_another_one_as_its_backup() {
        for machine in MACHINES.iter() {
            assert!(super::machine(&machine.backup).is_some_and(|backup| backup.key != machine.key), "{}", machine.id);
            assert!([&machine.key, &machine.seal_key].iter().all(|key| hex::decode(key).unwrap().len() == 32), "{}", machine.id);
        }
    }
}
