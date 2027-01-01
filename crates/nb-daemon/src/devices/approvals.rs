//! A one-time, owner-issued grant for a particular browser on a particular
//! Tailscale device. Normal program access never confers approval rights.
use super::*;
use crate::access::Caller;

#[derive(Deserialize)]
pub(super) struct Enroll {
    code: String,
}

#[derive(Deserialize)]
pub(super) struct Decision {
    number: String,
    allow: bool,
}

pub(super) struct Invitation {
    hash: String,
    created: Instant,
    remaining: usize,
}

impl Devices {
    fn invite(&self) -> Result<String> {
        let code = access_key::random()?[..12].to_owned();
        *lock(&self.invitation) = Some(Invitation { hash: digest(&code), created: Instant::now(), remaining: 5 });
        Ok(code)
    }

    fn enroll(&self, device: &AllowedDevice, code: &str) -> Result<()> {
        let By::Browser(browser) = &device.by else { bail!("Open NB Code in your app.") };
        let mut slot = lock(&self.invitation);
        let valid = slot.as_mut().is_some_and(|invite| {
            if invite.created.elapsed() >= Duration::from_secs(180) || invite.remaining == 0 {
                return false;
            }
            invite.remaining -= 1;
            is_same(&invite.hash, &digest(&code.trim().to_ascii_lowercase()))
        });
        if !valid {
            bail!("Incorrect or expired setup code. Request a new one on the computer.")
        }
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        let client = next
            .devices
            .iter_mut()
            .find(|d| {
                d.id == device.id
                    && d.id != HERE
                    && (d.lets_in(&device.by) || (device.owner_only() && Device::matching(&d.owner_browsers, &device.by).is_some()))
            })
            .context("This device is no longer allowed.")?;
        // Even on a device with programs enabled, match this browser's exact credential.
        if !device.owner_only() && client.browser(&device.by).is_none() {
            client.browsers.push(browser.clone());
            let overflow = client.browsers.len().saturating_sub(MAX_BROWSERS);
            client.browsers.drain(..overflow);
        }
        client.approver = Some(browser.clone());
        self.save(&next)?;
        *saved = next;
        *slot = None;
        Ok(())
    }

    fn can_review(&self, client: &AllowedDevice) -> bool {
        let By::Browser(browser) = &client.by else { return false };
        lock(&self.saved).devices.iter().any(|d| {
            d.id != HERE
                && d.id == client.id
                && (d.lets_in(&client.by) || (client.owner_only() && Device::matching(&d.owner_browsers, &client.by).is_some()))
                && d.approver.as_ref() == Some(browser)
        })
    }

    fn disable_review(&self, id: &str) -> Result<()> {
        let mut saved = lock(&self.saved);
        let mut next = saved.clone();
        next.devices.iter_mut().find(|d| d.id == id).context("No such device.")?.approver = None;
        self.save(&next)?;
        *saved = next;
        Ok(())
    }

    fn reviewable(w: &Waiting, client: &str) -> bool {
        w.node.id != HERE && w.node.id != client && w.asked.elapsed() < STILL_ASKS && matches!(w.by, By::Browser(_))
    }

    fn review_list(&self, client: &AllowedDevice) -> Value {
        let enrolled = self.can_review(client);
        let mut waiting = Vec::new();
        if enrolled {
            for (id, w) in lock(&self.waiting).iter().filter(|(_, w)| Self::reviewable(w, &client.id)) {
                waiting.push(json!({"id":id,"name":w.node.name,"address":w.node.address,"number":w.by.number()}));
            }
            waiting.sort_by_key(|w| w["id"].to_string());
        }
        let (programs, approved) = {
            let saved = lock(&self.saved);
            let own = saved.devices.iter().find(|d| d.own_browser(client));
            (own.map(|d| d.programs), own.is_some_and(|d| d.browser(&client.by).is_some()))
        };
        // A client such as an MCP app may only try once. Use the same lifetime
        // as the host's Programs request, and never expose other nodes here.
        let program_request = (programs == Some(false))
            .then(|| {
                lock(&self.waiting)
                    .values()
                    .find(|w| w.node.id == client.id && w.by == By::Program && w.asked.elapsed() < ASKED_LATELY)
                    .map(|w| w.node.name.clone())
            })
            .flatten();
        json!({"enrolled":enrolled, "waiting":waiting, "own_programs":programs, "approved":approved, "program_request":program_request})
    }

    fn decide_remote(&self, client: &AllowedDevice, id: &str, decision: Decision) -> Result<()> {
        let _serial = lock(&self.decisions);
        if !self.can_review(client) {
            bail!("This device cannot review requests.")
        }
        let (node, by) = lock(&self.waiting)
            .get(id)
            .filter(|w| Self::reviewable(w, &client.id) && w.by.number().as_deref() == Some(decision.number.as_str()))
            .map(|w| (w.node.clone(), w.by.clone()))
            .context("This request has changed or expired.")?;
        if decision.allow {
            self.allow(node, by)
        } else {
            // Do not use remove(id): a missing request must never revoke a device.
            let (mut refused, mut waiting) = (lock(&self.refused), lock(&self.waiting));
            if waiting.remove(id).is_none() {
                bail!("This request is no longer waiting.")
            }
            refused.push(Refused { id: node.id, by, at: Instant::now() });
            Ok(())
        }
    }
}

pub(super) async fn invitation(State(state): State<Arc<AppState>>) -> Response {
    match state.devices.invite() {
        Ok(code) => Json(json!({"code":code})).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

pub(super) async fn revoke(State(state): State<Arc<AppState>>, UrlPath(id): UrlPath<String>) -> Response {
    let _serial = lock(&state.devices.decisions);
    answer(&state, state.devices.disable_review(&id))
}

async fn remote_only(req: Request, next: Next) -> Response {
    if !matches!(req.extensions().get::<Caller>(), Some(Caller::Tailnet { .. }))
        || !matches!(req.extensions().get::<AllowedDevice>().map(|d| &d.by), Some(By::Browser(_)))
    {
        return fail(StatusCode::FORBIDDEN, "Use your approved browser on Tailscale.");
    }
    next.run(req).await
}

async fn enroll(State(state): State<Arc<AppState>>, Extension(client): Extension<AllowedDevice>, Json(input): Json<Enroll>) -> Response {
    if let Err(e) = state.devices.enroll(&client, &input.code) {
        return fail(StatusCode::FORBIDDEN, e);
    }
    changed(&state);
    Json(state.devices.review_list(&client)).into_response()
}

async fn list(State(state): State<Arc<AppState>>, Extension(client): Extension<AllowedDevice>) -> Json<Value> {
    Json(state.devices.review_list(&client))
}

// No target ID is accepted. Recheck the explicit grant under the write lock.
async fn own_programs(
    State(state): State<Arc<AppState>>,
    Extension(client): Extension<AllowedDevice>,
    Json(req): Json<ProgramsReq>,
) -> Response {
    if let Err(e) = state.devices.change_programs(&client.id, req.allowed, Some(&client)) {
        return fail(StatusCode::FORBIDDEN, e);
    }
    changed(&state);
    Json(state.devices.review_list(&client)).into_response()
}

async fn decide(
    State(state): State<Arc<AppState>>,
    Extension(client): Extension<AllowedDevice>,
    UrlPath(id): UrlPath<String>,
    Json(input): Json<Decision>,
) -> Response {
    if !state.devices.can_review(&client) {
        return fail(StatusCode::FORBIDDEN, "Enable approvals for this device first.");
    }
    if let Err(e) = state.devices.decide_remote(&client, &id, input) {
        return fail(StatusCode::CONFLICT, e);
    }
    changed(&state);
    Json(state.devices.review_list(&client)).into_response()
}

pub(super) fn routes() -> Router<Arc<AppState>> {
    Router::new()
        .route("/api/device-requests", get(list))
        .route("/api/device-requests/programs", put(own_programs))
        .route("/api/device-requests/enroll", post(enroll))
        .route("/api/device-requests/{id}/decide", post(decide))
        .route_layer(from_fn(remote_only))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::{AgentBrowser, Held};
    use axum::body::Body;
    use tower::ServiceExt;

    #[tokio::test]
    async fn people_only_refuses_tools_held_commands_and_driven_browsers() {
        let app = Router::new().route("/decision", post(|| async { StatusCode::NO_CONTENT })).route_layer(from_fn(people_only));
        let request = || Request::post("/decision");
        let cases = [
            request().header(crate::nb_mcp::ASKER_HEADER, "assistant"),
            request().extension(AgentBrowser),
            request().extension(Held(HashMap::new())),
        ];
        for case in cases {
            let response = app.clone().oneshot(case.body(Body::empty()).unwrap()).await.unwrap();
            assert_eq!(response.status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(app.oneshot(request().body(Body::empty()).unwrap()).await.unwrap().status(), StatusCode::NO_CONTENT);
    }

    #[test]
    fn a_pending_program_is_shown_to_the_browsers_of_its_own_device_only() {
        let devices = Arc::new(Devices::default());
        let approve = |id: &str, address: &str| {
            let node = Node { id: id.into(), name: id.into(), address: address.parse().unwrap() };
            devices.allow(node.clone(), By::browser(id)).unwrap();
            let browser = devices.pass(&node, By::browser(id)).unwrap();
            (node, browser)
        };
        let (pc, local) = approve("pc", "100.64.0.3");
        let (_, phone) = approve("phone", "100.64.0.4");
        devices.save_grant(pc.clone(), By::browser("automatic"), true).unwrap();
        let automatic = devices.pass_owner(&pc, By::browser("automatic")).unwrap();
        assert!(devices.ask(pc, By::Program));
        assert_eq!(devices.review_list(&local)["program_request"], "pc");
        let elsewhere = devices.review_list(&phone);
        assert_eq!(elsewhere["own_programs"], false);
        assert_eq!(elsewhere.get("program_request"), Some(&Value::Null));
        assert!(devices.change_programs("pc", true, Some(&phone)).is_err());
        assert_eq!(devices.review_list(&automatic)["program_request"], "pc", "the owner's browser needs no second approval");
        devices.change_programs("pc", true, Some(&automatic)).unwrap();
        let pc = Node { id: "pc".into(), name: "pc".into(), address: "100.64.0.3".parse().unwrap() };
        let through_programs = devices.pass(&pc, By::browser("automatic")).unwrap();
        assert!(!through_programs.owner_only() && through_programs.from_owner_trust() && through_programs.is_trusted_browser());
        assert!(!devices.pass(&pc, By::browser("made up")).unwrap().is_trusted_browser(), "Programs alone is not enough");
        let list = devices.review_list(&through_programs);
        assert_eq!((&list["own_programs"], &list["approved"]), (&json!(true), &json!(false)));
        devices.change_programs("pc", false, Some(&through_programs)).unwrap();
        devices.change_programs("pc", true, Some(&automatic)).unwrap();
        devices.owner_setting("pc", false).unwrap();
        assert!(devices.pass(&pc, By::browser("automatic")).is_none() && devices.pass(&pc, By::Program).is_none());
        let approved = devices.pass(&pc, By::browser("pc")).expect("one that a person approved stays");
        assert!(!approved.is_trusted_browser() && !approved.from_owner_trust(), "but it no longer counts as the owner's");
        assert!(devices.change_programs("pc", true, Some(&automatic)).is_err(), "after automatic access is off");
    }

    #[test]
    fn approver_cannot_delegate_to_programs_itself_or_another_browser_without_a_match() {
        let devices = Arc::new(Devices::default());
        let node = |id: &str| Node { id: id.into(), name: id.into(), address: "100.64.0.3".parse().unwrap() };
        let first = node("mobile");
        devices.allow(first.clone(), By::Program).unwrap();
        let client = devices.pass(&first, By::browser("one")).unwrap();
        let program = devices.pass(&first, By::Program).unwrap();
        let other = devices.pass(&first, By::browser("two")).unwrap();
        assert!(devices.change_programs("mobile", false, Some(&other)).is_err());
        let code = devices.invite().unwrap();
        assert!(devices.enroll(&program, &code).is_err());
        assert!(devices.enroll(&client, "bad").is_err());
        assert!(!devices.can_review(&client));
        devices.enroll(&client, &code).unwrap();
        assert!(devices.enroll(&other, &code).is_err());
        assert!(!devices.can_review(&other) && !devices.can_review(&program));
        devices.set_programs("mobile", false).unwrap();
        assert!(devices.can_review(&client));
        for (n, b) in [
            (Node::here(), By::browser("server")),
            (first, By::browser("self")),
            (node("laptop"), By::Program),
            (node("site"), By::Website),
            (node("laptop"), By::browser("app")),
        ] {
            assert!(devices.ask(n, b));
        }
        let list = devices.review_list(&client);
        let rows = list["waiting"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        let id = rows[0]["id"].as_str().unwrap();
        let number = rows[0]["number"].as_str().unwrap().to_owned();
        let decision = |allow| Decision { allow, number: number.clone() };
        assert!(devices.decide_remote(&other, id, decision(true)).is_err());
        assert!(devices.decide_remote(&client, id, Decision { allow: true, number: "invalid".into() }).is_err());
        assert!(devices.decide_remote(&client, "laptop.programs", decision(true)).is_err());
        assert!(devices.pass(&node("laptop"), By::browser("app")).is_none());
        devices.decide_remote(&client, id, decision(false)).unwrap();
        assert!(devices.decide_remote(&client, id, decision(true)).is_err());
        assert!(devices.pass(&node("laptop"), By::browser("app")).is_none());
        devices.disable_review("mobile").unwrap();
        assert!(!devices.can_review(&client));
    }
}
