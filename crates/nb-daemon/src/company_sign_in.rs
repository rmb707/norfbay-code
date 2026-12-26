//! Asking a company's identity service who someone is, with OpenID Connect: Okta, Microsoft Entra, Google Workspace,
//! Keycloak and others speak it.
//!
//! The person signs in on the service's own page. It sends their browser back here with a code that works once, which is
//! exchanged for a signed statement about them. Nothing in that statement counts before its signature, its sender, whom
//! it is for, its time and the random number of this very sign-in are checked.

use anyhow::{Context, Result, bail, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, RsaPublicKeyComponents, UnparsedPublicKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::sync::LazyLock;
use std::time::Duration;

/// How far the clocks of two computers may be apart.
const CLOCKS_APART: i64 = 120;
const LONGEST_ANSWER: usize = 1 << 20;

/// The company's identity service, and who of its people may use NB Code here.
// A misspelled `domains` would let in everybody.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub issuer: String,
    pub client_id: String,
    /// Google gives one to desktop apps too and doesn't treat it as a secret there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// Email domains. Without any, everybody whom the service lets in.
    #[serde(default)]
    pub domains: Vec<String>,
    /// Being in one of them is enough. Without any, everybody.
    #[serde(default)]
    pub groups: Vec<String>,
    /// After this long the person signs in again.
    #[serde(default = "a_working_day")]
    pub hours: u32,
}

fn a_working_day() -> u32 {
    12
}

const GOOGLE: &str = "https://accounts.google.com";

impl Service {
    /// The same settings in one way of writing, or what is wrong with them.
    pub fn checked(mut self) -> Result<Self> {
        self.issuer = self.issuer.trim().trim_end_matches('/').to_string();
        self.client_id = self.client_id.trim().to_string();
        self.client_secret = self.client_secret.map(|secret| secret.trim().to_string()).filter(|secret| !secret.is_empty());
        safe_address(&self.issuer).context("The address of the sign-in service")?;
        ensure!(!self.client_id.is_empty(), "Enter the client ID of NB Code at your sign-in service.");
        let tidy = |list: Vec<String>| list.into_iter().map(|one| one.trim().to_string()).filter(|one| !one.is_empty()).collect::<Vec<_>>();
        self.domains = tidy(self.domains).iter().map(|domain| domain.trim_start_matches('@').to_ascii_lowercase()).collect();
        self.groups = tidy(self.groups);
        ensure!((1..=720).contains(&self.hours), "A sign-in can last between 1 hour and 30 days.");
        // Everybody in the world can have an account there.
        ensure!(
            self.issuer != GOOGLE || !self.domains.is_empty(),
            "Google also signs in private accounts, so enter your company's domain."
        );
        Ok(self)
    }

    /// Whether this person may use NB Code here.
    fn admits(&self, claims: &Value, email: &str) -> Result<()> {
        if !self.domains.is_empty() {
            let domain = email.rsplit_once('@').map(|(_, domain)| domain.to_ascii_lowercase()).unwrap_or_default();
            ensure!(self.domains.contains(&domain), "{email} doesn't belong to {}.", self.domains.join(" or "));
            // Someone can have a private Google account with the address of a company.
            let company = claims["hd"].as_str().unwrap_or_default().to_ascii_lowercase();
            ensure!(self.issuer != GOOGLE || self.domains.contains(&company), "{email} isn't an account of your company.");
        }
        if !self.groups.is_empty() {
            let of = |claim: &Value| claim.as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
            let theirs = [of(&claims["groups"]), of(&claims["roles"])].concat();
            ensure!(
                theirs.iter().any(|group| self.groups.contains(group)),
                "{email} isn't in a group that may use NB Code. Your IT team can add you."
            );
        }
        Ok(())
    }
}

/// Whoever reads along could sign in as someone else, so only https, except on this computer.
fn safe_address(address: &str) -> Result<reqwest::Url> {
    let url = reqwest::Url::parse(address).ok().filter(|url| url.has_host()).context("is not a web address")?;
    let here = matches!(url.host_str(), Some("127.0.0.1" | "localhost"));
    ensure!(url.scheme() == "https" || (url.scheme() == "http" && here), "has to begin with https://");
    ensure!(url.username().is_empty() && url.password().is_none(), "can't have a name or password in it");
    Ok(url)
}

/// What the service says about itself.
struct About {
    authorize: String,
    token: String,
    keys: String,
    revocation: Option<String>,
    scope: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Person {
    /// Stays the same when a name or an address changes.
    pub id: String,
    pub email: String,
    pub name: String,
}

/// What the service answered.
#[derive(Debug, Clone)]
pub struct Proof {
    /// Some services leave it out when they are only asked again.
    pub person: Option<Person>,
    /// With it the service is asked now and then whether the person is still allowed in.
    pub refresh: Option<String>,
    /// The signed ID token itself, when the service returned one.
    pub id_token: Option<String>,
    /// When `id_token` runs out (Unix seconds).
    pub id_token_exp: Option<i64>,
}

/// Why the service could not be asked, or what it said.
#[derive(Debug)]
pub enum Refusal {
    /// The service, or these settings, say no.
    No(anyhow::Error),
    /// It didn't answer, which says nothing about the person.
    Unknown(anyhow::Error),
}

/// A sign-in that someone began and hasn't finished.
#[derive(Debug, Clone)]
pub struct Begun {
    pub service: Service,
    pub state: String,
    nonce: String,
    verifier: String,
    back: String,
}

static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    // A redirect could take a code or a token to another place.
    let client = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(20));
    client.build().expect("a plain client")
});

fn random() -> Result<String> {
    let mut bytes = [0u8; 32];
    SystemRandom::new().fill(&mut bytes).ok().context("this computer could not produce random numbers")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

async fn json_of(request: reqwest::RequestBuilder) -> Result<(bool, Value), anyhow::Error> {
    let mut answer =
        request.header("accept", "application/json").send().await.map_err(|e| e.without_url()).context("it can't be reached")?;
    let status = answer.status();
    let mut body = Vec::new();
    while let Some(piece) = answer.chunk().await.map_err(|e| e.without_url())? {
        body.extend_from_slice(&piece);
        ensure!(body.len() <= LONGEST_ANSWER, "its answer is too long");
    }
    ensure!(!status.is_server_error() && status.as_u16() != 429, "it has a problem of its own (error {})", status.as_u16());
    Ok((status.is_success(), serde_json::from_slice(&body).unwrap_or_default()))
}

async fn about(service: &Service) -> Result<About> {
    let (found, said) = json_of(CLIENT.get(format!("{}/.well-known/openid-configuration", service.issuer))).await?;
    ensure!(found, "there is no sign-in service at that address");
    // Otherwise one service could speak for another.
    let named = said["issuer"].as_str().unwrap_or_default();
    ensure!(named.trim_end_matches('/') == service.issuer, "it calls itself “{named}”. Enter that address if it is the right one");
    let place = |name: &str| -> Result<String> {
        let address = said[name].as_str().with_context(|| format!("it doesn't say its {name}"))?;
        safe_address(address).with_context(|| format!("its {name}"))?;
        Ok(address.to_string())
    };
    let revocation = match said["revocation_endpoint"].as_str() {
        Some(address) if !address.is_empty() => {
            safe_address(address).context("its revocation_endpoint")?;
            Some(address.to_string())
        }
        _ => None,
    };
    let knows = |scope: &str, when_unlisted: bool| match said["scopes_supported"].as_array() {
        Some(known) => known.iter().any(|one| one == scope),
        None => when_unlisted,
    };
    let mut scope = "openid email profile".to_string();
    for (more, wanted, when_unlisted) in [("offline_access", true, true), ("groups", !service.groups.is_empty(), false)] {
        if wanted && knows(more, when_unlisted) {
            scope = format!("{scope} {more}");
        }
    }
    Ok(About { authorize: place("authorization_endpoint")?, token: place("token_endpoint")?, keys: place("jwks_uri")?, revocation, scope })
}

/// The page where the person signs in. The service sends them to `back` afterwards.
pub async fn begin(service: Service, back: String) -> Result<(Begun, String)> {
    let about = about(&service).await?;
    let begun = Begun { state: random()?, nonce: random()?, verifier: random()?, service, back };
    let mut page = reqwest::Url::parse(&about.authorize)?;
    page.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &begun.service.client_id)
        .append_pair("redirect_uri", &begun.back)
        .append_pair("scope", &about.scope)
        .append_pair("state", &begun.state)
        .append_pair("nonce", &begun.nonce)
        .append_pair("code_challenge", &URL_SAFE_NO_PAD.encode(Sha256::digest(&begun.verifier)))
        .append_pair("code_challenge_method", "S256");
    if begun.service.issuer == GOOGLE {
        // It has no scope for this.
        page.query_pairs_mut().append_pair("access_type", "offline").append_pair("prompt", "consent");
    }
    Ok((begun, page.into()))
}

/// Exchanges the code for who the person is.
pub async fn finish(begun: &Begun, code: &str) -> Result<(Person, Option<String>), Refusal> {
    let (person, proof) = finish_proof(begun, code).await?;
    Ok((person, proof.refresh))
}

/// Exchanges the code and keeps the verified ID token alongside the person and refresh token.
pub async fn finish_proof(begun: &Begun, code: &str) -> Result<(Person, Proof), Refusal> {
    let form = [("grant_type", "authorization_code"), ("code", code), ("redirect_uri", &begun.back), ("code_verifier", &begun.verifier)];
    let proof = ask(&begun.service, &form, Some(&begun.nonce)).await?;
    let person = proof.person.clone().ok_or_else(|| Refusal::No(anyhow::anyhow!("it didn't say who you are")))?;
    Ok((person, proof))
}

/// Asks whether someone who signed in before is still allowed in.
pub async fn still_allowed(service: &Service, person: &Person, refresh: &str) -> Result<Proof, Refusal> {
    let proof = ask(service, &[("grant_type", "refresh_token"), ("refresh_token", refresh)], None).await?;
    if proof.person.as_ref().is_some_and(|now| now.id != person.id) {
        return Err(Refusal::No(anyhow::anyhow!("it answered about someone else")));
    }
    Ok(proof)
}

/// Revokes a refresh token at the service's revocation endpoint, if it offers one.
pub async fn revoke(service: &Service, refresh: &str) -> Result<()> {
    let about = about(service).await?;
    let Some(endpoint) = about.revocation else { return Ok(()) };
    let mut form = vec![("token", refresh), ("token_type_hint", "refresh_token"), ("client_id", &service.client_id)];
    if let Some(secret) = &service.client_secret {
        form.push(("client_secret", secret));
    }
    let answer = CLIENT
        .post(&endpoint)
        .form(&form)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|e| e.without_url())
        .context("it can't be reached")?;
    ensure!(answer.status().is_success(), "it refused to revoke the token (error {})", answer.status().as_u16());
    Ok(())
}

async fn ask(service: &Service, form: &[(&str, &str)], nonce: Option<&str>) -> Result<Proof, Refusal> {
    let about = about(service).await.map_err(Refusal::Unknown)?;
    let mut form = form.to_vec();
    form.push(("client_id", &service.client_id));
    if let Some(secret) = &service.client_secret {
        form.push(("client_secret", secret));
    }
    let (fine, said) = json_of(CLIENT.post(&about.token).form(&form)).await.map_err(Refusal::Unknown)?;
    if !fine {
        let why = ["error_description", "error"].iter().find_map(|name| said[*name].as_str()).unwrap_or("it gave no reason");
        let why = anyhow::anyhow!(nb_core::redact_text(&why.chars().take(300).collect::<String>()));
        // Anything else, such as a changed secret, says nothing about this person.
        let about_them = nonce.is_some() || said["error"] == "invalid_grant";
        return Err(if about_them { Refusal::No(why) } else { Refusal::Unknown(why) });
    }
    let refresh = said["refresh_token"].as_str().map(String::from);
    let Some(statement) = said["id_token"].as_str() else {
        return Ok(Proof { person: None, refresh, id_token: None, id_token_exp: None });
    };
    let (_, keys) = json_of(CLIENT.get(&about.keys)).await.map_err(Refusal::Unknown)?;
    let (person, exp) = person_and_expiry(service, statement, &keys, nonce, chrono::Utc::now().timestamp()).map_err(Refusal::No)?;
    Ok(Proof { person: Some(person), refresh, id_token: Some(statement.to_string()), id_token_exp: Some(exp) })
}

/// Who a signed statement is about, once everything about it is right.
fn person_and_expiry(service: &Service, statement: &str, keys: &Value, nonce: Option<&str>, now: i64) -> Result<(Person, i64)> {
    let claims = signed_claims(statement, keys)?;
    let issuer = claims["iss"].as_str().unwrap_or_default();
    ensure!(issuer.trim_end_matches('/') == service.issuer, "the statement about you comes from another service");
    let ours = |one: &Value| one == service.client_id.as_str();
    let (for_us, shared) = match &claims["aud"] {
        Value::Array(all) => (all.iter().any(ours), all.len() > 1),
        one => (ours(one), false),
    };
    ensure!(for_us, "the statement about you is meant for another app");
    ensure!(if shared || !claims["azp"].is_null() { ours(&claims["azp"]) } else { true }, "another app asked for the statement about you");
    let ends = claims["exp"].as_f64().context("the statement about you has no end")? as i64;
    ensure!(now < ends + CLOCKS_APART, "the statement about you has run out. Check the clock of this computer");
    let made = claims["iat"].as_f64().context("the statement about you has no date")? as i64;
    ensure!(made <= now + CLOCKS_APART, "the statement about you is from the future. Check the clock of this computer");
    // Without this, a statement from an earlier sign-in could be used again.
    if let Some(nonce) = nonce {
        ensure!(claims["nonce"] == nonce, "the statement about you belongs to another sign-in");
    }
    let id = claims["sub"].as_str().filter(|id| !id.is_empty()).context("the statement doesn't say who you are")?;
    ensure!(claims["email_verified"] != false && claims["email_verified"] != "false", "your email address isn't confirmed there");
    let email = ["email", "preferred_username", "upn"].iter().find_map(|name| claims[*name].as_str()).unwrap_or(id).trim().to_string();
    service.admits(&claims, &email)?;
    let name = claims["name"].as_str().filter(|name| !name.trim().is_empty()).unwrap_or(&email).to_string();
    Ok((Person { id: id.into(), email, name }, ends))
}

#[cfg(test)]
fn person_in(service: &Service, statement: &str, keys: &Value, nonce: Option<&str>, now: i64) -> Result<Person> {
    person_and_expiry(service, statement, keys, nonce, now).map(|(person, _)| person)
}

/// What is in a signed statement, if one of the service's keys signed it. The statement can't choose how it is checked
/// beyond these two ways, so "none" or a shared password never count.
fn signed_claims(statement: &str, keys: &Value) -> Result<Value> {
    let mut parts = statement.split('.');
    let (Some(head), Some(body), Some(signed), None) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        bail!("the statement about you can't be read");
    };
    let read = |part: &str| URL_SAFE_NO_PAD.decode(part).ok().context("the statement about you can't be read");
    let header: Value = serde_json::from_slice(&read(head)?)?;
    let signature = read(signed)?;
    let covered = format!("{head}.{body}");
    let kind = match header["alg"].as_str() {
        Some("RS256") => "RSA",
        Some("ES256") => "EC",
        other => bail!("the statement about you is signed in a way that isn't accepted ({})", other.unwrap_or("none")),
    };
    let fits = |key: &&Value| {
        key["kty"] == kind && (key["use"].is_null() || key["use"] == "sig") && (header["kid"].is_null() || key["kid"] == header["kid"])
    };
    let right = |key: &Value| -> Option<bool> {
        let part = |name: &str| URL_SAFE_NO_PAD.decode(key[name].as_str()?).ok();
        Some(match kind {
            "RSA" => {
                let public = RsaPublicKeyComponents { n: part("n")?, e: part("e")? };
                public.verify(&signature::RSA_PKCS1_2048_8192_SHA256, covered.as_bytes(), &signature).is_ok()
            }
            _ => {
                let point = [vec![4], part("x")?, part("y")?].concat();
                key["crv"] == "P-256"
                    && UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point).verify(covered.as_bytes(), &signature).is_ok()
            }
        })
    };
    let known = keys["keys"].as_array().into_iter().flatten().filter(fits).any(|key| right(key) == Some(true));
    ensure!(known, "the signature under the statement about you is wrong");
    Ok(serde_json::from_slice(&read(body)?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
    use serde_json::json;

    const NOW: i64 = 1_800_000_000;

    struct Signer(EcdsaKeyPair);

    impl Signer {
        fn new() -> Self {
            let random = SystemRandom::new();
            let made = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &random).unwrap();
            Self(EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, made.as_ref(), &random).unwrap())
        }

        fn keys(&self) -> Value {
            let point = self.0.public_key().as_ref();
            let part = |bytes: &[u8]| URL_SAFE_NO_PAD.encode(bytes);
            json!({ "keys": [{ "kty": "EC", "crv": "P-256", "kid": "one", "use": "sig", "x": part(&point[1..33]), "y": part(&point[33..]) }] })
        }

        fn sign(&self, header: Value, claims: &Value) -> String {
            let part = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
            let covered = format!("{}.{}", part(&header), part(claims));
            let signature = self.0.sign(&SystemRandom::new(), covered.as_bytes()).unwrap();
            format!("{covered}.{}", URL_SAFE_NO_PAD.encode(signature))
        }
    }

    fn service() -> Service {
        Service { issuer: "https://id.acme.internal".into(), client_id: "nb".into(), hours: 12, ..Default::default() }
    }

    fn claims(change: Value) -> Value {
        let mut claims = json!({ "iss": "https://id.acme.internal", "aud": "nb", "sub": "u1", "exp": NOW + 300, "iat": NOW, "nonce": "n",
            "email": "sam@acme.internal", "email_verified": true, "name": "Sam Rivera", "groups": ["Engineering"] });
        claims.as_object_mut().unwrap().extend(change.as_object().unwrap().clone());
        claims
    }

    #[test]
    fn a_statement_counts_only_when_everything_about_it_is_right() {
        let signer = Signer::new();
        let head = || json!({ "alg": "ES256", "kid": "one" });
        let look =
            |service: &Service, change: Value| person_in(service, &signer.sign(head(), &claims(change)), &signer.keys(), Some("n"), NOW);
        let sam = Person { id: "u1".into(), email: "sam@acme.internal".into(), name: "Sam Rivera".into() };
        assert_eq!(look(&service(), json!({})).unwrap(), sam);
        assert_eq!(look(&service(), json!({ "aud": ["other", "nb"], "azp": "nb" })).unwrap(), sam);
        for wrong in [
            json!({ "iss": "https://evil.example" }),
            json!({ "aud": "other" }),
            json!({ "aud": ["other", "nb"] }),
            json!({ "azp": "other" }),
            json!({ "exp": NOW - 300 }),
            json!({ "exp": null }),
            json!({ "iat": NOW + 600 }),
            json!({ "nonce": "an older one" }),
            json!({ "nonce": null }),
            json!({ "sub": "" }),
            json!({ "email_verified": false }),
        ] {
            assert!(look(&service(), wrong.clone()).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_wrong_signature_or_a_weaker_way_to_sign_is_refused() {
        let (signer, stranger) = (Signer::new(), Signer::new());
        let read = |statement: &str| person_in(&service(), statement, &signer.keys(), Some("n"), NOW);
        assert!(read(&stranger.sign(json!({ "alg": "ES256", "kid": "one" }), &claims(json!({})))).is_err());
        assert!(read(&signer.sign(json!({ "alg": "ES256", "kid": "gone" }), &claims(json!({})))).is_err());
        for alg in ["none", "HS256", "RS256"] {
            assert!(read(&signer.sign(json!({ "alg": alg, "kid": "one" }), &claims(json!({})))).is_err(), "{alg}");
        }
        let good = signer.sign(json!({ "alg": "ES256" }), &claims(json!({})));
        assert!(read(&good).is_ok());
        let parts: Vec<&str> = good.split('.').collect();
        let other = URL_SAFE_NO_PAD.encode(claims(json!({ "email": "boss@acme.internal" })).to_string());
        assert!(read(&format!("{}.{other}.{}", parts[0], parts[2])).is_err(), "changed after it was signed");
        assert!(read(&format!("{}.{}.", parts[0], parts[1])).is_err());
    }

    #[test]
    fn only_people_of_the_company_and_its_groups_get_in() {
        let signer = Signer::new();
        let look = |service: &Service, change: Value| {
            person_in(service, &signer.sign(json!({ "alg": "ES256" }), &claims(change)), &signer.keys(), Some("n"), NOW)
        };
        let ours = Service { domains: vec!["acme.internal".into()], ..service() };
        assert!(look(&ours, json!({})).is_ok());
        assert!(look(&ours, json!({ "email": "sam@evil-acme.internal" })).is_err());
        assert!(look(&ours, json!({ "email": "sam@acme.internal.evil.example" })).is_err());
        assert!(look(&ours, json!({ "email": null })).is_err());
        let engineers = Service { groups: vec!["Engineering".into()], ..service() };
        assert!(look(&engineers, json!({})).is_ok());
        assert!(look(&engineers, json!({ "groups": ["Sales"] })).is_err());
        assert!(look(&engineers, json!({ "groups": null })).is_err());
        let google = Service { issuer: GOOGLE.into(), ..ours };
        assert!(look(&google, json!({ "iss": GOOGLE, "hd": "acme.internal" })).is_ok());
        assert!(look(&google, json!({ "iss": GOOGLE })).is_err(), "a private account with a company's address");
    }

    #[test]
    fn settings_that_would_let_in_too_many_are_refused() {
        let with = |issuer: &str| Service { issuer: issuer.into(), ..service() }.checked();
        assert_eq!(with(" https://id.acme.internal/ ").unwrap().issuer, "https://id.acme.internal");
        assert!(with("http://127.0.0.1:9000").is_ok());
        for issuer in ["http://id.acme.internal", "id.acme.internal", "", "https://me:pw@id.acme.internal", GOOGLE] {
            assert!(with(issuer).is_err(), "{issuer}");
        }
        assert!(Service { client_id: " ".into(), ..service() }.checked().is_err());
        assert!(Service { hours: 0, ..service() }.checked().is_err());
        let domains = Service { domains: vec![" @Acme.internal ".into(), "".into()], ..service() }.checked().unwrap().domains;
        assert_eq!(domains, ["acme.internal"]);
    }
}
