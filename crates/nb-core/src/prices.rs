//! What models cost: a list that comes with the app, a newer one from models.dev, and the user's own prices.
use crate::domain::{ProviderDriverKind, ProviderInstanceConfig};
use crate::{nb_home_dir, sanitize_model_id};
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, RwLock};

/// The list as it was when this version was made. To renew it, copy `cache/model-prices.json` here.
const SHIPPED: &str = include_str!("model-prices.json");
pub const PRICE_LIST_URL: &str = "https://models.dev/api.json";

/// The services whose prices are kept, by the name models.dev has for them. For a model that is on
/// several lists the first one counts, so its maker comes before those who resell it.
const SERVICES: [&str; 24] = [
    "anthropic",
    "openai",
    "google",
    "xai",
    "deepseek",
    "mistral",
    "meta",
    "moonshotai",
    "zai",
    "minimax",
    "alibaba",
    "cohere",
    "perplexity",
    "openrouter",
    "trustedrouter",
    "groq",
    "cerebras",
    "togetherai",
    "fireworks-ai",
    "deepinfra",
    "baseten",
    "nebius",
    "novita-ai",
    "huggingface",
];

/// US dollars for a million tokens.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Price {
    #[serde(rename = "in")]
    pub input: f64,
    pub out: f64,
    /// Tokens the provider had in its cache. The price of new ones where none is published.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub write: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
struct Listed {
    #[serde(flatten)]
    price: Price,
    /// Another price for requests above this many tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    long: Option<(i64, Price)>,
}

/// Tokens of one or more requests. `read` includes those from the cache and those written to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tokens {
    pub read: i64,
    pub cached: i64,
    pub cache_writes: i64,
    pub written: i64,
}

impl std::ops::Add for Tokens {
    type Output = Self;

    fn add(self, more: Self) -> Self {
        Self {
            read: self.read + more.read,
            cached: self.cached + more.cached,
            cache_writes: self.cache_writes + more.cache_writes,
            written: self.written + more.written,
        }
    }
}

impl Tokens {
    /// What came on top of an `earlier` count. Never less than nothing, also when an agent corrects itself.
    pub fn since(self, earlier: Self) -> Self {
        Self {
            read: (self.read - earlier.read).max(0),
            cached: (self.cached - earlier.cached).max(0),
            cache_writes: (self.cache_writes - earlier.cache_writes).max(0),
            written: (self.written - earlier.written).max(0),
        }
    }
}

impl Price {
    pub fn of(&self, tokens: Tokens) -> f64 {
        let new = (tokens.read - tokens.cached - tokens.cache_writes).max(0) as f64;
        (new * self.input
            + tokens.cached as f64 * self.read.unwrap_or(self.input)
            + tokens.cache_writes as f64 * self.write.unwrap_or(self.input)
            + tokens.written as f64 * self.out)
            / 1_000_000.0
    }

    fn doubled(self) -> Self {
        Self {
            input: self.input * 2.0,
            out: self.out * 2.0,
            read: self.read.map(|price| price * 2.0),
            write: self.write.map(|price| price * 2.0),
        }
    }

    fn check(&self) -> Result<()> {
        let all = [Some(self.input), Some(self.out), self.read, self.write];
        if all.into_iter().flatten().any(|price| !price.is_finite() || !(0.0..=100_000.0).contains(&price)) {
            bail!("a price is a number of dollars for a million tokens, such as 3 or 0.25");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PriceList {
    /// The day it was fetched.
    as_of: String,
    services: BTreeMap<String, BTreeMap<String, Listed>>,
}

/// Reads models.dev's list and leaves out what is not needed to work out a price.
fn read_list(document: &Value, as_of: &str) -> Result<PriceList> {
    let price = |cost: &Value| {
        let price = Price {
            input: cost["input"].as_f64()?,
            out: cost["output"].as_f64()?,
            read: cost["cache_read"].as_f64(),
            write: cost["cache_write"].as_f64(),
        };
        price.check().is_ok().then_some(price)
    };
    let mut services = BTreeMap::new();
    for service in SERVICES {
        let mut models = BTreeMap::new();
        for (id, model) in document[service]["models"].as_object().into_iter().flatten() {
            let Some(usual) = price(&model["cost"]) else { continue };
            let long = model["cost"]["tiers"].as_array().into_iter().flatten().find_map(|tier| {
                let above = tier["tier"]["size"].as_i64().filter(|_| tier["tier"]["type"] == "context")?;
                Some((above, price(tier)?))
            });
            models.insert(canonical(id), Listed { price: usual, long });
        }
        services.insert(service.to_string(), models);
    }
    let known: usize = services.values().map(BTreeMap::len).sum();
    // Better an old list than one that lost its models because the format changed.
    if known < 100 || services["anthropic"].is_empty() || services["openai"].is_empty() {
        bail!("the price list from models.dev has an unknown format");
    }
    Ok(PriceList { as_of: as_of.into(), services })
}

/// One spelling for "Claude-Opus-5.6" and "claude-opus-5-6-20261101".
fn canonical(model: &str) -> String {
    let name = sanitize_model_id(model).to_lowercase().replace('.', "-");
    let name = name.trim_end_matches("[1m]").trim_end_matches("-latest");
    let dated = name.rsplit_once(['-', '@']).filter(|(_, date)| date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()));
    dated.map_or(name, |(name, _)| name).to_string()
}

fn after_maker(model: &str) -> &str {
    model.rsplit('/').next().unwrap_or(model)
}

fn host_of(address: &str) -> String {
    let address = address.split("://").last().unwrap_or_default();
    address.split(['/', ':']).next().unwrap_or_default().to_lowercase()
}

/// Kimi and GLM have other prices in China, in yuan. The list has only those for the rest of the world.
/// platform.kimi.com/docs/pricing/chat and docs.bigmodel.cn/cn/guide/start/pricing, December 28, 2026.
fn has_prices_of_china(host: &str) -> bool {
    ["moonshot.cn", "kimi.com", "bigmodel.cn"].iter().any(|domain| is_at(host, domain))
}

fn is_at(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// api-docs.deepseek.com/quick_start/pricing, December 28, 2026. Public holidays in China are left out there and not here:
/// on those days this says too much, which is the safe side for a spending limit.
fn is_busy(at: DateTime<Utc>) -> bool {
    at.weekday().num_days_from_monday() < 5 && matches!(at.hour(), 1..=3 | 6..=9)
}

/// The list a provider's own models are on, when it has one.
fn service_of(provider: &ProviderInstanceConfig, host: &str) -> Option<&'static str> {
    match provider.driver {
        ProviderDriverKind::ClaudeCli | ProviderDriverKind::AnthropicApi => return Some("anthropic"),
        ProviderDriverKind::CodexCli => return Some("openai"),
        ProviderDriverKind::GrokAcp => return Some("xai"),
        ProviderDriverKind::MuseCli => return Some("meta"),
        ProviderDriverKind::AntigravityAcp | ProviderDriverKind::CursorCli | ProviderDriverKind::AcpAgent => return None,
        ProviderDriverKind::OpenAiCompat => {}
    }
    let at = [
        ("openai.com", "openai"),
        ("googleapis.com", "google"),
        ("x.ai", "xai"),
        ("deepseek.com", "deepseek"),
        ("mistral.ai", "mistral"),
        ("moonshot.ai", "moonshotai"),
        ("z.ai", "zai"),
        ("minimax.io", "minimax"),
        ("aliyuncs.com", "alibaba"),
        ("cohere.com", "cohere"),
        ("perplexity.ai", "perplexity"),
        ("openrouter.ai", "openrouter"),
        ("trustedrouter.com", "trustedrouter"),
        ("trustedrouter.ai", "trustedrouter"),
        ("groq.com", "groq"),
        ("cerebras.ai", "cerebras"),
        ("together.xyz", "togetherai"),
        ("together.ai", "togetherai"),
        ("fireworks.ai", "fireworks-ai"),
        ("deepinfra.com", "deepinfra"),
        ("baseten.co", "baseten"),
        ("nebius.com", "nebius"),
        ("novita.ai", "novita-ai"),
        ("huggingface.co", "huggingface"),
    ];
    at.iter().find(|(domain, _)| is_at(host, domain)).map(|(_, service)| *service)
}

/// Prices the user set, by "provider::model".
pub type OwnPrices = BTreeMap<String, Price>;

pub fn own_price_key(provider_id: &str, model: &str) -> String {
    format!("{}::{}", provider_id.trim(), sanitize_model_id(model)).to_lowercase()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PriceFrom {
    /// The user set it.
    Own,
    List,
}

#[derive(Debug, Default)]
pub struct PriceBook {
    list: PriceList,
    pub own: OwnPrices,
}

impl PriceBook {
    pub fn as_of(&self) -> &str {
        &self.list.as_of
    }

    /// What a provider's model costs on the lists, and on whose.
    fn listed(&self, provider: &ProviderInstanceConfig, address: &str, model: &str) -> Option<(&'static str, Listed)> {
        let host = host_of(address);
        if has_prices_of_china(&host) {
            return None;
        }
        let name = canonical(model);
        let on = |service: &'static str, name: &str| Some((service, *self.list.services.get(service)?.get(name)?));
        service_of(provider, &host).and_then(|service| on(service, &name)).or_else(|| {
            // Routers write "maker/model", and some agents only the model.
            let bare = after_maker(&name);
            SERVICES.iter().find_map(|service| on(service, &name).or_else(|| on(service, bare)))
        })
    }

    /// Whether the price is twice as high at busy hours. DeepSeek itself does that, whichever agent asks. Those who resell its
    /// models don't, and so a price of theirs isn't one to double.
    pub fn has_busy_hours(&self, provider: &ProviderInstanceConfig, address: &str, model: &str) -> bool {
        is_at(&host_of(address), "deepseek.com")
            && !self.own.contains_key(&own_price_key(&provider.id, model))
            && self.listed(provider, address, model).is_some_and(|(service, _)| service == "deepseek")
    }

    /// The price for requests of about `size` tokens. It is the busy one if any of the times in `at` is, such as the begin or
    /// the end of a call: nobody says which of them counts, and too much is the safe side for a spending limit. `None` when
    /// nobody published one.
    /// They go to `address`, which isn't always the one in the form: an agent's own settings can name another.
    pub fn price(
        &self,
        provider: &ProviderInstanceConfig,
        address: &str,
        model: &str,
        size: i64,
        at: &[DateTime<Utc>],
    ) -> Option<(Price, PriceFrom)> {
        if let Some(own) = self.own.get(&own_price_key(&provider.id, model)) {
            return Some((*own, PriceFrom::Own));
        }
        let (_, listed) = self.listed(provider, address, model)?;
        let price = listed.long.filter(|(above, _)| size > *above).map_or(listed.price, |(_, price)| price);
        let is_double = at.iter().copied().any(is_busy) && self.has_busy_hours(provider, address, model);
        Some((if is_double { price.doubled() } else { price }, PriceFrom::List))
    }
}

fn list_path() -> PathBuf {
    nb_home_dir().join("cache/model-prices.json")
}

/// The user's own prices, a file they can edit.
pub fn own_prices_path() -> PathBuf {
    nb_home_dir().join("prices.json")
}

static BOOK: LazyLock<RwLock<Arc<PriceBook>>> = LazyLock::new(|| {
    let shipped: PriceList = serde_json::from_str(SHIPPED).expect("the shipped price list is valid");
    let fetched = std::fs::read(list_path()).ok().and_then(|text| serde_json::from_slice::<PriceList>(&text).ok());
    // An update of the app can bring a newer list than the one that was fetched last.
    let list = fetched.filter(|list| list.as_of >= shipped.as_of).unwrap_or(shipped);
    RwLock::new(Arc::new(PriceBook { list, own: crate::files::read(&own_prices_path()) }))
});

pub fn price_book() -> Arc<PriceBook> {
    BOOK.read().expect("price book lock").clone()
}

/// Sets or takes away the user's own price for a model.
pub fn set_own_price(provider_id: &str, model: &str, price: Option<Price>) -> Result<()> {
    let mut book = BOOK.write().expect("price book lock");
    // The file may have been edited since.
    let mut own: OwnPrices = crate::files::read(&own_prices_path());
    let key = own_price_key(provider_id, model);
    match price {
        Some(price) => {
            price.check()?;
            own.insert(key, price);
        }
        None => {
            own.remove(&key);
        }
    }
    crate::files::write(&own_prices_path(), &own)?;
    *book = Arc::new(PriceBook { list: book.list.clone(), own });
    Ok(())
}

/// Takes over a list just fetched from models.dev, and keeps it for the next start.
pub fn take_price_list(document: &[u8], today: &str) -> Result<()> {
    let list = read_list(&serde_json::from_slice(document).context("models.dev sent something that isn't a price list")?, today)?;
    let path = list_path();
    std::fs::create_dir_all(path.parent().expect("a file in a folder"))?;
    let draft = path.with_extension("tmp");
    std::fs::write(&draft, serde_json::to_vec(&list)?)?;
    std::fs::rename(&draft, &path).with_context(|| format!("could not save {}", path.display()))?;
    let mut book = BOOK.write().expect("price book lock");
    *book = Arc::new(PriceBook { list, own: book.own.clone() });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn provider(driver: ProviderDriverKind, url: &str) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            id: "mine".into(),
            display_name: "Mine".into(),
            driver,
            enabled: true,
            is_open_weight: false,
            provider_tier: String::new(),
            base_url: Some(url.into()),
            binary_path: None,
            home_path: None,
            default_model: String::new(),
            allowed_models: vec![],
            extra_body: None,
            api_key_ref: None,
        }
    }

    fn times(at: Option<&str>) -> Vec<DateTime<Utc>> {
        at.iter().map(|at| at.parse().unwrap()).collect()
    }

    fn book() -> PriceBook {
        PriceBook { list: serde_json::from_str(SHIPPED).unwrap(), own: OwnPrices::new() }
    }

    #[test]
    fn models_are_found_however_a_provider_spells_them() {
        let book = book();
        let cost = |driver, url: &str, model: &str| {
            book.price(&provider(driver, url), url, model, 0, &[]).map(|(price, _)| (price.input, price.out))
        };
        use ProviderDriverKind::*;
        let opus = Some((4.0, 20.0));
        assert_eq!(cost(ClaudeCli, "", "claude-opus-5-6"), opus);
        assert_eq!(cost(ClaudeCli, "", "t3-oauth-claude-claude-opus-5-6[1m]"), opus);
        assert_eq!(cost(AnthropicApi, "", "claude-opus-5-6-20261101"), opus);
        assert_eq!(cost(OpenAiCompat, "https://openrouter.ai/api/v1", "anthropic/claude-opus-5.6"), opus);
        assert_eq!(cost(CursorCli, "", "claude-opus-5.6"), opus, "an agent without a list of its own");
        assert!(cost(CodexCli, "", "gpt-6.3-astra").is_some());
        assert_eq!(cost(OpenAiCompat, "https://example.com/v1", "something-of-my-own"), None);
        // The same model can cost more or less elsewhere.
        let service = |url: &str| service_of(&provider(OpenAiCompat, url), &host_of(url));
        assert_eq!(service("https://api.groq.com/openai/v1"), Some("groq"));
        assert_eq!(service("https://api.x.ai/v1"), Some("xai"));
        assert_eq!(service("https://notx.ai.example.com/v1"), None);
    }

    #[test]
    fn a_price_covers_each_kind_of_token_once() {
        let price = Price { input: 4.0, out: 20.0, read: Some(0.2), write: Some(5.0) };
        let tokens = Tokens { read: 1_000_000, cached: 700_000, cache_writes: 100_000, written: 50_000 };
        assert!((price.of(tokens) - (0.8 + 0.14 + 0.5 + 1.0)).abs() < 1e-9);
        let plain = Price { read: None, write: None, ..price };
        assert!((plain.of(tokens) - (4.0 + 1.0)).abs() < 1e-9, "without a cache price they cost what new ones cost");
        assert_eq!(price.of(Tokens { read: 5, cached: 9, ..Default::default() }), 9.0 * 0.2 / 1e6, "never less than nothing");
    }

    #[test]
    fn long_requests_have_their_own_price_and_own_prices_win() {
        let mut book = book();
        let codex = provider(ProviderDriverKind::CodexCli, "");
        let (usual, from) = book.price(&codex, "", "gpt-6.3-astra", 200_000, &[]).unwrap();
        let (long, _) = book.price(&codex, "", "gpt-6.3-astra", 300_000, &[]).unwrap();
        assert_eq!((usual.input, long.input, from), (8.0, 16.0, PriceFrom::List));
        let own = Price { input: 1.0, out: 2.0, read: None, write: None };
        book.own.insert(own_price_key("mine", "GPT-6.3-astra"), own);
        assert_eq!(book.price(&codex, "", "gpt-6.3-astra", 300_000, &[]), Some((own, PriceFrom::Own)));
    }

    #[test]
    fn deepseek_itself_costs_twice_as_much_at_busy_hours() {
        use ProviderDriverKind::*;
        let mut book = book();
        let (direct, code) = ("https://api.deepseek.com/v1", "https://api.deepseek.com/anthropic");
        let cost = |book: &PriceBook, driver, url: &str, at: Option<&str>| {
            book.price(&provider(driver, url), url, "deepseek-v4-pro", 1000, &times(at)).unwrap().0
        };
        let usual = cost(&book, OpenAiCompat, direct, None);
        assert!(usual.read.is_some());
        let twice = Price { input: usual.input * 2.0, out: usual.out * 2.0, read: usual.read.map(|read| read * 2.0), write: usual.write };
        // The 28th is a Monday.
        for (at, is_busy) in [
            ("2026-12-28T00:59:59Z", false),
            ("2026-12-28T01:00:00Z", true),
            ("2026-12-28T03:59:59Z", true),
            ("2026-12-28T04:00:00Z", false),
            ("2026-12-28T05:59:59Z", false),
            ("2026-12-28T06:00:00Z", true),
            ("2027-01-01T09:59:59Z", true),
            ("2026-12-28T10:00:00Z", false),
            ("2026-12-26T02:00:00Z", false),
            ("2026-12-27T07:00:00Z", false),
        ] {
            assert_eq!(cost(&book, OpenAiCompat, direct, Some(at)), if is_busy { twice } else { usual }, "{at}");
        }
        let busy = Some("2026-12-28T02:00:00Z");
        assert_eq!(cost(&book, ClaudeCli, code, busy), twice, "through Claude Code it is the same account");
        for reseller in ["https://openrouter.ai/api/v1", "https://notdeepseek.com/v1"] {
            assert_eq!(cost(&book, OpenAiCompat, reseller, busy), cost(&book, OpenAiCompat, reseller, None), "{reseller}");
        }
        book.own.insert(own_price_key("mine", "deepseek-v4-pro"), usual);
        assert_eq!(cost(&book, OpenAiCompat, direct, busy), usual, "the person's own price is what they pay");
    }

    #[test]
    fn a_price_of_a_reseller_is_not_doubled() {
        let mut book = book();
        let address = "https://api.deepseek.com/v1";
        let direct = provider(ProviderDriverKind::OpenAiCompat, address);
        assert!(book.has_busy_hours(&direct, address, "deepseek-v4-pro"));
        // A model that is new at DeepSeek and only on the list of someone else yet.
        let known = book.list.services["deepseek"]["deepseek-v4-pro"];
        book.list.services.get_mut("openrouter").unwrap().insert("deepseek/deepseek-new".into(), known);
        let new = |at: Option<&str>| book.price(&direct, address, "deepseek/deepseek-new", 1000, &times(at)).unwrap().0;
        assert_eq!(new(Some("2026-12-28T02:00:00Z")), new(None));
        assert!(!book.has_busy_hours(&direct, address, "deepseek/deepseek-new"), "so the table doesn't say it either");
    }

    #[test]
    fn a_list_in_another_format_is_refused() {
        assert!(read_list(&json!({ "anthropic": { "models": {} } }), "2026-01-01").is_err());
        assert!(take_price_list(b"<html>", "2026-01-01").is_err());
        assert!(Price { input: -1.0, out: 1.0, read: None, write: None }.check().is_err());
    }

    #[test]
    fn an_account_in_china_has_other_prices_than_the_list() {
        let book = PriceBook { list: serde_json::from_str(SHIPPED).unwrap(), own: OwnPrices::new() };
        let price = |url: &str, model: &str| book.price(&provider(ProviderDriverKind::OpenAiCompat, url), url, model, 1000, &[]);
        for (overseas, china, model) in [
            ("https://api.moonshot.ai/v1", "https://api.moonshot.cn/v1", "kimi-k3.1-pro"),
            ("https://api.z.ai/api/paas/v4", "https://open.bigmodel.cn/api/paas/v4", "glm-5.4"),
        ] {
            assert!(price(overseas, model).is_some(), "{overseas}");
            assert_eq!(price(china, model), None, "{china}");
            let mut own = PriceBook { list: PriceList::default(), own: OwnPrices::new() };
            own.own.insert(own_price_key("mine", model), Price { input: 2.0, out: 9.0, read: None, write: None });
            let own = own.price(&provider(ProviderDriverKind::OpenAiCompat, china), china, model, 1000, &[]);
            assert_eq!(own.unwrap().1, PriceFrom::Own, "the person's own price still counts");
        }
    }
}
