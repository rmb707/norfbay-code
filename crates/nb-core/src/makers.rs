//! The services of a few makers that NB Code knows more about than how to send them a message.

/// A service with keys of its own. A key for one is refused by the others, also at the same maker.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// Paid by use.
    Kimi,
    /// The plan of Kimi Code.
    KimiCode,
    /// Paid by use.
    Glm,
    /// The GLM Coding Plan, which its maker allows only in a few coding tools.
    GlmPlan,
    DeepSeek,
    Mistral,
}

/// The service at an address, and its host. Only for the maker's own host, over https: whoever asks sends a key there.
pub fn service_at(address: &str) -> Option<(Service, &'static str)> {
    let url = reqwest::Url::parse(address.trim()).ok()?;
    if url.scheme() != "https" || url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let under = |folder: &str| url.path().strip_prefix(folder).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
    let host = [
        "api.moonshot.ai",
        "api.moonshot.cn",
        "api.kimi.ai",
        "api.kimi.com",
        "api.z.ai",
        "open.bigmodel.cn",
        "api.deepseek.com",
        "api.mistral.ai",
    ];
    let host = host.into_iter().find(|host| url.host_str() == Some(host))?;
    let service = match host {
        "api.moonshot.ai" | "api.moonshot.cn" => Service::Kimi,
        "api.kimi.ai" | "api.kimi.com" if under("/coding") => Service::KimiCode,
        "api.z.ai" | "open.bigmodel.cn" if under("/api/anthropic") || under("/api/coding") => Service::GlmPlan,
        "api.z.ai" | "open.bigmodel.cn" if under("/api/paas") => Service::Glm,
        "api.deepseek.com" => Service::DeepSeek,
        "api.mistral.ai" => Service::Mistral,
        _ => return None,
    };
    Some((service, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_service_is_known_only_at_its_own_address() {
        for (address, expected) in [
            ("https://api.moonshot.ai/v1", Some(Service::Kimi)),
            (" https://API.moonshot.cn:443/v1/ ", Some(Service::Kimi)),
            ("https://api.kimi.ai/coding/v1", Some(Service::KimiCode)),
            ("https://api.kimi.com/coding/", Some(Service::KimiCode)),
            ("https://api.z.ai/api/paas/v4", Some(Service::Glm)),
            ("https://api.z.ai/api/anthropic", Some(Service::GlmPlan)),
            ("https://open.bigmodel.cn/api/coding/paas/v4", Some(Service::GlmPlan)),
            ("https://api.deepseek.com/v1", Some(Service::DeepSeek)),
            ("https://api.mistral.ai/v1", Some(Service::Mistral)),
            ("https://admin.mistral.ai/v1", None),
            ("http://api.moonshot.ai/v1", None),
            ("https://api.moonshot.ai:8443/v1", None),
            ("https://api.moonshot.ai.example.com/v1", None),
            ("https://proxy.api.moonshot.ai/v1", None),
            ("https://api.moonshot.ai@example.com/v1", None),
            ("https://example.com/https://api.z.ai/api/anthropic", None),
            ("https://api.z.ai/api/anthropical", None),
            ("https://api.kimi.com/v1", None),
            ("", None),
        ] {
            assert_eq!(service_at(address).map(|(service, _)| service), expected, "{address}");
        }
    }
}
