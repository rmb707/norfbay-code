//! How a page is shown: as on a phone, enlarged, in dark or light, with a slow connection or none.

use crate::browser::CdpClient;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PageLook {
    pub width: u32,
    pub height: u32,
    /// A touch screen, and a phone's name for the site.
    pub mobile: bool,
    pub scheme: Scheme,
    pub network: NetworkSpeed,
    pub zoom: f64,
    /// A real window has its own size until someone asks for another.
    #[serde(skip)]
    sized: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scheme {
    /// What this computer uses.
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkSpeed {
    Normal,
    /// A phone with a weak connection, the same numbers Chrome's own tools use.
    Slow,
    Offline,
}

/// What to change. Whatever is left out stays as it is.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct LookChange {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub mobile: Option<bool>,
    pub scheme: Option<Scheme>,
    pub network: Option<NetworkSpeed>,
    pub zoom: Option<f64>,
}

impl PageLook {
    pub fn new((width, height): (u32, u32), mobile: bool, sized: bool) -> Self {
        Self { width, height, mobile, scheme: Scheme::System, network: NetworkSpeed::Normal, zoom: 1.0, sized }
    }

    /// Restores whether the page keeps its own size after being read from disk.
    pub fn with_sized(mut self, sized: bool) -> Self {
        self.sized = sized;
        self
    }

    pub fn change(&mut self, change: &LookChange) {
        if change.width.is_some() || change.height.is_some() {
            self.width = change.width.unwrap_or(self.width).clamp(240, 3840);
            self.height = change.height.unwrap_or(self.height).clamp(240, 2560);
            self.mobile = self.width < 520;
        }
        self.sized |= change.width.is_some() || change.height.is_some() || change.zoom.is_some();
        self.mobile = change.mobile.unwrap_or(self.mobile);
        self.scheme = change.scheme.unwrap_or(self.scheme);
        self.network = change.network.unwrap_or(self.network);
        self.zoom = change.zoom.filter(|zoom| zoom.is_finite()).unwrap_or(self.zoom).clamp(0.25, 5.0);
    }

    /// The size of the page in its own pixels. Enlarging leaves less room, as in any browser.
    pub fn viewport(&self) -> (u32, u32) {
        let size = |full: u32| (f64::from(full) / self.zoom).round().max(1.0) as u32;
        (size(self.width), size(self.height))
    }

    /// Tells Chrome. It forgets this with the connection, so every new one is told again.
    pub(crate) async fn apply(&self, cdp: &CdpClient) {
        let (width, height) = self.viewport();
        let speed = |latency: f64, down: f64, up: f64| json!({ "offline": self.network == NetworkSpeed::Offline, "latency": latency, "downloadThroughput": down, "uploadThroughput": up });
        let scheme = match self.scheme {
            Scheme::System => "",
            Scheme::Light => "light",
            Scheme::Dark => "dark",
        };
        let mut calls = vec![
            ("Emulation.setTouchEmulationEnabled", json!({ "enabled": self.mobile, "maxTouchPoints": 5 })),
            ("Emulation.setEmulatedMedia", json!({ "features": [{ "name": "prefers-color-scheme", "value": scheme }] })),
            (
                "Network.emulateNetworkConditions",
                if self.network == NetworkSpeed::Slow { speed(562.5, 180_000.0, 84_000.0) } else { speed(0.0, -1.0, -1.0) },
            ),
        ];
        let _sizing = cdp.sizing.lock().await;
        cdp.set_size(self.sized.then_some((width, height)));
        if self.sized {
            calls.push((
                "Emulation.setDeviceMetricsOverride",
                json!({ "width": width, "height": height, "deviceScaleFactor": self.zoom, "mobile": self.mobile }),
            ));
        }
        if let Ok(version) = cdp.call("Browser.getVersion", json!({})).await {
            calls.push(("Emulation.setUserAgentOverride", browser_name(version["userAgent"].as_str().unwrap_or(""), self.mobile)));
        }
        // A page that asks something or waits for its site answers none of these, and would be stopped for it.
        for (method, params) in calls {
            cdp.tell(None, method, params);
        }
    }
}

/// How the browser introduces itself: as Chrome, not as an automated one, and as a phone's when it shows a phone.
fn browser_name(own: &str, mobile: bool) -> Value {
    let own = own.replace("HeadlessChrome/", "Chrome/");
    if !mobile {
        return json!({ "userAgent": own });
    }
    let version = own.split("Chrome/").nth(1).and_then(|rest| rest.split('.').next()).unwrap_or("140");
    json!({
        "userAgent": format!("Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/{version}.0.0.0 Mobile Safari/537.36"),
        "userAgentMetadata": {
            "platform": "Android", "platformVersion": "14.0.0", "architecture": "", "model": "Pixel 8", "mobile": true,
            "brands": [{ "brand": "Chromium", "version": version }, { "brand": "Google Chrome", "version": version }],
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enlarging_leaves_the_page_less_room() {
        let mut look = PageLook::new((1280, 800), false, true);
        look.change(&LookChange { zoom: Some(2.0), ..Default::default() });
        assert_eq!(look.viewport(), (640, 400));
        assert_eq!((look.width, look.height), (1280, 800));
        look.change(&LookChange { zoom: Some(f64::NAN), ..Default::default() });
        assert_eq!(look.zoom, 2.0);
    }

    #[test]
    fn a_change_keeps_what_it_does_not_name() {
        let mut look = PageLook::new((1280, 800), false, true);
        look.change(&LookChange { scheme: Some(Scheme::Dark), network: Some(NetworkSpeed::Offline), ..Default::default() });
        look.change(&LookChange { width: Some(390), height: Some(844), ..Default::default() });
        assert_eq!((look.scheme, look.network, look.mobile), (Scheme::Dark, NetworkSpeed::Offline, true));
        look.change(&LookChange { mobile: Some(false), ..Default::default() });
        assert_eq!((look.width, look.mobile), (390, false));
    }

    #[test]
    fn sites_see_an_ordinary_browser() {
        let own = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) HeadlessChrome/151.0.0.0 Safari/537.36";
        assert!(!browser_name(own, false)["userAgent"].as_str().unwrap().contains("Headless"));
        assert!(browser_name(own, true)["userAgent"].as_str().unwrap().contains("Chrome/151.0.0.0 Mobile"));
    }
}
