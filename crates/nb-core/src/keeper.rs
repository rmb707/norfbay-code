//! A computer without a Secure Enclave, such as a Linux server, can leave the keys of its sign-ins to a Mac of the same
//! owner. That Mac shows the prompts and opens one secret at a time, for the exact site it was sealed for. This computer
//! keeps only what is sealed, so its files open nothing, and nobody here can give the owner's yes.
//!
//! `scripts/keep-sign-ins-on-mac.sh` sets the Mac up (`native/keeper.swift`), and `NB_SIGN_IN_MAC` names it as `ssh` does.
//! An agent that may run any command as the same user can also reach the Mac over that SSH login, and open what its owner
//! allowed without asking. What still asks stays closed to it.

use crate::fingerprint::Refused;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::agreement::{ECDH_P256, EphemeralPrivateKey, UnparsedPublicKey, agree_ephemeral};
use ring::hkdf::{HKDF_SHA256, Salt};
use ring::rand::{SecureRandom, SystemRandom};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an answer about whether the Mac is there counts.
const ASKED_AGAIN_AFTER: Duration = Duration::from_secs(20);

/// The Mac's name in the SSH settings of this user.
pub fn host() -> Option<String> {
    let name = std::env::var("NB_SIGN_IN_MAC").ok()?;
    let is_name = !name.starts_with('-') && name.chars().all(|c| c.is_ascii_alphanumeric() || "._-@".contains(c));
    (!name.is_empty() && is_name).then_some(name)
}

#[cfg(not(test))]
fn way_to(host: &str) -> Command {
    let mut ssh = Command::new("ssh");
    ssh.args(["-o", "BatchMode=yes", "-o", "ConnectTimeout=6", "-o", "ServerAliveInterval=5", "-o", "ServerAliveCountMax=3", "--", host]);
    ssh.arg("'Library/Application Support/NB Code Sign-ins/NB Code Sign-ins.app/Contents/MacOS/nb-keeper' relay");
    ssh
}

#[cfg(test)]
use tests::way_to;

/// The prompts that are open, so that they can be taken back.
static OPEN: Mutex<BTreeMap<u64, Child>> = Mutex::new(BTreeMap::new());

#[derive(Deserialize)]
struct Answer {
    status: i32,
    data: String,
}

fn ask_mac(prompt: Option<u64>, request: &Value) -> Result<Vec<u8>, Refused> {
    let host = host().ok_or_else(|| Refused::ByMac("this computer can't ask for a fingerprint".into()))?;
    let away = |why: String| Refused::ByMac(format!("{host}, the Mac that keeps your sign-ins, does not answer{why}"));
    let mut child = way_to(&host)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| away(format!(": {e}")))?;
    let (mut asks, mut says) = (child.stdin.take().expect("stdin is piped"), child.stdout.take().expect("stdout is piped"));
    // The Mac takes a closed input for a caller that went away, so it stays open until the answer is there.
    let sent = asks.write_all(format!("{request}\n").as_bytes());
    let waiting = if let Some(prompt) = prompt {
        OPEN.lock().unwrap_or_else(|e| e.into_inner()).insert(prompt, child);
        None
    } else {
        Some(child)
    };
    let mut line = String::new();
    let read = sent.and_then(|()| says.read_to_string(&mut line));
    drop(asks);
    if let Some(mut child) = waiting.or_else(|| OPEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&prompt?)) {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        return Err(Refused::ByPerson); // It was taken back.
    }
    read.map_err(|e| away(format!(": {e}")))?;
    let answer: Answer = serde_json::from_str(&line).map_err(|_| away(String::new()))?;
    let data = BASE64.decode(answer.data).map_err(|_| away(String::new()))?;
    match answer.status {
        0 => Ok(data),
        1 => Err(Refused::ByPerson),
        _ => Err(Refused::ByMac(String::from_utf8_lossy(&data).into_owned())),
    }
}

/// Lists of sign-ins ask this all the time, so an older answer serves until the next one is there.
pub fn available() -> bool {
    static KNOWN: Mutex<Option<(Instant, bool)>> = Mutex::new(None);
    if host().is_none() {
        return false;
    }
    let now = || ask_mac(None, &json!({ "op": "available" })).is_ok();
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    match *known {
        Some((at, answer)) if at.elapsed() < ASKED_AGAIN_AFTER => answer,
        Some((_, answer)) => {
            *known = Some((Instant::now(), answer));
            drop(known);
            std::thread::spawn(move || {
                let answer = now();
                *KNOWN.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), answer));
            });
            answer
        }
        None => {
            let answer = now();
            *known = Some((Instant::now(), answer));
            answer
        }
    }
}

pub fn make_key() -> Result<Vec<u8>, Refused> {
    ask_mac(None, &json!({ "op": "make_key" }))
}

pub fn make_hands_free_key() -> Result<Vec<u8>, Refused> {
    ask_mac(None, &json!({ "op": "make_hands_free_key" }))
}

/// The same as `nb_touch_seal`. It needs no key of the Mac, and a list of hundreds of passwords would take minutes there.
pub fn seal(public: &[u8], secret: &[u8], label: &str) -> Result<Vec<u8>, Refused> {
    let sealed = || -> Result<Vec<u8>, ring::error::Unspecified> {
        let random = SystemRandom::new();
        let once = EphemeralPrivateKey::generate(&ECDH_P256, &random)?;
        let sender = once.compute_public_key()?;
        let mut nonce = [0; 12];
        random.fill(&mut nonce)?;
        let key = agree_ephemeral(once, &UnparsedPublicKey::new(&ECDH_P256, public), |shared| {
            let mut key = [0; 32];
            Salt::new(HKDF_SHA256, sender.as_ref()).extract(shared).expand(&[b"nb-code sign-in"], HKDF_SHA256)?.fill(&mut key)?;
            UnboundKey::new(&AES_256_GCM, &key)
        })??;
        let mut content = secret.to_vec();
        LessSafeKey::new(key).seal_in_place_append_tag(Nonce::assume_unique_for_key(nonce), Aad::from(label.as_bytes()), &mut content)?;
        Ok([sender.as_ref(), &nonce, &content].concat())
    };
    sealed().map_err(|_| Refused::ByMac("the sign-in could not be sealed".into()))
}

pub fn open(prompt: u64, private: &[u8], sealed: &[u8], label: &str, reason: &str) -> Result<Vec<u8>, Refused> {
    let (key, sealed) = (BASE64.encode(private), BASE64.encode(sealed));
    ask_mac(Some(prompt), &json!({ "op": "open", "key": key, "sealed": sealed, "label": label, "reason": reason }))
}

pub fn open_hands_free(private: &[u8], sealed: &[u8], label: &str) -> Result<Vec<u8>, Refused> {
    ask_mac(None, &json!({ "op": "open_hands_free", "key": BASE64.encode(private), "sealed": BASE64.encode(sealed), "label": label }))
}

pub fn grant(prompt: u64, request: &str) -> Result<Vec<u8>, Refused> {
    ask_mac(Some(prompt), &json!({ "op": "grant", "request": BASE64.encode(request) }))
}

pub fn confirm(prompt: u64, reason: &str) -> Result<(), Refused> {
    ask_mac(Some(prompt), &json!({ "op": "confirm", "reason": reason })).map(|_| ())
}

pub fn cancel(prompt: u64) {
    if let Some(mut child) = OPEN.lock().unwrap_or_else(|e| e.into_inner()).remove(&prompt) {
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// The windows are on this computer, not on the Mac.
pub fn bring_forward(_: u32) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plays the Mac, by the name it is called.
    const STAND_IN: &str = r#"
import base64, json, sys, time
host, asked = sys.argv[1], json.loads(sys.stdin.readline())
say = lambda status, data=b"": print(json.dumps({"status": status, "data": base64.b64encode(data).decode()}), flush=True)
if host == "off": sys.exit(255)
elif host == "waits": time.sleep(60)
elif host == "says-no": say(1)
elif host == "broken": say(2, b"no Secure Enclave")
else: say(0, json.dumps(asked).encode())
"#;

    pub(super) fn way_to(host: &str) -> Command {
        // For a try with a real Mac, see below.
        if std::env::var_os("NB_KEEPER_REAL").is_some() {
            let mut ssh = Command::new("ssh");
            ssh.args(["-o", "BatchMode=yes", "--", host]);
            ssh.arg("'Library/Application Support/NB Code Sign-ins/NB Code Sign-ins.app/Contents/MacOS/nb-keeper' relay");
            return ssh;
        }
        let mut python = Command::new("python3");
        python.args(["-I", "-c", STAND_IN, host]);
        python
    }

    /// The tests share one environment.
    static ALONE: Mutex<()> = Mutex::new(());

    fn as_mac<T>(name: &str, test: impl FnOnce() -> T) -> T {
        let _alone = ALONE.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: only these tests read or write this variable, one at a time.
        unsafe { std::env::set_var("NB_SIGN_IN_MAC", name) };
        let result = test();
        unsafe { std::env::remove_var("NB_SIGN_IN_MAC") };
        result
    }

    #[test]
    fn the_mac_gets_what_it_needs_and_its_answers_are_told_apart() {
        let asked = as_mac("mini", || open_hands_free(b"key", b"sealed", "Password\nshop.example\nada\n")).unwrap();
        let asked: Value = serde_json::from_slice(&asked).unwrap();
        assert_eq!(asked["op"], "open_hands_free");
        assert_eq!(asked["label"], "Password\nshop.example\nada\n");
        assert!(matches!(as_mac("says-no", || confirm(1, "sign in")), Err(Refused::ByPerson)));
        assert!(matches!(as_mac("broken", make_key), Err(Refused::ByMac(why)) if why == "no Secure Enclave"));
        assert!(matches!(as_mac("off", make_key), Err(Refused::ByMac(why)) if why.contains("off, the Mac that keeps your sign-ins")));
    }

    #[test]
    fn a_prompt_nobody_waits_for_is_taken_back() {
        as_mac("waits", || {
            let began = Instant::now();
            let prompt = std::thread::spawn(|| confirm(7, "sign in"));
            while !OPEN.lock().unwrap().contains_key(&7) {
                std::thread::sleep(Duration::from_millis(20));
            }
            cancel(7);
            assert!(matches!(prompt.join().unwrap(), Err(Refused::ByPerson)));
            assert!(began.elapsed() < Duration::from_secs(20));
        });
    }

    #[test]
    fn only_a_name_can_be_a_mac() {
        for bad in ["", "-oProxyCommand=evil", "a b", "mini;ls", "mini\nother"] {
            assert_eq!(as_mac(bad, host), None, "{bad:?}");
        }
        assert_eq!(as_mac("me@mac-mini.local", host).as_deref(), Some("me@mac-mini.local"));
    }

    /// With a Mac that was set up: `NB_KEEPER_REAL=mac-mini cargo test -p nb-core a_real_mac -- --ignored`
    #[test]
    #[ignore = "needs a Mac that keeps sign-ins"]
    fn a_real_mac_opens_only_what_was_sealed_for_the_same_site() {
        let host = std::env::var("NB_KEEPER_REAL").unwrap();
        as_mac(&host, || {
            let mut public = make_hands_free_key().unwrap();
            let private = public.split_off(65);
            let label = "Password\nshop.example\nada\n\nhands_free";
            let sealed = seal(&public, b"only a test", label).unwrap();
            assert_eq!(open_hands_free(&private, &sealed, label).unwrap(), b"only a test");
            assert!(open_hands_free(&private, &sealed, &label.replace("shop", "evil")).is_err());
        });
    }
}
