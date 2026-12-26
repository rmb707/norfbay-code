//! The secrets that NB Code or the owner types into a page, and how they get out again: an agent gets the page back
//! only once none is left in its fields, its text, its address, its history or its log.

use crate::browser::{CdpClient, ManagedBrowserSession, is_cdp_navigation_error, wait_until_loaded};
use crate::browser_by_hand::IS_ACCOUNT_JS;
use anyhow::{Result, bail};
use regex::{Regex, RegexBuilder};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Duration;

/// A shorter text is part of too many others to be hidden wherever it shows.
const SHORTEST: usize = 4;
/// Nobody types more. What follows in a longer one is hidden with it.
const LONGEST: usize = 128;
/// What is cut off when a page is looked at keeps at least this much.
const CUT_AFTER: usize = 60;
/// What sites call a secret, before the name that the field itself has.
const NAMES: &str = r"pass\w*|pwd|pw|pin|code|otp|secret|key|token";
/// An agent gets no page that is stuck for longer.
const EMPTIED_WITHIN: Duration = Duration::from_secs(10);
pub(crate) const TOOK_OUT: &str = "NB Code took the password that the person typed out of this page, because no agent may see it. Don't save or send \
     this form, because the password is missing in it: the person has to do that";
/// How often to look at a page that goes on to another one meanwhile.
const LOOKS: usize = 8;

/// Types into an element of the last observation, in one go: whatever the page does meanwhile, the text lands in this
/// field of this site or nowhere.
const TYPE_JS: &str = r#"(index, origin, text, secret) => {
  const el = (globalThis.nbElements || [])[index - 1], view = el?.ownerDocument.defaultView;
  const fits = () => self.origin === origin && view?.origin === origin && el.isConnected && el.tagName === 'INPUT' && (el.type === 'password') === secret;
  if (!fits()) return false;
  if (secret) (globalThis.nbTyped ??= new Set()).add(el);
  el.focus();
  el.select();
  // The page's own scripts can have run just now.
  return fits() && el.getRootNode().activeElement === el && el.ownerDocument.execCommand('insertText', false, text);
}"#;

/// Says whether the next digit goes into a field of this site, and remembers that field.
const TAKES_DIGIT_JS: &str = r#"(origin, first) => {
  let at = document.activeElement;
  for (let inside; (inside = at?.shadowRoot?.activeElement ?? at?.contentDocument?.activeElement); ) at = inside;
  if (self.origin !== origin || at?.ownerDocument.defaultView?.origin !== origin || at.tagName !== 'INPUT' || at.type === 'password') return false;
  (globalThis.nbTyped ??= new Set()).add(at);
  if (first) at.select();
  return true;
}"#;

/// What to know about a field before a secret goes into it: its name, and everything its page holds until then.
const BEFORE_JS: &str = r#"(index) => {
  const el = (globalThis.nbElements || [])[index - 1];
  return { name: el?.name || el?.id || '', page: (HELD_JS)() };
}"#;

/// Everything a page writes down that a script can read: text, comments and attributes, also inside web components and
/// frames of the same site. Nothing that is typed goes to a frame of another one.
const HELD_JS: &str = r#"() => {
  const texts = new Set();
  const look = (root) => {
    texts.add((root.documentElement ?? root).textContent);
    const nodes = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_COMMENT);
    for (let node; (node = nodes.nextNode()); ) {
      if (node.nodeType === Node.COMMENT_NODE) { texts.add(node.data); continue; }
      for (const { value } of node.attributes) texts.add(value);
      if (node.localName === 'template' && node.content) look(node.content);
      let inside = node.shadowRoot;
      try { inside ??= node.contentDocument; } catch { /* A frame of another site. */ }
      if (inside) look(inside);
    }
  };
  look(document);
  return [...texts];
}"#;

/// The addresses that a script can read, that of the page first.
const ADDRESSES_JS: &str = "[location.href, document.referrer, ...performance.getEntries().map(({ name }) => name)]";

/// Everything in a page, also inside web components and frames.
pub(crate) const EVERY_JS: &str = r#"function* every(root) {
  for (const el of root.querySelectorAll('*')) {
    yield el;
    let inside = el.shadowRoot;
    try { inside ??= el.contentDocument; } catch { /* A frame of another site. */ }
    if (inside) yield* every(inside);
  }
}"#;

/// Empties every field that a secret was typed into or that holds the same text, also when the page shows it by now,
/// and what they go back to when their form is reset. Of `words`, which a page can have for other reasons, only fields
/// to type in that hold nothing else, and no user name. Says how many that were, or nothing when one is not empty.
const EMPTY_JS: &str = r#"(texts, words) => {
  // Each frame remembers those that its owner typed into.
  const marks = (el) => [globalThis, el.ownerDocument.defaultView].flatMap((view) => view?.nbTyped ?? []);
  const holding = [];
  for (const el of (EVERY)(document)) {
    if (typeof el.value !== 'string') continue;
    const held = [el.value, el.defaultValue ?? ''].filter(Boolean);
    const isWord = () => words.some((word) => held.includes(word)) && el.matches(TYPED_INTO) && !IS_ACCOUNT(el);
    if (held.length && (marks(el).some((typed) => typed.has(el)) || texts.some((text) => held.some((held) => held.includes(text))) || isWord())) holding.push(el);
  }
  for (const el of holding) {
    if (el.defaultValue) el.defaultValue = '';
    el.value = '';
    el.dispatchEvent(new Event('input', { bubbles: true }));
  }
  const empty = holding.every((el) => !el.value);
  if (empty) for (const el of holding) for (const typed of marks(el)) typed.delete(el);
  return empty ? holding.length : null;
}"#;

/// The fields that people type into.
pub(crate) const TYPED_INTO: &str =
    "'textarea, input:not([type=hidden], [type=checkbox], [type=radio], [type=submit], [type=button], [type=reset], [type=image])'";

/// Something that was typed into a page and that no agent may see. A text that is too short has no patterns.
#[derive(Clone)]
pub(crate) struct TypedText {
    text: String,
    /// Finds it in a page.
    found: Option<Regex>,
    /// Finds it where it gets hidden.
    hidden: Option<Regex>,
    /// Finds its start at the end of a text that was cut off there. An ordinary word has none.
    cut: Option<Regex>,
    /// The page can have it for another reason. So it is loaded again once, and keeps what is still there after that.
    may_stay: bool,
}

impl TypedText {
    /// `field` is the name of the field it goes into, and `page` what the page held before.
    pub(crate) fn new(text: &str, field: &str, page: &[String]) -> Self {
        let mut typed = Self { text: text.into(), found: None, hidden: None, cut: None, may_stay: false };
        if text.chars().count() < SHORTEST {
            return typed;
        }
        let (whole, start) = patterns(text);
        let anywhere = compile(&format!("(?<before>){whole}"));
        let (length, all) = (text.chars().count(), |kind: fn(char) -> bool| text.chars().all(kind));
        let is_common = (length <= 12 && all(char::is_alphabetic)) || (length <= 6 && all(|letter| letter.is_ascii_digit()));
        typed.may_stay = is_common || page.iter().any(|held| anywhere.is_match(held));
        if typed.may_stay {
            let end = if text.ends_with(char::is_alphanumeric) { r"\b" } else { "" };
            typed.found = Some(compile(&format!(r"(?:\b|(?i:%[0-9a-f]{{2}})|^|\W){whole}{end}")));
            // Hidden among the page's own words, it would tell what the password is.
            let field = if field.is_empty() { String::new() } else { format!("|{}", regex::escape(field)) };
            let between = r#"(?:[\s"'=:\]]|%(?:25)*(?:20|22|27|3a|3d|5d))+"#;
            typed.hidden = Some(compile(&format!("(?<before>(?i:(?:{NAMES}{field}){between})){whole}{end}")));
        } else {
            typed.found = Some(anywhere.clone());
            typed.hidden = Some(anywhere);
            typed.cut = Some(compile(&format!("{start}$")));
        }
        typed
    }

    fn is_in(&self, text: &str) -> bool {
        self.found.as_ref().is_some_and(|found| found.is_match(text))
    }
}

/// What a form can have put into an address. What comes before the `?` is the site's own, and can be the same word.
fn sent_in(address: &str) -> &str {
    address.find(['?', '#']).map_or("", |at| &address[at..])
}

/// The secrets that can still be in the pages of a session.
#[derive(Clone, Default)]
pub(crate) struct Typed(Vec<TypedText>);

impl Typed {
    pub(crate) fn add(&mut self, one: TypedText) {
        if !self.has(&one.text) {
            self.0.push(one);
        }
    }

    fn has(&self, text: &str) -> bool {
        self.0.iter().any(|known| known.text == text)
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn hide(&self, text: &str) -> String {
        let can_be_cut = text.len() >= CUT_AFTER;
        let mut text = text.to_string();
        for one in &self.0 {
            if let Some(hidden) = &one.hidden {
                text = hidden.replace_all(&text, "${before}•••").into_owned();
            }
            if let Some(cut) = one.cut.as_ref().filter(|_| can_be_cut) {
                text = cut.replace(&text, "•••").into_owned();
            }
        }
        text
    }
}

/// Finds a text however an address, a form or a log writes it, and only its start.
fn patterns(text: &str) -> (String, String) {
    let letter = |letter: char| {
        let encoded: String = letter.to_string().bytes().map(|byte| format!("%(?:25)*{byte:02x}")).collect();
        let space = if letter == ' ' { r"|\+" } else { "" };
        format!(r"(?:\\?{}|(?i:{encoded}){space})", regex::escape(&letter.to_string()))
    };
    let letters: Vec<String> = text.chars().take(LONGEST).map(letter).collect();
    let rest = if text.chars().count() > LONGEST { r"\S*" } else { "" };
    let (start, more) = letters.split_at(SHORTEST);
    let more = more.iter().rfold(String::new(), |after, letter| format!("(?:{letter}{after})?"));
    (letters.concat() + rest, start.concat() + &more)
}

fn compile(pattern: &str) -> Regex {
    // The start of a long one goes two brackets deeper with every letter.
    RegexBuilder::new(pattern).nest_limit(3 * LONGEST as u32).build().expect("every letter is escaped, and there are few enough")
}

fn origin(url: &str) -> String {
    reqwest::Url::parse(url).map(|url| url.origin().ascii_serialization()).unwrap_or_default()
}

/// Remembers a secret of this account that goes into this field of the last observation next.
pub(crate) async fn remember(s: &ManagedBrowserSession, index: usize, text: &str, account: &str) -> Result<()> {
    #[derive(Deserialize)]
    struct Before {
        name: String,
        page: Vec<String>,
    }
    // Once it was typed, the page can have it from there.
    if s.asker().typed().has(text) {
        return Ok(());
    }
    let script = format!("({})({index})", BEFORE_JS.replace("HELD_JS", HELD_JS));
    let mut before: Before = serde_json::from_value(s.cdp.evaluate_isolated(&script).await?)?;
    before.page.push(account.into()); // The page may greet its visitor by name, also when that has the password in it.
    s.asker().types(TypedText::new(text, &before.name, &before.page));
    Ok(())
}

/// Replaces what a field of the page at `url` holds.
pub(crate) async fn type_text(cdp: &CdpClient, index: usize, url: &str, text: &str, secret: bool) -> Result<()> {
    let typed = cdp.evaluate_isolated(&format!("({TYPE_JS})({index}, {}, {}, {secret})", json!(origin(url)), json!(text))).await?;
    if typed != json!(true) {
        bail!("The sign-in form changed while NB Code was signing in, so nothing more was typed into it");
    }
    Ok(())
}

/// Before each digit of a code. Some sites have a box for every digit, and go to the next one by themselves.
pub(crate) async fn check_digit(cdp: &CdpClient, url: &str, first: bool) -> Result<()> {
    if cdp.evaluate_isolated(&format!("({TAKES_DIGIT_JS})({}, {first})", json!(origin(url)))).await? != json!(true) {
        bail!("The page no longer takes the code, so nothing more was typed");
    }
    Ok(())
}

/// Takes what was typed out of every page of a session. Someone who signs in by hand can still go on with it, for
/// example after proving that they are human, so it stays until they are done or an agent wants the page. False when a
/// page brings it back.
pub(crate) async fn clear_typed(s: &mut ManagedBrowserSession) -> Result<bool> {
    let pages = s.pages();
    let by_hand = s.cdp.by_hand.lock().expect("by hand lock").take();
    for field in &by_hand {
        s.asker().types(TypedText::new(&field.text, &field.name, &field.accounts));
        if let Some(page) = pages.iter().find(|page| page.target() == field.page) {
            field.mark(page).await;
        }
    }
    s.by_hand |= !by_hand.is_empty();
    let typed = s.asker().typed();
    if !typed.is_empty() {
        for page in &pages {
            let mut took_out = false;
            let is_gone = clear_page(page, &typed, &mut took_out).await;
            if page.closed.load(Ordering::SeqCst) {
                continue; // By itself, as windows for a sign-in do.
            }
            s.took_out |= took_out && s.by_hand;
            if !is_gone? {
                return Ok(false);
            }
        }
        if let Some(last) = &mut s.last_obs {
            last.screenshot_jpeg_base64 = None; // Its owner can have seen it there.
        }
    }
    s.by_hand = false;
    s.asker().agent_has_pages();
    Ok(true)
}

/// Runs a script beside the page's own, on the next page when this one goes on meanwhile.
async fn look_at(cdp: &CdpClient, script: &str) -> Result<Value> {
    for _ in 0..LOOKS {
        match tokio::time::timeout(EMPTIED_WITHIN, cdp.evaluate_isolated(script)).await {
            Ok(Err(e)) if is_cdp_navigation_error(&e) => wait_until_loaded(cdp).await,
            Ok(done) => return done,
            Err(_) => {
                cdp.free();
                bail!("The page does not answer. What kept it busy was stopped, so try again");
            }
        }
    }
    bail!("the page does not come to rest")
}

/// False when it is still there after the page was loaded again. `took_out` says whether a field can be empty now that
/// wasn't, also when this fails.
async fn clear_page(cdp: &CdpClient, typed: &Typed, took_out: &mut bool) -> Result<bool> {
    // No script runs while the page asks something.
    let _answering = cdp.answering(false).await;
    // One that is too short to be found, such as a digit, is taken out only of the field that it was typed into.
    let long = typed.0.iter().filter(|one| one.found.is_some());
    let (words, texts): (Vec<&TypedText>, Vec<&TypedText>) = long.partition(|one| one.cut.is_none());
    let [texts, words] = [texts, words].map(|some| json!(some.iter().map(|one| &one.text).collect::<Vec<_>>()));
    let script = EMPTY_JS.replace("EVERY", EVERY_JS).replace("IS_ACCOUNT", IS_ACCOUNT_JS).replace("TYPED_INTO", TYPED_INTO);
    let empty = format!("({script})({texts}, {words})");
    for is_new in [false, true] {
        let emptied = look_at(cdp, &empty).await.map(|emptied| emptied.as_u64());
        *took_out |= !matches!(emptied, Ok(Some(0)));
        let emptied = emptied?;
        let addresses: Vec<String> = serde_json::from_value(look_at(cdp, ADDRESSES_JS).await?)?;
        let held: Vec<String> = serde_json::from_value(look_at(cdp, &format!("({HELD_JS})()")).await?)?;
        let stays = |one: &&TypedText| !(is_new && one.may_stay);
        let is_left =
            |one: &TypedText| addresses.iter().any(|address| one.is_in(sent_in(address))) || held.iter().any(|text| one.is_in(text));
        if emptied.is_some() && !typed.0.iter().filter(stays).any(is_left) {
            // Nobody can go back to where it was typed.
            cdp.call("Page.resetNavigationHistory", json!({})).await?;
            cdp.hide_in_log(typed).await;
            return Ok(true);
        }
        if is_new {
            break;
        }
        // Not by reloading it, which can send the form again. Whatever else is filled in goes too.
        *took_out = true;
        let (page, sent) = (&*addresses[0], sent_in(&addresses[0]));
        let page = if typed.hide(sent) == sent { page } else { &page[..page.len() - sent.len()] };
        for url in ["about:blank", page] {
            cdp.call("Page.navigate", json!({ "url": url })).await?;
        }
        wait_until_loaded(cdp).await;
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::browser::test_page_that;
    use std::sync::atomic::AtomicBool;

    fn typed(texts: &[&str]) -> Typed {
        Typed(texts.iter().map(|text| TypedText::new(text, "", &[])).collect())
    }

    #[test]
    fn a_secret_is_hidden_however_it_is_written() {
        let secret = typed(&[r#"pä ss"1/%&"#]);
        for (text, hidden) in [
            (r#"You typed pä ss"1/%& there"#, "You typed ••• there"),
            (r#"{"password":"pä ss\"1/%&"}"#, r#"{"password":"•••"}"#),
            ("https://shop.example/home?password=p%C3%A4+ss%221%2F%25%26&x=1", "https://shop.example/home?password=•••&x=1"),
            ("https://shop.example/home?password=p%c3%a4%20ss%221/%25%26", "https://shop.example/home?password=•••"),
            (
                "https://shop.example/go?next=%2Fhome%3Fpassword%3Dp%25C3%25A4%2520ss%25221%252F%2525%2526",
                "https://shop.example/go?next=%2Fhome%3Fpassword%3D•••",
            ),
        ] {
            assert_eq!(secret.hide(text), hidden);
        }
        assert_eq!(typed(&["first one", "second 2"]).hide("second 2, first one"), "•••, •••");
        assert_eq!(secret.hide("https://shop.example/home?x=pass"), "https://shop.example/home?x=pass");
    }

    #[test]
    fn the_start_of_a_secret_is_hidden_where_the_rest_was_cut_off() {
        let secret = typed(&["correct horse"]);
        let address = format!("https://shop.example/{}?password=", "a".repeat(CUT_AFTER));
        assert_eq!(secret.hide(&format!("{address}correct+ho")), format!("{address}•••"));
        assert_eq!(secret.hide(&format!("{address}corr")), format!("{address}•••"));
        assert_eq!(secret.hide(&format!("{address}cor")), format!("{address}cor"));
        assert_eq!(secret.hide("that is correct"), "that is correct", "nothing this short was cut off");
        assert_eq!(typed(&["password123"]).hide("password"), "password", "the page's own word");
        let long = "a1b2".repeat(100);
        assert_eq!(typed(&[&long]).hide(&format!("it is {long} there")), "it is ••• there");
    }

    #[test]
    fn short_texts_and_no_secret_leave_everything_as_it_is() {
        assert_eq!(typed(&["a"]).hide("a banana"), "a banana");
        assert_eq!(typed(&[]).hide("anything"), "anything");
    }

    #[test]
    fn a_secret_is_noticed_in_what_a_form_sent() {
        let secret = typed(&["correct horse"]);
        let is_sent = |address: &str| secret.0[0].is_in(sent_in(address));
        assert!(is_sent("https://shop.example/home?name=ada&x=correct+horse#top"));
        assert!(!is_sent("https://shop.example/correct%20horse/home?name=ada"), "a page can have the same name");
        assert!(!is_sent("https://shop.example/home"));
    }

    #[test]
    fn a_password_that_is_an_ordinary_word_is_hidden_only_where_it_is_called_one() {
        let secret = typed(&["admin", "2026"]);
        for (sent, hidden) in [
            ("password=admin", "password=•••"),
            ("user[password]=admin&x=1", "user[password]=•••&x=1"),
            ("next=%2Fhome%3Fpwd%3Dadmin", "next=%2Fhome%3Fpwd%3D•••"),
            ("pin=2026", "pin=•••"),
        ] {
            assert_eq!(secret.hide(sent), hidden);
        }
        for own in ["role=admin", "password=administrator", "year=2026", "shipping=2026"] {
            assert_eq!(secret.hide(own), own);
        }
        assert_eq!(secret.hide(r#"Welcome admin. {"password":"admin"}"#), r#"Welcome admin. {"password":"•••"}"#);
        assert_eq!(Typed(vec![TypedText::new("admin", "geheim", &[])]).hide("?geheim=admin"), "?geheim=•••", "the field's name");
    }

    #[test]
    fn a_page_may_keep_an_ordinary_word_and_what_it_held_before() {
        let word = TypedText::new("admin", "", &[]);
        assert!(word.may_stay && ["You typed admin", "?x=admin", "?x%3Dadmin"].iter().all(|text| word.is_in(text)), "it is loaded again");
        assert!(!word.is_in("administrator") && !word.is_in("sysadmin"));
        assert!(TypedText::new("demo-pass-1", "", &["Try it with demo-pass-1".into()]).may_stay);
        assert!(!TypedText::new("demo-pass-1", "", &["Try it".into()]).may_stay);

        let test = TypedText::new("test123", "password", &["test123@example.com".into()]);
        assert!(test.may_stay, "the page greets its visitor by name");
        assert_eq!(Typed(vec![test]).hide("test123@example.com, password=test123"), "test123@example.com, password=•••");
    }

    #[tokio::test]
    async fn a_page_that_goes_on_is_looked_at_again() {
        let first = AtomicBool::new(true);
        let page = test_page_that(move |asked| {
            if asked["method"] != "Runtime.evaluate" {
                return json!({ "result": {} });
            }
            match asked["params"]["expression"].as_str() {
                Some("document.readyState") => json!({ "result": { "result": { "value": "complete" } } }),
                _ if first.swap(false, Ordering::SeqCst) => json!({ "error": { "message": "Execution context was destroyed." } }),
                _ => json!({ "result": { "result": { "value": 7 } } }),
            }
        });
        assert_eq!(look_at(&page.await.cdp, "seven").await.unwrap(), json!(7));
    }
}
