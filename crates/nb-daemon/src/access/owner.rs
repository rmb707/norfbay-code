//! The Serve entry point authenticates the transport. Only tailscaled can
//! attest ownership of a source address. Never use a supplied device name.
use super::*;

#[derive(Clone, Copy)]
pub(crate) struct VerifiedOwner;

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum Identity {
    Owner,
    Refuse,
    Unknown,
}

fn unsuitable(n: &Value) -> bool {
    (!n["Tags"].is_null() && !n["Tags"].as_array().is_some_and(Vec::is_empty))
        || (!n["Sharer"].is_null() && n["Sharer"].as_u64() != Some(0))
        || ["ShareeNode", "Shared", "IsShared", "IsTagged", "Expired"].iter().any(|field| n[*field].as_bool() == Some(true))
}

fn identity(status: &Value, who: &Value, node: &Node) -> Identity {
    let me = &status["Self"];
    let peer = &who["Node"];
    if addresses_of(me).any(|ip| ip == node.address) || unsuitable(me) {
        return Identity::Unknown;
    }
    if unsuitable(peer) {
        return Identity::Refuse;
    }
    let Some(other) = device_at(status, node.address) else { return Identity::Unknown };
    if unsuitable(other) {
        return Identity::Refuse;
    }
    let (Some(owner), Some(user), Some(profile), Some(current)) =
        (me["UserID"].as_u64(), peer["User"].as_u64(), who["UserProfile"]["ID"].as_u64(), other["UserID"].as_u64())
    else {
        return Identity::Unknown;
    };
    if owner == 0 || owner != user || owner != profile || owner != current {
        return Identity::Refuse;
    }
    let Some(actual) = peer["StableID"].as_str() else { return Identity::Unknown };
    if actual.is_empty() || actual != node.id || other["ID"] != actual || me["ID"] == actual {
        return Identity::Refuse;
    }
    let address_matches = peer["Addresses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .any(|cidr| cidr == format!("{}/{}", node.address, if node.address.is_ipv4() { 32 } else { 128 }));
    if !address_matches {
        return Identity::Refuse;
    }
    let Some(login) = login_of(status, me) else { return Identity::Unknown };
    if !who["UserProfile"]["LoginName"].as_str().is_some_and(|v| !v.is_empty() && v.eq_ignore_ascii_case(&login)) {
        return Identity::Refuse;
    }
    Identity::Owner
}

pub(crate) async fn check(node: &Node) -> Identity {
    if !is_tailnet_address(node.address) || node.id == node.address.to_string() {
        return Identity::Unknown;
    }
    // Coalesce simultaneous startup requests. Don't keep a subprocess per asset.
    type Slot = Arc<Mutex<Option<(Instant, Identity)>>>;
    type Cache = std::collections::BTreeMap<(IpAddr, String), Slot>;
    static RECENT: Mutex<Cache> = Mutex::const_new(Cache::new());
    let slot = {
        let mut cache = RECENT.lock().await;
        if cache.len() >= 256 {
            cache.retain(|_, slot| Arc::strong_count(slot) > 1);
        }
        cache.entry((node.address, node.id.clone())).or_default().clone()
    };
    let mut recent = slot.lock().await;
    if let Some((at, result)) = *recent
        && at.elapsed() < Duration::from_secs(5)
    {
        return result;
    }
    let lookup = || async {
        let task = tokio::process::Command::new(nb_core::tailscale_program())
            .args(["whois", "--json", &node.address.to_string()])
            .kill_on_drop(true)
            .output();
        let (status, output) = tokio::join!(nb_core::tailscale_status_json(), task);
        let output = output.ok()?;
        if !output.status.success() {
            return None;
        }
        Some(identity(&status?, &serde_json::from_slice(&output.stdout).ok()?, node))
    };
    // One bounded retry for transient CLI failures. Never reuse a stale positive.
    let mut result = Identity::Unknown;
    for _ in 0..2 {
        if let Ok(Some(answer)) = tokio::time::timeout(Duration::from_secs(3), lookup()).await {
            result = answer;
            break;
        }
    }
    *recent = Some((Instant::now(), result));
    result
}

/// A verified machine is not proof that a person approved a sensitive action.
pub(super) fn requires_explicit_grant(method: &Method, path: &str) -> bool {
    web_pairing::computer_only(method, path)
        || path.starts_with("/api/secrets")
        || path.starts_with("/api/sign-ins")
        || path == "/api/projects/apply-autonomy"
        || (path.starts_with("/api/projects/") && matches!(path.split('/').nth(4), Some("keys" | "connectors")))
        || (path.starts_with("/api/automations/") && path.ends_with("/address"))
        || path.starts_with("/api/browser/asks/")
        || matches!(
            path,
            "/api/integrations/github/sync-mcp"
                | "/api/tailscale/bundle"
                | "/api/tailscale/apply"
                | "/api/tailscale/sync"
                | "/api/import/run"
        )
        || path.starts_with("/api/mcp")
        || path.starts_with("/api/tailscale/website-approval")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_same_tailnet_user_on_a_direct_untagged_node_is_trusted() {
        let status = json!({"Self":{"UserID":10,"ID":"server"},"User":{"10":{"LoginName":"owner@example.com"}},
            "Peer":{"p":{"ID":"peer","UserID":10,"TailscaleIPs":["100.64.0.9"]}}});
        let who = json!({"Node":{"StableID":"peer","User":10,"Addresses":["100.64.0.9/32"]},
            "UserProfile":{"ID":10,"LoginName":"owner@example.com"}});
        let node = Node { id: "peer".into(), name: "arbitrary".into(), address: "100.64.0.9".parse().unwrap() };
        assert_eq!(identity(&status, &who, &node), Identity::Owner);
        let mut local = status.clone();
        local["Self"]["TailscaleIPs"] = json!(["100.64.0.9"]);
        assert_eq!(identity(&local, &who, &node), Identity::Unknown);
        for (field, value) in [
            ("Tags", json!(["tag:machine"])),
            ("Sharer", json!(99)),
            ("User", json!(11)),
            ("Addresses", json!(["100.64.0.8/32"])),
            ("StableID", json!("fake")),
            ("ShareeNode", json!(true)),
        ] {
            let mut other = who.clone();
            other["Node"][field] = value;
            assert_eq!(identity(&status, &other, &node), Identity::Refuse, "{field}");
        }
        assert_eq!(identity(&status, &Value::Null, &node), Identity::Unknown);
        assert_eq!(identity(&Value::Null, &who, &node), Identity::Unknown);
    }
}
