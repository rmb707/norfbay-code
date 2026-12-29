//! A hidden browser page that makes videos and compares pictures (`browser_studio.html`), so that NB Code needs no
//! other program for that.

use crate::browser::{CdpClient, delete_left_folder, first_page};
use crate::browser_engine;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use tokio::process::Child;

pub(crate) struct Studio {
    chrome: Child,
    folder: PathBuf,
    page: CdpClient,
}

impl Studio {
    pub(crate) async fn open(bin: &Path) -> Result<Self> {
        let engine = browser_engine::Engine::checked(bin).await?;
        let folder = nb_core::nb_home_dir().join("browser-sessions").join(nb_core::new_id("studio"));
        std::fs::create_dir_all(&folder)?;
        let html = folder.join("studio.html");
        std::fs::write(&html, include_str!("browser_studio.html"))?;
        // Chrome encodes videos only for pages it trusts, which a file of this computer is.
        let address = reqwest::Url::from_file_path(&html).ok().context("the page for videos has no address")?;
        let (pipe, mut chrome) = browser_engine::start(bin, &folder, (800, 600), false, address.as_str())?;
        let page = pipe.page(&first_page(&pipe, &mut chrome).await?);
        let studio = Self { page: CdpClient::open(&page).await?, chrome, folder };
        // NB Browser starts on a blank page, even when given a URL.
        if engine == browser_engine::Engine::NbBrowser {
            studio.page.call("Page.navigate", json!({ "url": address.as_str() })).await?;
        }
        for _ in 0..200 {
            if studio.run("typeof compare === 'function'").await.is_ok_and(|ready| ready == true) {
                return Ok(studio);
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        bail!("The hidden browser didn't start")
    }

    /// What a script gives back, after waiting for it.
    pub(crate) async fn run(&self, script: &str) -> Result<Value> {
        let mut done =
            self.page.call("Runtime.evaluate", json!({ "expression": script, "awaitPromise": true, "returnByValue": true })).await?;
        if let Some(problem) = done["exceptionDetails"]["exception"]["description"].as_str() {
            bail!("{}", problem.lines().next().unwrap_or_default());
        }
        Ok(done["result"]["value"].take())
    }

    pub(crate) async fn close(mut self) {
        let _ = self.chrome.start_kill();
        let _ = self.chrome.wait().await;
    }
}

impl Drop for Studio {
    fn drop(&mut self) {
        let _ = self.chrome.start_kill();
        delete_left_folder(std::mem::take(&mut self.folder));
    }
}
