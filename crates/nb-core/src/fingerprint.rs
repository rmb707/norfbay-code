//! Secrets that only the owner's fingerprint opens, or the password of their Mac. The key stays inside the Mac's
//! Secure Enclave (`native/touch.swift`), so the files alone open nothing, on this Mac or another one. It doesn't
//! protect what is open: a program that runs as the owner can watch the browser while it is being signed in, and can
//! show the same prompt.

#[cfg(not(target_os = "macos"))]
use crate::keeper as mac;
use anyhow::Result;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// How long a prompt stays before it counts as a no. People are often in another room.
const PROMPT_STAYS: Duration = Duration::from_secs(120);
/// A list takes longer to read.
const LIST_STAYS: Duration = Duration::from_secs(300);

#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("the fingerprint was not given")]
    ByPerson,
    #[error("{0}")]
    ByMac(String),
}

/// The Mac that keeps the keys for this computer, when it is another one.
pub fn keeper() -> Option<String> {
    #[cfg(target_os = "macos")]
    return None;
    #[cfg(not(target_os = "macos"))]
    mac::host()
}

/// Whether this computer, or the Mac that keeps its keys, can ask for a fingerprint or its owner's password. Never while something is tried out:
/// tests and staging must not put a prompt on anyone's screen.
pub fn is_available() -> bool {
    !crate::is_trial() && mac::available()
}

/// Website accounts are requested only by the owner. Tests never use the real Keychain.
#[cfg(target_os = "macos")]
pub(crate) fn site_keychain(host: &str, name: &str) -> Result<Vec<u8>, Refused> {
    if !is_available() {
        return Err(Refused::ByMac("Keychain sign-in is unavailable".into()));
    }
    mac::site_keychain(host, name)
}

/// A new key: what seals for it, and what the Secure Enclave needs to find it again.
pub fn new_key() -> Result<(Vec<u8>, Vec<u8>)> {
    let mut public = mac::make_key().map_err(anyhow::Error::from)?;
    let private = public.split_off(PUBLIC_KEY);
    Ok((public, private))
}

/// A hardware-bound Secure Enclave key that opens without a Touch ID prompt, for sign-ins the owner explicitly allowed
/// agents to use hands-free.
pub fn new_hands_free_key() -> Result<(Vec<u8>, Vec<u8>)> {
    let mut public = mac::make_hands_free_key().map_err(anyhow::Error::from)?;
    let private = public.split_off(PUBLIC_KEY);
    Ok((public, private))
}

const PUBLIC_KEY: usize = 65;

/// Asks nobody. `label` is what the secret belongs to, and it only opens for the same one.
pub fn seal(public: &[u8], secret: &[u8], label: &str) -> Result<Vec<u8>> {
    Ok(mac::seal(public, secret, label)?)
}

/// Asks for the fingerprint and waits. macOS shows `"NB Code" is trying to`, and then the reason.
pub async fn open(private: Vec<u8>, sealed: Vec<u8>, label: String, reason: String) -> Result<Vec<u8>, Refused> {
    prompt(move |number| mac::open(number, &private, &sealed, &label, &reason)).await
}

/// Opens a secret sealed with the hands-free Secure Enclave key without showing any prompt.
pub async fn open_hands_free(private: Vec<u8>, sealed: Vec<u8>, label: String) -> Result<Vec<u8>, Refused> {
    tokio::task::spawn_blocking(move || mac::open_hands_free(&private, &sealed, &label))
        .await
        .unwrap_or_else(|e| Err(Refused::ByMac(e.to_string())))
}

/// How many one prompt can name. The Mac that keeps keys for another computer shows longer lists in a window.
pub fn names_in_a_prompt() -> usize {
    if keeper().is_some() { usize::MAX } else { 12 }
}

/// Seals many secrets again for the key that asks nobody, after one yes for all. `request` is described in `touch.swift`.
pub async fn grant(request: serde_json::Value) -> Result<Vec<u8>, Refused> {
    prompt_for(LIST_STAYS, move |number| mac::grant(number, &request)).await
}

/// Takes back what `grant` allowed. A Mac that keeps its own keys has no list of that: there each program of the owner can use them.
pub fn revoke(sealed: &[String]) -> Result<(), Refused> {
    #[cfg(not(target_os = "macos"))]
    if keeper().is_some() && !crate::is_trial() && !sealed.is_empty() {
        return mac::revoke(sealed);
    }
    let _ = sealed;
    Ok(())
}

/// Asks for the fingerprint as a yes.
pub async fn confirm(reason: String) -> Result<(), Refused> {
    prompt(move |number| mac::confirm(number, &reason)).await
}

/// Takes the prompt off the screen when whoever waited for it no longer does.
struct Shown(u64);

impl Drop for Shown {
    fn drop(&mut self) {
        mac::cancel(self.0);
    }
}

async fn prompt<T: Send + 'static>(ask: impl FnOnce(u64) -> Result<T, Refused> + Send + 'static) -> Result<T, Refused> {
    prompt_for(PROMPT_STAYS, ask).await
}

async fn prompt_for<T: Send + 'static>(
    stays: Duration,
    ask: impl FnOnce(u64) -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    /// Two prompts on top of each other would leave the person guessing which one the finger answers.
    static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let _turn = ONE_AT_A_TIME.lock().await;
    let shown = Shown(NEXT.fetch_add(1, Ordering::Relaxed));
    let number = shown.0;
    let asked = tokio::task::spawn_blocking(move || ask(number));
    match tokio::time::timeout(stays, asked).await {
        Ok(answer) => answer.unwrap_or_else(|e| Err(Refused::ByMac(e.to_string()))),
        Err(_) => Err(Refused::ByPerson),
    }
}

/// Brings a program's windows to the front.
pub fn bring_forward(pid: u32) -> bool {
    mac::bring_forward(pid)
}

/// Whether a program can show windows or only works in the background. Nothing for one that the Mac has not heard from, as when
/// it has only just begun.
#[cfg(target_os = "macos")]
pub fn shows_windows(pid: u32) -> Option<bool> {
    mac::shows_windows(pid)
}

#[cfg(target_os = "macos")]
mod mac {
    use super::Refused;

    unsafe extern "C" {
        fn nb_site_keychain(
            host: *const u8,
            host_size: isize,
            name: *const u8,
            name_size: isize,
            out: *mut *mut u8,
            size: *mut isize,
        ) -> i32;
        fn nb_touch_available() -> bool;
        fn nb_touch_make_key(out: *mut *mut u8, size: *mut isize) -> i32;
        fn nb_touch_make_hands_free_key(out: *mut *mut u8, size: *mut isize) -> i32;
        fn nb_touch_seal(
            public: *const u8,
            public_size: isize,
            secret: *const u8,
            secret_size: isize,
            label: *const u8,
            label_size: isize,
            out: *mut *mut u8,
            size: *mut isize,
        ) -> i32;
        fn nb_touch_open(
            prompt: u64,
            private: *const u8,
            private_size: isize,
            sealed: *const u8,
            sealed_size: isize,
            label: *const u8,
            label_size: isize,
            reason: *const u8,
            reason_size: isize,
            out: *mut *mut u8,
            size: *mut isize,
        ) -> i32;
        fn nb_touch_open_hands_free(
            private: *const u8,
            private_size: isize,
            sealed: *const u8,
            sealed_size: isize,
            label: *const u8,
            label_size: isize,
            out: *mut *mut u8,
            size: *mut isize,
        ) -> i32;
        fn nb_touch_confirm(prompt: u64, reason: *const u8, reason_size: isize, out: *mut *mut u8, size: *mut isize) -> i32;
        fn nb_touch_grant(prompt: u64, request: *const u8, request_size: isize, out: *mut *mut u8, size: *mut isize) -> i32;
        fn nb_touch_cancel(prompt: u64);
        fn nb_touch_free(bytes: *mut u8, size: isize);
        fn nb_bring_forward(pid: i32) -> bool;
        fn nb_shows_windows(pid: i32) -> i32;
    }

    fn size(bytes: &[u8]) -> isize {
        bytes.len() as isize
    }

    /// Takes over what the Swift part gave, or its reason for giving nothing.
    fn take(call: impl FnOnce(*mut *mut u8, *mut isize) -> i32) -> Result<Vec<u8>, Refused> {
        let (mut bytes, mut count) = (std::ptr::null_mut(), 0);
        let outcome = call(&mut bytes, &mut count);
        let given = if bytes.is_null() {
            Vec::new()
        } else {
            // SAFETY: the Swift part allocated `count` bytes there and gave them up. It frees them itself.
            unsafe {
                let copy = std::slice::from_raw_parts(bytes, count as usize).to_vec();
                nb_touch_free(bytes, count);
                copy
            }
        };
        match outcome {
            0 => Ok(given),
            1 => Err(Refused::ByPerson),
            _ => Err(Refused::ByMac(String::from_utf8_lossy(&given).into_owned())),
        }
    }

    // SAFETY, for all of these: each pointer comes with the length of the slice it points to, and the Swift part keeps
    // none of them after it returns.

    pub fn available() -> bool {
        unsafe { nb_touch_available() }
    }

    pub(super) fn site_keychain(host: &str, name: &str) -> Result<Vec<u8>, Refused> {
        take(|out, count| unsafe { nb_site_keychain(host.as_ptr(), host.len() as isize, name.as_ptr(), name.len() as isize, out, count) })
    }

    pub fn make_key() -> Result<Vec<u8>, Refused> {
        take(|out, count| unsafe { nb_touch_make_key(out, count) })
    }

    pub fn make_hands_free_key() -> Result<Vec<u8>, Refused> {
        take(|out, count| unsafe { nb_touch_make_hands_free_key(out, count) })
    }

    pub fn seal(public: &[u8], secret: &[u8], label: &str) -> Result<Vec<u8>, Refused> {
        let label = label.as_bytes();
        take(|out, count| unsafe {
            nb_touch_seal(public.as_ptr(), size(public), secret.as_ptr(), size(secret), label.as_ptr(), size(label), out, count)
        })
    }

    pub fn open(prompt: u64, private: &[u8], sealed: &[u8], label: &str, reason: &str) -> Result<Vec<u8>, Refused> {
        let (label, reason) = (label.as_bytes(), reason.as_bytes());
        take(|out, count| unsafe {
            nb_touch_open(
                prompt,
                private.as_ptr(),
                size(private),
                sealed.as_ptr(),
                size(sealed),
                label.as_ptr(),
                size(label),
                reason.as_ptr(),
                size(reason),
                out,
                count,
            )
        })
    }

    pub fn open_hands_free(private: &[u8], sealed: &[u8], label: &str) -> Result<Vec<u8>, Refused> {
        let label = label.as_bytes();
        take(|out, count| unsafe {
            nb_touch_open_hands_free(
                private.as_ptr(),
                size(private),
                sealed.as_ptr(),
                size(sealed),
                label.as_ptr(),
                size(label),
                out,
                count,
            )
        })
    }

    pub fn confirm(prompt: u64, reason: &str) -> Result<(), Refused> {
        take(|out, count| unsafe { nb_touch_confirm(prompt, reason.as_ptr(), size(reason.as_bytes()), out, count) }).map(|_| ())
    }

    pub fn grant(prompt: u64, request: &serde_json::Value) -> Result<Vec<u8>, Refused> {
        let request = request.to_string();
        take(|out, count| unsafe { nb_touch_grant(prompt, request.as_ptr(), size(request.as_bytes()), out, count) })
    }

    pub fn cancel(prompt: u64) {
        unsafe { nb_touch_cancel(prompt) }
    }

    pub fn bring_forward(pid: u32) -> bool {
        unsafe { nb_bring_forward(pid as i32) }
    }

    pub fn shows_windows(pid: u32) -> Option<bool> {
        match unsafe { nb_shows_windows(pid as i32) } {
            -1 => None,
            known => Some(known == 1),
        }
    }
}
