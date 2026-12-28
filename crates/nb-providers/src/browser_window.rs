//! What people do in a Chrome window doesn't go through NB Code. So a script beside the page's own stops a click or key
//! before a script of an agent hears it, and the page is loaded again without that one. In a picture of the page, NB Code
//! does that before it passes the click on.

use crate::browser::{CdpClient, WORLD, renew_tabs, show_tab, start_over};
use crate::browser_asks::Asker;
use crate::browser_by_hand::{BEGINS_AGAIN, BINDING as TELLS, FOCUSED_JS, IS_OPEN_JS, is_filled_in_js, is_password_js};
use crate::browser_live::{LOADED_AFTER_NO, LOADED_AGAIN};
use crate::browser_sign_in::{Ready, is_ready, loses_entries, may_have_script};
use anyhow::{Context, Result};
use futures::future::BoxFuture;
use serde_json::json;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// What that script calls when someone comes to a page where an agent's may be. No other script can.
const BINDING: &str = "nbComes";
const HOLDS_JS: &str = include_str!("browser_window.js");
/// What it calls it with when they agree to lose what is filled in. In a page that has to be loaded again for another
/// reason it says that too, and with nothing it leaves it to NB Code to find one.
const AGREES: &str = "agrees";
/// What a frame calls it with when they have to be asked for that.
const ASKS: &str = "asks";
/// What it calls it with in a page that a script wrote anew. The script's own listeners come first there and hear every
/// key until Chrome ignores them: while the page is loaded again, or for a moment when they type before they agreed.
const ANEW: &str = "anew";
const TYPES: &str = "types";
const IGNORES_FOR: Duration = Duration::from_secs(2);

/// Where a page's clicks and keys are stopped.
#[derive(Default)]
pub(crate) struct Held {
    /// The sites where a script of an agent may be, and whether the page sends nothing after a no.
    guards: (Vec<String>, bool),
    /// Chrome's name for the script that tells every new page of it.
    script: Option<String>,
}

/// Watches over a page of a window from now on.
pub(crate) async fn watch(cdp: &Arc<CdpClient>, asker: &Arc<Asker>) {
    if asker.windowless {
        return;
    }
    let (mut events, mut scripts) = (cdp.events(), asker.asks.scripted.subscribe());
    cdp.tell(None, "Runtime.addBinding", json!({ "name": BINDING, "executionContextName": WORLD }));
    let script = HOLDS_JS
        .replace("IS_OPEN", IS_OPEN_JS)
        .replace("IS_FILLED_IN", &is_filled_in_js())
        .replace("IS_PASSWORD", &is_password_js())
        .replace("FOCUSED", FOCUSED_JS);
    let mut closed = cdp.gate.closed();
    let guards = (asker.scripted_for(cdp.target()), cdp.gate.is_closed());
    let source = format!("{script}\nnbWindow.guards({}, {});", json!(guards.0), guards.1);
    cdp.tell(None, "Page.addScriptToEvaluateOnNewDocument", json!({ "source": source, "worldName": WORLD, "runImmediately": true }));
    cdp.held.lock().await.guards = guards; // What `hold` tells comes later on every page, so it wins.
    // On its own, because the task below can be waiting until an agent is done.
    let (page, mut types) = (Arc::downgrade(cdp), cdp.events());
    tokio::spawn(async move {
        while let Some(event) = types.recv().await {
            let params = &event["params"];
            if event["method"] != "Runtime.bindingCalled" || params["name"] != BINDING || params["payload"] != TYPES {
                continue;
            }
            let Some(cdp) = page.upgrade() else { return };
            ignores_input(&cdp, true);
            cdp.tell_worlds("nbWindow.ignores(true)"); // The button can be in the page around the frame that they type in.
            tokio::spawn(async move {
                tokio::time::sleep(IGNORES_FOR).await;
                ignores_input(&cdp, false);
                cdp.tell_worlds("nbWindow.ignores(false)");
            });
        }
    });
    let (page, asker) = (Arc::downgrade(cdp), asker.clone());
    tokio::spawn(async move {
        loop {
            tokio::select! {
                // Also one that an agent ran in another session of this profile.
                Ok(()) = scripts.changed() => {
                    let Some(cdp) = page.upgrade() else { return };
                    hold(&cdp, &asker).await;
                }
                Ok(_) = closed.changed() => {
                    let Some(cdp) = page.upgrade() else { return };
                    hold(&cdp, &asker).await;
                }
                event = events.recv() => {
                    let (Some(event), Some(cdp)) = (event, page.upgrade()) else { return };
                    let params = &event["params"];
                    match event["method"].as_str().filter(|_| event["sessionId"].is_null()) {
                        Some("Runtime.bindingCalled") if params["name"] == BINDING && params["payload"] == ASKS => {
                            let _ = cdp.evaluate_isolated("nbWindow.asksFirst(true)").await;
                        }
                        Some("Runtime.bindingCalled") if params["name"] == BINDING && params["payload"] != TYPES => {
                            let why = params["payload"].as_str().unwrap_or("");
                            let ignores = why == ANEW || why == AGREES;
                            if ignores {
                                ignores_input(&cdp, true);
                            }
                            comes(&cdp, &asker, why).await;
                            if ignores {
                                ignores_input(&cdp, false);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    });
}

/// Tells the page where scripts of agents may be, before one runs and after it was loaded again without them.
pub(crate) async fn hold(cdp: &CdpClient, asker: &Asker) {
    if asker.windowless {
        return;
    }
    let mut held = cdp.held.lock().await;
    let guards = (asker.scripted_for(cdp.target()), cdp.gate.is_closed());
    if held.guards == guards {
        return;
    }
    let script =
        json!({ "source": format!("nbWindow.guards({}, {})", json!(guards.0), guards.1), "worldName": WORLD, "runImmediately": true });
    // Whoever waits for this can stop waiting, and then the page has it all the same.
    let before = std::mem::replace(&mut held.guards, guards);
    let Ok(added) = cdp.call_patiently("Page.addScriptToEvaluateOnNewDocument", script).await else {
        held.guards = before;
        return;
    };
    if let Some(older) = std::mem::replace(&mut held.script, added["identifier"].as_str().map(String::from)) {
        cdp.tell(None, "Page.removeScriptToEvaluateOnNewDocument", json!({ "identifier": older }));
    }
}

/// While this exists, NB Code clicks and types in the page itself.
pub(crate) struct Acts<'a>(Option<&'a CdpClient>);

impl Drop for Acts<'_> {
    fn drop(&mut self) {
        if let Some(cdp) = self.0 {
            cdp.tell_worlds("nbWindow.acted()"); // It can be the next page by now.
        }
    }
}

pub(crate) async fn acts(cdp: &CdpClient) -> Acts<'_> {
    // While a page is told of a site, this doesn't wait for it: a busy one never answers.
    if cdp.held.try_lock().is_ok_and(|held| held.guards == Default::default()) {
        return Acts(None);
    }
    let acts = Acts(Some(cdp));
    cdp.tell_worlds("nbWindow.acts++");
    // The click takes another way to the page, so this has to be there first.
    let _ = cdp.call("Runtime.evaluate", json!({ "expression": "0" })).await;
    acts
}

/// Someone clicked or typed in a page where a script of an agent may be. In a box, because loading a page again can
/// connect to pages, which watches over them too.
fn comes<'a>(cdp: &'a Arc<CdpClient>, asker: &'a Asker, why: &'a str) -> BoxFuture<'a, ()> {
    Box::pin(async move {
        match load_again(cdp, asker, why).await {
            Ok(Ready::Yes) => cdp.tell_worlds("nbWindow.goesOn('')"),
            Ok(Ready::Asks) => cdp.tell_worlds("nbWindow.asksFirst()"),
            Ok(Ready::LoadedAgain) => {}
            Err(problem) => cdp.tell_worlds(&format!("nbWindow.goesOn({})", json!(problem.to_string()))),
        }
    })
}

pub(crate) fn ignores_input(cdp: &CdpClient, ignore: bool) {
    cdp.tell(None, "Input.setIgnoreInputEvents", json!({ "ignore": ignore }));
}

async fn load_again(cdp: &Arc<CdpClient>, asker: &Asker, why: &str) -> Result<Ready> {
    let is_closed = cdp.gate.is_closed();
    if !is_closed && !may_have_script(cdp, asker).await? {
        // It came from a frame that has another port, for example.
        cdp.tell_worlds("nbWindow.sites = []");
        return Ok(Ready::Yes);
    }
    // What the script beside the page saw can be in a frame that NB Code can't look into from here.
    if why.is_empty() && !is_closed && is_ready(cdp).await? {
        return Ok(Ready::Yes);
    }
    // An agent can still be at work here, and waiting for it takes a while.
    cdp.tell_worlds("nbWindow.looks = true");
    let session = asker.session.get().and_then(Weak::upgrade).context("The page was closed")?;
    let mut s = session.lock_owned().await;
    renew_tabs(&mut s).await; // `follow_tabs` would first show the newest one, which can take long to load.
    show_tab(&mut s, cdp.target()).await?;
    if why != AGREES && loses_entries(&s).await {
        return Ok(Ready::Asks);
    }
    let _answering = s.cdp.answering(false).await;
    let begins = format!(
        "nbWindow.waits = true; nbWindow.says({}); {TELLS}({})",
        json!(if is_closed { LOADED_AFTER_NO } else { LOADED_AGAIN }),
        json!(BEGINS_AGAIN)
    );
    let source = format!("if (self === top && location.href !== 'about:blank') {{ {begins}; }}");
    let script = cdp.call("Page.addScriptToEvaluateOnNewDocument", json!({ "source": source, "worldName": WORLD })).await?;
    let is_over = AtomicBool::new(false);
    let ends = || {
        if !is_over.swap(true, Ordering::SeqCst) {
            cdp.tell(None, "Page.removeScriptToEvaluateOnNewDocument", json!({ "identifier": script["identifier"] }));
            ignores_input(cdp, false);
        }
    };
    let mut events = cdp.events();
    let only_there = async {
        while let Some(event) = events.recv().await {
            let frame = &event["params"]["frame"];
            if event["method"] == "Page.frameNavigated" && frame["parentId"].is_null() && frame["url"] != "about:blank" {
                ends(); // They can go on from there before all of it is loaded.
            }
        }
        std::future::pending().await
    };
    let loaded = tokio::select! {
        loaded = start_over(&mut s) => loaded,
        never = only_there => never,
    };
    ends();
    loaded.map(|()| Ready::LoadedAgain)
}
