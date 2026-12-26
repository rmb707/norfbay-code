//! Compares a page with how it looked before.

use crate::browser::CdpClient;
use crate::browser_save::keep;
use crate::browser_studio::Studio;
use anyhow::{Context, Result};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use std::path::Path;

/// Chrome draws no longer pictures, and nobody looks at one.
const LONGEST: f64 = 8000.0;

/// How a page looked when someone wanted to remember it.
pub(crate) struct Kept {
    picture: String,
    pub(crate) url: String,
    pub(crate) at: DateTime<Utc>,
    size: (u32, u32),
}

impl Kept {
    pub(crate) async fn now(cdp: &CdpClient, url: String, size: (u32, u32)) -> Result<Self> {
        // A blinking cursor and movements that are about to end are no change.
        const CALM: &str = "(async () => {
            const sheet = new CSSStyleSheet();
            sheet.replaceSync('*{caret-color:transparent!important}');
            document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
            setTimeout(() => (document.adoptedStyleSheets = document.adoptedStyleSheets.filter((one) => one !== sheet)), 3000);
            const ends = document.getAnimations().filter((one) => one.playState === 'running' && Number.isFinite(one.effect?.getComputedTiming().endTime)).map((one) => one.finished.catch(() => {}));
            await Promise.race([Promise.all(ends), new Promise((next) => setTimeout(next, 2000))]);
        })()";
        let _ = cdp.call("Runtime.evaluate", json!({ "expression": CALM, "awaitPromise": true })).await;
        let mut how = json!({ "format": "png" });
        // A real window would change its size for more than what is in view.
        if cdp.size().is_some() {
            let whole = cdp.call("Page.getLayoutMetrics", json!({})).await?["cssContentSize"].clone();
            let part = |name: &str| whole[name].as_f64().unwrap_or_default();
            how["captureBeyondViewport"] = json!(true);
            how["clip"] = json!({ "x": 0, "y": 0, "width": part("width"), "height": part("height").min(LONGEST), "scale": 1 });
        }
        Ok(Self { picture: cdp.picture(how).await?, url, at: Utc::now(), size })
    }

    /// What is different in a newer picture, with all three saved for whoever wants to see them.
    pub(crate) async fn compare(&self, newer: &Self, bin: &Path, folder: &Path, title: &str) -> Result<Value> {
        let studio = Studio::open(bin).await?;
        let found = studio.run(&format!("compare({}, {})", json!(self.picture), json!(newer.picture))).await;
        studio.close().await;
        let mut found = found?;
        let save = |what: &str, ending: &str, picture: &str| -> Result<Value> {
            let picture = base64::engine::general_purpose::STANDARD.decode(picture)?;
            Ok(json!(keep(folder, &format!("{title} {what}"), ending, &picture)?))
        };
        let marked = found["marked"].take();
        found["marked"] = save("changes", "jpg", marked.as_str().context("the pictures could not be compared")?)?;
        found["before"] = save("before", "png", &self.picture)?;
        found["after"] = save("after", "png", &newer.picture)?;
        found["before_taken"] = json!(self.at);
        found["before_url"] = json!(self.url);
        found["url"] = json!(newer.url);
        found["same_size"] = json!(self.size == newer.size);
        Ok(found)
    }
}
