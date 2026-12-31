//! What someone wants to hear about while they look elsewhere, and which of their devices tell them.

use anyhow::{Result, bail};
use chrono::{DateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

/// A reply that takes longer than this many seconds is worth a notice, unless someone chose otherwise.
const FINISHED_AFTER_SECS: u64 = 20;
const LONGEST_WAIT_SECS: u64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    Question,
    Approval,
    Failed,
    Finished,
    /// Something an agent keeps an eye on happened.
    Watched,
}

impl AlertKind {
    /// Work stands still until someone answers.
    pub fn waits(self) -> bool {
        matches!(self, Self::Question | Self::Approval)
    }
}

/// Times of day on this computer's clock. `to` can be earlier than `from`: the hours then go past midnight.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct QuietHours {
    pub on: bool,
    pub from: String,
    pub to: String,
}

impl Default for QuietHours {
    fn default() -> Self {
        Self { on: false, from: "22:00".into(), to: "08:00".into() }
    }
}

impl QuietHours {
    fn times(&self) -> Option<(NaiveTime, NaiveTime)> {
        let read = |time: &str| NaiveTime::parse_from_str(time, "%H:%M").ok();
        Some((read(&self.from)?, read(&self.to)?))
    }

    pub fn cover(&self, now: NaiveTime) -> bool {
        let Some((from, to)) = self.times().filter(|_| self.on) else {
            return false;
        };
        if from < to { (from..to).contains(&now) } else { now >= from || now < to }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertRules {
    pub needs_you: bool,
    pub failed: bool,
    pub finished: bool,
    pub finished_after_secs: u64,
    pub watched: bool,
    pub quiet_hours: QuietHours,
    /// Notices say only what kind of thing happened.
    pub hide_text: bool,
}

impl Default for AlertRules {
    fn default() -> Self {
        Self {
            needs_you: true,
            failed: true,
            finished: true,
            finished_after_secs: FINISHED_AFTER_SECS,
            watched: true,
            quiet_hours: QuietHours::default(),
            hide_text: false,
        }
    }
}

impl AlertRules {
    pub fn validate(&self) -> Result<()> {
        let Some((from, to)) = self.quiet_hours.times() else {
            bail!("quiet hours need times like 22:00");
        };
        if from == to {
            bail!("quiet hours have to end at another time than they start");
        }
        if self.finished_after_secs > LONGEST_WAIT_SECS {
            bail!("the longest time is an hour");
        }
        Ok(())
    }

    pub fn want(&self, kind: AlertKind) -> bool {
        match kind {
            AlertKind::Question | AlertKind::Approval => self.needs_you,
            AlertKind::Failed => self.failed,
            AlertKind::Finished => self.finished,
            AlertKind::Watched => self.watched,
        }
    }
}

/// Where a browser's maker takes messages for one installed copy of the app, and the keys only that copy can read with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushAddress {
    /// The address this copy opens NB Code at.
    pub origin: String,
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertDevice {
    /// Made up and kept by the browser itself.
    pub id: String,
    pub name: String,
    /// The ID of the device in the tailnet, so that notices end when it is removed. `None` on this computer.
    #[serde(default)]
    pub node: Option<String>,
    /// This subscription relies on automatic access, not a separate approval.
    #[serde(default)]
    pub owner_only: bool,
    /// The pairing of the website that asked for them, so that they end with it.
    #[serde(default)]
    pub website: Option<String>,
    /// `None` for the desktop app, which asks this computer itself.
    #[serde(default)]
    pub push: Option<PushAddress>,
    pub sound: bool,
    pub added_at: DateTime<Utc>,
    /// Why the last notice did not get there.
    #[serde(default)]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AlertSettings {
    /// `None` until someone changes something. Older versions kept these in each browser, which then hands them over.
    pub rules: Option<AlertRules>,
    pub muted_threads: BTreeSet<String>,
    pub muted_projects: BTreeSet<String>,
    pub devices: Vec<AlertDevice>,
    /// The private key (PKCS #8, base64url) that proves to push services that notices come from this computer.
    pub push_key: Option<String>,
    /// This computer ran a version whose desktop app showed notices without asking, so it signs up by itself, once.
    pub desktop_app_from_before: bool,
    /// Someone doesn't want the desktop app in the menu bar.
    pub no_menu_bar: bool,
}

impl AlertSettings {
    pub fn load(path: &Path) -> Self {
        crate::files::read(path)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        crate::files::write(path, self)
    }

    pub fn rules(&self) -> AlertRules {
        self.rules.clone().unwrap_or_default()
    }

    pub fn is_muted(&self, thread_id: &str, project_id: &str) -> bool {
        self.muted_threads.contains(thread_id) || self.muted_projects.contains(project_id)
    }

    /// Adds a device or replaces what was known about it. A browser that lost its memory comes back under another
    /// id but with the same address.
    pub fn put_device(&mut self, device: AlertDevice) {
        let address = device.push.as_ref().map(|push| push.endpoint.clone());
        self.devices.retain(|known| {
            known.id != device.id && (address.is_none() || known.push.as_ref().map(|push| &push.endpoint) != address.as_ref())
        });
        self.desktop_app_from_before &= device.push.is_some();
        self.devices.push(device);
    }

    pub fn forget_owner_access(&mut self, node: &str) {
        self.devices.retain(|d| !d.owner_only || d.node.as_deref() != Some(node));
    }

    /// Ends the notices to a device that was removed. Older versions didn't save which one an address belongs to, so
    /// other devices from that time turn them on again.
    pub fn forget_node(&mut self, node: &str) {
        self.devices.retain(|device| match (&device.node, &device.push) {
            (Some(known), _) => known != node,
            (None, Some(push)) => ["http://127.0.0.1", "http://localhost", "http://[::1]"].iter().any(|here| push.origin.starts_with(here)),
            (None, None) => true,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(time: &str) -> NaiveTime {
        NaiveTime::parse_from_str(time, "%H:%M").unwrap()
    }

    #[test]
    fn quiet_hours_can_go_past_midnight() {
        let hours = |from: &str, to: &str| QuietHours { on: true, from: from.into(), to: to.into() };
        let night = hours("22:00", "08:00");
        for (time, quiet) in [("21:59", false), ("22:00", true), ("03:00", true), ("07:59", true), ("08:00", false)] {
            assert_eq!(night.cover(at(time)), quiet, "{time}");
        }
        let lunch = hours("12:00", "13:00");
        assert!(lunch.cover(at("12:30")) && !lunch.cover(at("13:00")) && !lunch.cover(at("03:00")));
        assert!(!QuietHours { on: false, ..night }.cover(at("23:00")));
        assert!(!hours("late", "08:00").cover(at("23:00")));
    }

    #[test]
    fn rules_that_make_no_sense_are_refused() {
        let with = |from: &str, to: &str| AlertRules {
            quiet_hours: QuietHours { on: false, from: from.into(), to: to.into() },
            ..Default::default()
        };
        assert!(AlertRules::default().validate().is_ok());
        assert!(with("22:00", "22:00").validate().is_err());
        assert!(with("25:00", "08:00").validate().is_err());
        assert!(AlertRules { finished_after_secs: 90_000, ..Default::default() }.validate().is_err());
    }

    #[test]
    fn a_removed_device_gets_no_more_notices() {
        let device = |id: &str, node: Option<&str>, origin: Option<&str>| AlertDevice {
            id: id.into(),
            name: id.into(),
            node: node.map(Into::into),
            owner_only: false,
            website: None,
            push: origin.map(|origin| PushAddress {
                origin: origin.into(),
                endpoint: format!("https://push/{id}"),
                p256dh: "k".into(),
                auth: "a".into(),
            }),
            sound: true,
            added_at: Utc::now(),
            problem: None,
        };
        let far = Some("https://mac.tail1234.ts.net");
        let devices = vec![
            device("removed", Some("n1"), far),
            device("other", Some("n2"), far),
            device("from before", None, far),
            device("browser here", None, Some("http://127.0.0.1:7337")),
            device("app here", None, None),
        ];
        let mut settings = AlertSettings { devices, ..Default::default() };
        settings.devices.push(AlertDevice { owner_only: true, ..device("automatic", Some("n1"), far) });
        settings.forget_owner_access("n1");
        assert!(!settings.devices.iter().any(|d| d.id == "automatic"));
        assert!(settings.devices.iter().any(|d| d.id == "removed"));
        settings.forget_node("n1");
        assert_eq!(settings.devices.iter().map(|d| d.id.as_str()).collect::<Vec<_>>(), ["other", "browser here", "app here"]);
    }

    #[test]
    fn a_browser_that_forgot_its_id_does_not_get_everything_twice() {
        let device = |id: &str, endpoint: Option<&str>| AlertDevice {
            id: id.into(),
            name: "Phone".into(),
            node: None,
            owner_only: false,
            website: None,
            push: endpoint.map(|endpoint| PushAddress {
                origin: String::new(),
                endpoint: endpoint.into(),
                p256dh: "k".into(),
                auth: "a".into(),
            }),
            sound: true,
            added_at: Utc::now(),
            problem: None,
        };
        let mut settings = AlertSettings::default();
        for added in [
            device("a", Some("https://push/1")),
            device("b", Some("https://push/1")),
            device("c", Some("https://push/2")),
            device("d", None),
            device("e", None),
        ] {
            settings.put_device(added);
        }
        let ids = |settings: &AlertSettings| settings.devices.iter().map(|d| d.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&settings), ["b", "c", "d", "e"]);
        settings.put_device(device("c", Some("https://push/3")));
        assert_eq!(ids(&settings), ["b", "d", "e", "c"]);

        settings.desktop_app_from_before = true;
        settings.put_device(device("c", Some("https://push/4")));
        assert!(settings.desktop_app_from_before);
        settings.put_device(device("d", None));
        assert!(!settings.desktop_app_from_before);
    }

    #[test]
    fn what_a_newer_version_adds_does_not_cost_the_rest() {
        let dir = std::env::temp_dir().join(format!("nb-alerts-{}", uuid::Uuid::new_v4()));
        let path = dir.join("alerts.json");
        let mut settings = AlertSettings::default();
        settings.muted_threads.insert("t1".into());
        settings.save(&path).unwrap();
        assert_eq!(AlertSettings::load(&path).muted_threads, settings.muted_threads);
        std::fs::write(&path, r#"{"rules":{"failed":false,"loudness":3},"devices":[{"odd":1}],"muted_threads":["t2"]}"#).unwrap();
        let read = AlertSettings::load(&path);
        assert!(!read.rules().failed && read.rules().finished);
        assert!(read.is_muted("t2", "p") && read.devices.is_empty());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
