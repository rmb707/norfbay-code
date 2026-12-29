//! What people type into the pages themselves. A script beside the page's own tells of every real input, so nobody has to
//! guess from what a field holds whether its owner typed it or the site filled it in.

use crate::browser::{CdpClient, WORLD, wait_until_loaded};
use crate::browser_typed::{EVERY_JS, TYPED_INTO};
use anyhow::Result;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// What that script calls. No script of the page or of an agent can.
pub(crate) const BINDING: &str = "nbTells";
/// What it is called with in a page that was loaded again when its owner came to a password.
pub(crate) const BEGINS_AGAIN: &str = "begins again";
/// Someone who typed a password and then nothing for this long is no longer at it.
const STILL_AT_IT: Duration = Duration::from_secs(30);
/// Half a password waits this long for the rest, for example while they look it up.
const LOOKS_IT_UP: Duration = Duration::from_secs(300);
/// What the script calls it with when a form was sent.
const SENT: &str = "sent";
/// How late Chrome can tell of a key when the computer is busy.
const COMES_LATE: Duration = Duration::from_secs(3);
/// A page that is busy for longer doesn't say what is in it.
const ANSWERS_WITHIN: Duration = Duration::from_secs(2);
/// A page can make up inputs of its own. Nobody types so many passwords before an agent looks.
const MOST_FIELDS: usize = 50;

/// A page that is written anew with `document.open` loses its listeners and gets them again, but never twice. It also
/// remembers which fields got an input, whoever or whatever made it.
const LISTENS_JS: &str = r#"(() => {
  const isAccount = IS_ACCOUNT;
  // Not by its label or the words beside it: a message about passwords is none, and what this finds is taken out again.
  const isSecret = (el, names = `${el.name} ${el.id} ${el.autocomplete}`) =>
    el.type === 'password' || getComputedStyle(el).webkitTextSecurity !== 'none' || (el.type !== 'email' && /passw|passphrase|pwd|one-time-code/i.test(names));
  globalThis.nbFields ??= [];
  globalThis.nbFilled ??= new WeakSet();
  globalThis.nbListens ??= (event) => {
    const el = event.composedPath()[0], isField = typeof el.value === 'string';
    if (event.type === 'input') {
      nbFilled.add(el);
      if (!isField || !isSecret(el)) globalThis.nbHasEntries = true;
    }
    if (!event.isTrusted) return;
    if (event.type === 'submit') return nbTells('SENT');
    // One that shows its password by now hid it when they came to it.
    if (isField && !nbFields.includes(el) && isSecret(el)) nbFields.push(el);
    if (event.type !== 'input') return;
    const at = nbFields.indexOf(el);
    const accounts = () => [...document.querySelectorAll('input')].filter((other) => other !== el && isAccount(other)).map(({ value }) => value);
    nbTells(JSON.stringify(at < 0 ? null : { at, name: el.name || el.id, text: el.value, accounts: accounts() }));
  };
  const attach = () => {
    for (const type of ['focusin', 'input', 'submit']) addEventListener(type, nbListens, true);
  };
  attach();
  // document.open clears window listeners. Some engines omit Page.documentOpened.
  if (!globalThis.nbDocumentObserver) {
    globalThis.nbDocumentObserver = new MutationObserver(attach);
    nbDocumentObserver.observe(document, { childList: true });
  }
})()"#;

/// Whether anything in a page would be lost by loading it again. Some sites write what a field holds into its
/// attributes too, so there only the input tells, and the field can be gone when a form has several steps.
const IS_FILLED_IN_JS: &str = r#"((page) => {
  const isFilled = (el) => {
    const view = el.ownerDocument.defaultView;
    if (view?.nbHasEntries) return true;
    if (view?.nbFilled?.has(el)) return el.value !== '';
    if (el.type === 'select-one') {
      const options = [...el.options];
      return el.selectedOptions[0] !== (options.findLast((one) => one.defaultSelected) ?? options.find((one) => !one.disabled));
    }
    if (Element.prototype.matches.call(el, '[type=checkbox], [type=radio]')) return el.checked !== el.defaultChecked;
    return Element.prototype.matches.call(el, TYPED_INTO) && !['range', 'color'].includes(el.type) && el.value !== el.defaultValue;
  };
  for (const el of (EVERY)(page)) if (isFilled(el)) return true;
  return false;
})"#;

/// Whether what they type into an element shows. Where that can't be told, as in a closed web component, it doesn't.
pub(crate) const IS_OPEN_JS: &str = r#"((el) =>
  (typeof el.value === 'string' || el.isContentEditable === true || el === el.ownerDocument.body) && getComputedStyle(el).webkitTextSecurity === 'none')"#;

/// How a page asks for a password. In Portuguese that word is also in the ones for a drawing and a review.
const SAYS_PASSWORD: &str = "/passw|passphrase|passcode|pwd|contrase|mot de passe|(?<!de|re)senha|парол|密码|密碼|パスワード|비밀번호/i";

/// Whether a field asks for a password, also when it shows what is typed: by its name, its label or hint, or where it has
/// neither, by the few words around it. A script that draws a login of its own has to say so somewhere. A box for a
/// message or a number is one only if it says so itself, in fewer words than "Never include any passwords here".
/// `known` keeps what was read for other fields, because a page can have thousands and `el.labels` reads all of it.
const IS_PASSWORD_JS: &str = r#"((el, known = new Map()) => {
  const isLine = el.localName === 'input' && ['text', 'search', 'tel', 'url', 'password'].includes(el.type);
  if (!isLine && !Element.prototype.matches.call(el, 'textarea, input[type=number]')) return false;
  const once = (at, read) => (known.has(at) || known.set(at, read()), known.get(at));
  const root = el.getRootNode();
  const labels = once(root, () => Map.groupBy(root.querySelectorAll('label'), (label) => label.control)).get(el) ?? [];
  let words = [el.placeholder, el.ariaLabel, ...labels.map((label) => label.textContent)].join(' ').trim();
  for (let at = el.parentElement; isLine && at && !words; at = at.parentElement) words = once(at, () => at.textContent.trim().slice(0, 60));
  return SAYS_PASSWORD.test([el.name, el.id, el.autocomplete, words.length < (isLine ? 60 : 30) ? words : ''].join(' '));
})"#;

const REMEMBERS_JS: &str = r#"globalThis.nbHid ??= new Set();
for (const el of (EVERY)(document)) if (getComputedStyle(el).webkitTextSecurity !== 'none') nbHid.add(el);"#;

/// What gets their next key. A page can call an element `activeElement`, so this doesn't ask by that name.
pub(crate) const FOCUSED_JS: &str = r#"(() => {
  const focused = Object.getOwnPropertyDescriptor(Document.prototype, 'activeElement').get;
  let at = focused.call(document);
  for (let inside; (inside = at?.shadowRoot?.activeElement ?? (at?.contentDocument && focused.call(at.contentDocument))); ) at = inside;
  return at;
})()"#;

/// Whether a field takes the user name.
pub(crate) const IS_ACCOUNT_JS: &str = r#"((el, names = `${el.name} ${el.id} ${el.autocomplete}`) =>
  el.type === 'email' || (/user|login|mail|account|phone/i.test(names) && !/pass|pwd/i.test(names)))"#;

/// A field that hides what is typed, and what its owner typed there.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Field {
    /// Its place in `nbFields`.
    at: usize,
    pub(crate) name: String,
    pub(crate) text: String,
    /// The user names beside it.
    pub(crate) accounts: Vec<String>,
    /// Where it is, as Chrome calls the page and the script's context. No context when it is gone.
    #[serde(skip)]
    pub(crate) page: String,
    #[serde(skip)]
    context: Option<Value>,
}

/// What its owner typed into the pages of a session since an agent looked last.
#[derive(Default)]
pub(crate) struct ByHand {
    fields: Vec<Field>,
    last: Option<Instant>,
    /// They typed something that they didn't send yet.
    is_half: bool,
    /// The page that was loaded again when they were about to type one.
    here: Option<String>,
    /// When they said that they are done.
    done: Option<Instant>,
    /// Where NB Code or a script of an agent types right now, a page for each.
    others: Vec<String>,
}

impl ByHand {
    /// The script in `page` tells of an input.
    pub(crate) fn hears(&mut self, page: &str, params: &Value) {
        if params["payload"] == BEGINS_AGAIN {
            (self.here, self.last) = (Some(page.into()), Some(Instant::now()));
            return;
        }
        if params["payload"] == SENT {
            self.is_half = false;
            return;
        }
        // One with half a letter in it is left out: mended, it would be another password.
        let told = serde_json::from_str::<Option<Field>>(params["payload"].as_str().unwrap_or_default());
        let Some(told) = told.ok().filter(|_| !self.others.iter().any(|other| other == page)) else { return };
        if self.done.is_none_or(|done| done.elapsed() > COMES_LATE) {
            self.last = Some(Instant::now());
        }
        let Some(mut told) = told.filter(|told| !told.text.is_empty()) else { return };
        (told.page, told.context) = (page.into(), Some(params["executionContextId"].clone()));
        // What was replaced as a whole can already be somewhere else in the page.
        let goes_on = |known: &Field| known.text.starts_with(&told.text) || told.text.starts_with(&known.text);
        let is_same = |known: &Field| (known.at, &known.page, &known.context) == (told.at, &told.page, &told.context);
        self.fields.retain(|known| !(is_same(known) && goes_on(known)));
        if self.fields.len() == MOST_FIELDS {
            self.fields.remove(0);
        }
        self.fields.push(told);
        self.is_half = true;
    }

    /// The page left one of its contexts, or all.
    pub(crate) fn leaves(&mut self, page: &str, context: Option<&Value>) {
        self.here.take_if(|here| here == page && context.is_none());
        for field in self.fields.iter_mut().filter(|field| field.page == page) {
            field.context.take_if(|own| context.is_none_or(|context| context == own));
        }
    }

    /// Whether someone is typing a password. Taking it out would take it from them, and a script of an agent would have
    /// them begin again.
    pub(crate) fn goes_on(&self) -> bool {
        let is_at_one = self.here.is_some() || self.fields.iter().any(|field| field.context.is_some());
        is_at_one && self.last.is_some_and(|last| last.elapsed() < STILL_AT_IT)
    }

    /// The fields that can still wait for the rest of a password.
    pub(crate) fn half_typed(&self) -> Vec<Field> {
        let waits = self.is_half && self.last.is_some_and(|last| last.elapsed() < LOOKS_IT_UP);
        if waits { self.fields.clone() } else { Vec::new() }
    }

    /// They say that they are done.
    pub(crate) fn is_done(&mut self) {
        (self.here, self.last, self.done) = (None, None, Some(Instant::now()));
    }

    pub(crate) fn take(&mut self) -> Vec<Field> {
        self.here = None;
        std::mem::take(&mut self.fields)
    }
}

impl Field {
    /// Marks the field like the ones that NB Code types into, so that it is emptied whatever it holds by then.
    pub(crate) async fn mark(&self, page: &CdpClient) {
        let Some(context) = &self.context else { return };
        let mark = format!("(globalThis.nbTyped ??= new Set()).add(nbFields[{}])", self.at);
        let _ = page.call("Runtime.evaluate", json!({ "expression": mark, "contextId": context })).await;
    }

    /// Whether the page still shows it with something in it.
    pub(crate) async fn is_shown(&self, page: &CdpClient) -> bool {
        let Some(context) = &self.context else { return false };
        let look = format!("((el) => el.isConnected && el.value !== '' && el.checkVisibility())(nbFields[{}])", self.at);
        let shown = page.call("Runtime.evaluate", json!({ "expression": look, "contextId": context }));
        tokio::time::timeout(ANSWERS_WITHIN, shown).await.is_ok_and(|shown| shown.is_ok_and(|shown| shown["result"]["value"] == true))
    }
}

/// Hears of what people type in this page from now on.
pub(crate) fn listen(cdp: &Arc<CdpClient>) {
    let (mut events, page) = (cdp.events(), Arc::downgrade(cdp));
    let script = LISTENS_JS.replace("IS_ACCOUNT", IS_ACCOUNT_JS).replace("SENT", SENT);
    cdp.tell(None, "Runtime.addBinding", json!({ "name": BINDING, "executionContextName": WORLD }));
    let on_every_page = json!({ "source": script, "worldName": WORLD, "runImmediately": true });
    cdp.tell(None, "Page.addScriptToEvaluateOnNewDocument", on_every_page);
    tokio::spawn(async move {
        while let Some(event) = events.recv().await {
            if event["method"] != "Page.documentOpened" || !event["sessionId"].is_null() {
                continue;
            }
            let Some(cdp) = page.upgrade() else { return };
            let _ = cdp.run_in_frame(&event["params"]["frame"]["id"], &script, true).await;
        }
    });
}

/// Types something that is not from the owner's hand.
pub(crate) async fn not_by_hand<T>(cdp: &CdpClient, typing: impl Future<Output = Result<T>>) -> Result<T> {
    struct Types<'a>(&'a CdpClient);
    impl Drop for Types<'_> {
        fn drop(&mut self) {
            let mut by_hand = self.0.by_hand.lock().expect("by hand lock");
            let own = by_hand.others.iter().position(|page| page == self.0.target());
            own.map(|at| by_hand.others.swap_remove(at));
        }
    }
    cdp.by_hand.lock().expect("by hand lock").others.push(cdp.target().into());
    let _types = Types(cdp);
    let typed = typing.await;
    // Chrome confirms a key before the script tells of it. After this answer it has.
    let _ = cdp.call("Runtime.evaluate", json!({ "expression": "0" })).await;
    typed
}

/// Whether anything in the page hides what is typed into it, as a password field does: visible or not, also inside web
/// components that are closed to scripts, and in frames. A script can call a field anything, but not hide this.
pub(crate) async fn hides_typing(cdp: &CdpClient) -> Result<bool> {
    let hidden = ["disc", "circle", "square"].map(|dots| json!({ "name": "-webkit-text-security", "value": dots }));
    let look = async || {
        let page = cdp.call("DOM.getDocument", json!({ "depth": 0 })).await?;
        let within = json!({ "nodeId": page["root"]["nodeId"], "computedStyles": hidden, "pierce": true });
        let found = cdp.call("DOM.getNodesForSubtreeByStyle", within).await?;
        Ok(found["nodeIds"].as_array().is_some_and(|found| !found.is_empty()))
    };
    if let Ok(hides) = look().await {
        return Ok(hides);
    }
    wait_until_loaded(cdp).await; // It went on to another page meanwhile.
    look().await
}

pub(crate) fn is_filled_in_js() -> String {
    IS_FILLED_IN_JS.replace("EVERY", EVERY_JS).replace("TYPED_INTO", TYPED_INTO)
}

pub(crate) fn is_password_js() -> String {
    IS_PASSWORD_JS.replace("SAYS_PASSWORD", SAYS_PASSWORD)
}

/// Whether a field of the page asks for a password and shows what is typed. A page that doesn't say can have one.
pub(crate) async fn asks_openly(cdp: &CdpClient) -> bool {
    let is_there =
        "((is, known) => { for (const el of (EVERY)(document)) if (is(el, known)) return true; return false; })(IS_PASSWORD, new Map())";
    says(cdp, &is_there.replace("EVERY", EVERY_JS).replace("IS_PASSWORD", &is_password_js())).await != Some(false)
}

/// Before a script of an agent runs, which can make such a field look like any other. So the page remembers them.
pub(crate) fn remembers_hiding(cdp: &CdpClient) {
    cdp.tell_worlds(&REMEMBERS_JS.replace("EVERY", EVERY_JS));
}

/// Whether something was filled in here that loading the page again would lose. One that doesn't say counts too.
pub(crate) async fn is_filled_in(cdp: &CdpClient) -> bool {
    says(cdp, &format!("{}(document)", is_filled_in_js())).await != Some(false)
}

/// Whether what they type next goes into something that shows it and always did, or into a frame of another site.
pub(crate) async fn types_openly(cdp: &CdpClient) -> bool {
    let shows = format!("((at) => !!at && !globalThis.nbHid?.has(at) && !{}(at) && {IS_OPEN_JS}(at))({FOCUSED_JS})", is_password_js());
    says(cdp, &shows).await == Some(true)
        || tokio::time::timeout(ANSWERS_WITHIN, types_apart(cdp)).await.is_ok_and(|apart| apart.unwrap_or(false))
}

/// Whether it goes into a frame that Chrome runs apart from this page, so that no script of this site can reach it.
async fn types_apart(cdp: &CdpClient) -> Result<bool> {
    let focused = cdp.object_isolated(FOCUSED_JS).await?;
    let about = cdp.call("DOM.describeNode", json!({ "objectId": focused })).await?;
    let together = cdp.call("Page.getFrameTree", json!({})).await?.to_string();
    Ok(about["node"]["frameId"].as_str().is_some_and(|frame| !together.contains(frame)))
}

async fn says(cdp: &CdpClient, script: &str) -> Option<bool> {
    tokio::time::timeout(ANSWERS_WITHIN, cdp.evaluate_isolated(script)).await.ok()?.ok()?.as_bool()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(at: usize, text: &str, context: u64) -> Value {
        let payload = json!({ "at": at, "name": "password", "text": text, "accounts": [] }).to_string();
        json!({ "payload": payload, "executionContextId": context })
    }

    fn texts(by_hand: &ByHand) -> Vec<&str> {
        by_hand.fields.iter().map(|field| field.text.as_str()).collect()
    }

    #[test]
    fn a_password_is_known_as_it_was_in_the_end_and_before_it_was_replaced() {
        let mut by_hand = ByHand::default();
        for text in ["o", "ol", "olx", "ol", "old", "n", "ne", "new", ""] {
            by_hand.hears("p1", &told(0, text, 1));
        }
        assert_eq!(texts(&by_hand), ["old", "new"]);
        by_hand.hears("p1", &told(1, "new", 1));
        by_hand.hears("p2", &told(0, "newer", 1));
        assert_eq!(texts(&by_hand), ["old", "new", "new", "newer"], "other fields count for themselves");
        for nth in 0..MOST_FIELDS {
            by_hand.hears("p3", &told(nth, "made up", 1));
        }
        assert_eq!(by_hand.take().len(), MOST_FIELDS);
        assert!(by_hand.take().is_empty());
    }

    #[test]
    fn someone_types_a_password_until_they_stop_or_leave_the_page() {
        let mut by_hand = ByHand::default();
        by_hand.hears("p1", &json!({ "payload": "null", "executionContextId": 1 }));
        assert!(!by_hand.goes_on(), "no password");
        by_hand.hears("p1", &told(0, "test pass 1", 1));
        assert!(by_hand.goes_on());
        by_hand.last = Instant::now().checked_sub(STILL_AT_IT);
        assert!(!by_hand.goes_on(), "they went away");
        by_hand.hears("p1", &json!({ "payload": "null", "executionContextId": 1 }));
        assert!(by_hand.goes_on(), "they type in another field of the form");
        by_hand.last = Instant::now().checked_sub(STILL_AT_IT);
        assert!(!by_hand.goes_on() && by_hand.half_typed().len() == 1);
        by_hand.hears("p1", &json!({ "payload": SENT, "executionContextId": 1 }));
        assert!(by_hand.half_typed().is_empty(), "they sent it");
        by_hand.hears("p1", &told(0, "test pass 1", 1));
        by_hand.leaves("p2", None);
        by_hand.leaves("p1", Some(&json!(2)));
        assert!(by_hand.goes_on(), "another page or frame");
        by_hand.leaves("p1", Some(&json!(1)));
        assert!(!by_hand.goes_on() && texts(&by_hand) == ["test pass 1"], "the next page can still show it");
    }

    #[test]
    fn someone_who_has_to_begin_again_gets_the_time_for_it() {
        let begins_again = json!({ "payload": BEGINS_AGAIN, "executionContextId": 1 });
        let mut by_hand = ByHand::default();
        by_hand.hears("p1", &begins_again);
        by_hand.leaves("p1", Some(&json!(1)));
        by_hand.leaves("p2", None);
        assert!(by_hand.goes_on(), "a frame or another page went on");
        by_hand.last = Instant::now().checked_sub(STILL_AT_IT);
        assert!(!by_hand.goes_on(), "they went away");
        by_hand.hears("p1", &begins_again);
        by_hand.leaves("p1", None);
        assert!(!by_hand.goes_on(), "they are signed in");
    }

    #[test]
    fn what_nb_code_types_is_not_by_hand() {
        let mut by_hand = ByHand { others: vec!["p1".into()], ..ByHand::default() };
        by_hand.hears("p1", &told(0, "typed by an agent", 1));
        assert!(by_hand.fields.is_empty() && by_hand.last.is_none());
        by_hand.hears("p2", &told(0, "typed by hand", 1));
        assert!(by_hand.goes_on() && by_hand.take().len() == 1, "in another page meanwhile");
        by_hand.others.clear();
        by_hand.hears("p1", &told(0, "typed by hand", 1));
        by_hand.is_done();
        assert!(!by_hand.goes_on() && texts(&by_hand) == ["typed by hand"]);
        by_hand.hears("p1", &told(0, "typed by hand 1", 1));
        assert!(!by_hand.goes_on() && texts(&by_hand) == ["typed by hand 1"], "the last key came late");
        by_hand.done = Instant::now().checked_sub(COMES_LATE + Duration::from_millis(1));
        by_hand.hears("p1", &told(0, "typed by hand 12", 1));
        assert!(by_hand.goes_on(), "they type again");
    }
}
