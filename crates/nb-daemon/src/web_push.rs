//! Sends one message to one installed copy of the app, through the push service of the browser's maker.
//!
//! Only that copy can read the text (RFC 8291, `aes128gcm` of RFC 8188). A signature (RFC 8292) proves to the
//! service that the message comes from the computer the copy signed up with.

use crate::app_bundle::is_safe_address;
use anyhow::{Context, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::Utc;
use nb_core::PushAddress;
use reqwest::{StatusCode, Url};
use ring::aead::{AES_128_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, KeyType, Prk, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::OnceLock;
use std::time::Duration;

/// Services refuse a signature that is good for more than a day.
const SIGNATURE_HOURS: i64 = 12;
const RECORD_SIZE: u32 = 4096;
/// What every service takes, minus the header, the tag and the mark that ends the text.
const LONGEST_TEXT: usize = 4096 - 86 - 16 - 1;

pub struct Message {
    pub body: Value,
    /// A message that has not arrived yet is replaced by a newer one about the same thing.
    pub about: String,
    /// How long the service keeps it for a device that is off.
    pub keep: Duration,
    pub urgent: bool,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    /// That copy of the app is gone or no longer wants messages.
    Gone,
    /// Trying again can help.
    Later(String),
    Refused(String),
}

pub fn new_key() -> Result<String> {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new());
    Ok(URL_SAFE_NO_PAD.encode(key.map_err(|_| anyhow!("could not make a key for notifications"))?))
}

fn key_pair(key: &str) -> Result<EcdsaKeyPair> {
    let bytes = URL_SAFE_NO_PAD.decode(key).context("the key for notifications is damaged")?;
    EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &bytes, &SystemRandom::new())
        .map_err(|e| anyhow!("the key for notifications is damaged: {e}"))
}

/// What a browser needs to sign up for messages from this computer.
pub fn public_key(key: &str) -> Result<String> {
    Ok(URL_SAFE_NO_PAD.encode(key_pair(key)?.public_key()))
}

/// Refuses an address that no message could be sent to.
pub fn check(address: &PushAddress) -> Result<()> {
    let bytes = |text: &str| URL_SAFE_NO_PAD.decode(text.trim_end_matches('=')).unwrap_or_default();
    if !is_safe_address(&address.endpoint) || bytes(&address.p256dh).len() != 65 || bytes(&address.auth).len() != 16 {
        bail!("this browser gave NB Code an address that it can't send to");
    }
    Ok(())
}

struct Length(usize);

impl KeyType for Length {
    fn len(&self) -> usize {
        self.0
    }
}

fn expand<const N: usize>(from: &Prk, info: &[&[u8]]) -> Result<[u8; N]> {
    let mut out = [0; N];
    from.expand(info, Length(N)).and_then(|okm| okm.fill(&mut out)).map_err(|_| anyhow!("could not derive a key"))?;
    Ok(out)
}

/// Keys that both ends arrive at, and only they.
struct Shared<'a> {
    secret: &'a [u8],
    sender: &'a [u8],
    receiver: &'a [u8],
    auth: &'a [u8],
}

fn seal(text: &[u8], shared: &Shared, salt: [u8; 16]) -> Result<Vec<u8>> {
    let first = Salt::new(HKDF_SHA256, shared.auth).extract(shared.secret);
    let ikm: [u8; 32] = expand(&first, &[b"WebPush: info\0", shared.receiver, shared.sender])?;
    let keys = Salt::new(HKDF_SHA256, &salt).extract(&ikm);
    let key: [u8; 16] = expand(&keys, &[b"Content-Encoding: aes128gcm\0"])?;
    let nonce: [u8; 12] = expand(&keys, &[b"Content-Encoding: nonce\0"])?;

    // 2 marks the end of the last record.
    let mut sealed = [text, &[2]].concat();
    LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).map_err(|_| anyhow!("could not use the key"))?)
        .seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut sealed)
        .map_err(|_| anyhow!("could not encrypt the notification"))?;
    Ok([&salt[..], &RECORD_SIZE.to_be_bytes(), &[shared.sender.len() as u8], shared.sender, &sealed].concat())
}

fn encrypt(text: &[u8], address: &PushAddress) -> Result<Vec<u8>> {
    if text.len() > LONGEST_TEXT {
        bail!("the notification is too long");
    }
    let decode = |text: &str| URL_SAFE_NO_PAD.decode(text.trim_end_matches('='));
    let (receiver, auth) = (decode(&address.p256dh)?, decode(&address.auth)?);
    let random = SystemRandom::new();
    let unlucky = |_| anyhow!("could not make a key for the notification");
    let mut salt = [0; 16];
    random.fill(&mut salt).map_err(unlucky)?;
    let own = EphemeralPrivateKey::generate(&ECDH_P256, &random).map_err(unlucky)?;
    let sender = own.compute_public_key().map_err(unlucky)?;
    agree_ephemeral(own, &UnparsedPublicKey::new(&ECDH_P256, &receiver), |secret| {
        seal(text, &Shared { secret, sender: sender.as_ref(), receiver: &receiver, auth: &auth }, salt)
    })
    .map_err(|_| anyhow!("the browser's key is not valid"))?
}

/// The services want to know who sends. It is the page of the app itself, never the person.
fn signature(key: &EcdsaKeyPair, service: &Url) -> Result<String> {
    let claims = json!({
        "aud": service.origin().ascii_serialization(),
        "exp": Utc::now().timestamp() + SIGNATURE_HOURS * 3600,
        "sub": format!("https://github.com/{}", nb_core::load_embedded_manifest().repo),
    });
    let head = URL_SAFE_NO_PAD.encode(r#"{"typ":"JWT","alg":"ES256"}"#);
    let signed = format!("{head}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let mark = key.sign(&SystemRandom::new(), signed.as_bytes()).map_err(|_| anyhow!("could not sign the notification"))?;
    Ok(format!("vapid t={signed}.{}, k={}", URL_SAFE_NO_PAD.encode(mark), URL_SAFE_NO_PAD.encode(key.public_key())))
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .user_agent("NB-Code")
            .timeout(Duration::from_secs(15))
            // Notifications are far apart. A connection kept from the last one may be dead, which costs a retry.
            .pool_max_idle_per_host(0)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("a plain client")
    })
}

pub async fn send(key: &str, address: &PushAddress, message: &Message) -> Result<(), Failure> {
    let refused = |e: anyhow::Error| Failure::Refused(format!("{e:#}"));
    check(address).map_err(refused)?;
    let service = Url::parse(&address.endpoint).map_err(|e| refused(e.into()))?;
    let name = service.host_str().unwrap_or_default().to_string();
    let signature = key_pair(key).and_then(|key| signature(&key, &service)).map_err(refused)?;
    let body = encrypt(message.body.to_string().as_bytes(), address).map_err(refused)?;
    let topic = URL_SAFE_NO_PAD.encode(&Sha256::digest(&message.about)[..24]);
    let answer = client()
        .post(service)
        .header("authorization", signature)
        .header("content-type", "application/octet-stream")
        .header("content-encoding", "aes128gcm")
        .header("ttl", message.keep.as_secs().to_string())
        .header("urgency", if message.urgent { "high" } else { "normal" })
        .header("topic", topic)
        .body(body)
        .send()
        .await
        .map_err(|_| Failure::Later(format!("{name} could not be reached. Check this computer's internet connection.")))?;
    match answer.status() {
        status if status.is_success() => Ok(()),
        StatusCode::NOT_FOUND | StatusCode::GONE => Err(Failure::Gone),
        status if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() => {
            Err(Failure::Later(format!("{name} is busy ({}).", status.as_u16())))
        }
        status => Err(Failure::Refused(format!("{name} did not take the notification ({}).", status.as_u16()))),
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey as SignedBy};

    /// An installed copy of the app: it can read what is sent to it.
    pub struct Copy {
        own: EphemeralPrivateKey,
        public: Vec<u8>,
        auth: [u8; 16],
    }

    impl Copy {
        pub fn new() -> Self {
            let own = EphemeralPrivateKey::generate(&ECDH_P256, &SystemRandom::new()).unwrap();
            let public = own.compute_public_key().unwrap().as_ref().to_vec();
            Self { own, public, auth: [7; 16] }
        }

        pub fn address(&self, endpoint: &str) -> PushAddress {
            PushAddress {
                origin: "https://mac.example.ts.net:7337".into(),
                endpoint: endpoint.into(),
                p256dh: URL_SAFE_NO_PAD.encode(&self.public),
                auth: URL_SAFE_NO_PAD.encode(self.auth),
            }
        }

        pub fn read(self, message: &[u8]) -> Value {
            let (salt, rest) = message.split_at(16);
            let (sender, sealed) = rest[5..].split_at(rest[4] as usize);
            let text = agree_ephemeral(self.own, &UnparsedPublicKey::new(&ECDH_P256, sender), |secret| {
                let first = Salt::new(HKDF_SHA256, &self.auth).extract(secret);
                let ikm: [u8; 32] = expand(&first, &[b"WebPush: info\0", &self.public, sender]).unwrap();
                let keys = Salt::new(HKDF_SHA256, salt).extract(&ikm);
                let key: [u8; 16] = expand(&keys, &[b"Content-Encoding: aes128gcm\0"]).unwrap();
                let nonce: [u8; 12] = expand(&keys, &[b"Content-Encoding: nonce\0"]).unwrap();
                let mut sealed = sealed.to_vec();
                LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &key).unwrap())
                    .open_in_place(Nonce::assume_unique_for_key(nonce), Aad::empty(), &mut sealed)
                    .unwrap()
                    .to_vec()
            })
            .unwrap();
            assert_eq!(text.last(), Some(&2));
            serde_json::from_slice(&text[..text.len() - 1]).unwrap()
        }
    }

    /// The example of RFC 8291, section 5 and appendix A.
    #[test]
    fn encrypts_like_the_example_in_the_standard() {
        let bytes = |text: &str| URL_SAFE_NO_PAD.decode(text).unwrap();
        let sender = bytes("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8");
        let shared = Shared {
            secret: &bytes("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            sender: &sender,
            receiver: &bytes("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            auth: &bytes("BTBZMqHH6r4Tts7J_aSIgg"),
        };
        let salt = bytes("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let sealed = seal(b"When I grow up, I want to be a watermelon", &shared, salt).unwrap();
        let ciphertext = bytes("8pfeW0KbunFT06SuDKoJH9Ql87S1QUrdirN6GcG7sFz1y1sqLgVi1VhjVkHsUoEsbI_0LpXMuGvnzQ");
        assert_eq!(sealed[..86], [&salt[..], &4096u32.to_be_bytes(), &[65], &sender].concat());
        assert_eq!(sealed[86..], ciphertext);
    }

    #[test]
    fn only_the_right_copy_can_read_a_message() {
        let copy = Copy::new();
        let address = copy.address("https://push.example/1");
        let sealed = encrypt(br#"{"title":"Fix login"}"#, &address).unwrap();
        assert!(!String::from_utf8_lossy(&sealed).contains("login"));
        assert_eq!(copy.read(&sealed), json!({ "title": "Fix login" }));
        assert!(encrypt(&[b'x'; 5000], &address).is_err());
    }

    #[test]
    fn the_signature_names_the_service_and_the_app() {
        let key = new_key().unwrap();
        let service = Url::parse("https://push.example:8443/send/abc?x=1").unwrap();
        let header = signature(&key_pair(&key).unwrap(), &service).unwrap();
        let (token, public) = header.strip_prefix("vapid t=").unwrap().split_once(", k=").unwrap();
        assert_eq!(public, public_key(&key).unwrap());
        let (signed, mark) = token.rsplit_once('.').unwrap();
        let bytes = |text: &str| URL_SAFE_NO_PAD.decode(text).unwrap();
        SignedBy::new(&ECDSA_P256_SHA256_FIXED, bytes(public)).verify(signed.as_bytes(), &bytes(mark)).unwrap();
        let claims: Value = serde_json::from_slice(&bytes(signed.split_once('.').unwrap().1)).unwrap();
        assert_eq!(claims["aud"], "https://push.example:8443");
        assert!(claims["sub"].as_str().unwrap().starts_with("https://"));
        let hours = (claims["exp"].as_i64().unwrap() - Utc::now().timestamp()) / 3600;
        assert!((1..24).contains(&hours), "{hours}");
    }

    #[test]
    fn addresses_that_lead_nowhere_are_refused() {
        let good = Copy::new().address("https://push.example/1");
        assert!(check(&good).is_ok());
        for bad in [
            PushAddress { endpoint: "http://push.example/1".into(), ..good.clone() },
            PushAddress { endpoint: "file:///etc/passwd".into(), ..good.clone() },
            PushAddress { p256dh: "AAAA".into(), ..good.clone() },
            PushAddress { auth: String::new(), ..good },
        ] {
            assert!(check(&bad).is_err(), "{bad:?}");
        }
    }
}
