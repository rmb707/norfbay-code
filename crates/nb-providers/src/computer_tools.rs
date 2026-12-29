//! The tools with which agents use websites and desktops: one set, whether the thing they look at is a page or a
//! screen. Built-in agents and those that come over MCP get the same.

use crate::browser::{BROWSER_ACT_HELP, BROWSER_ACTIONS, MAX_ELEMENTS};
use crate::types::ToolDef;
use serde_json::{Map, Value, json};

const DESKTOP_ACTIONS: [&str; 11] =
    ["click", "double_click", "right_click", "move", "drag", "scroll", "type", "key", "ax_press", "ax_setvalue", "focus_window"];

/// `pages` and `desktops` are what the agent may use.
pub fn computer_tools(pages: bool, desktops: bool) -> Vec<ToolDef> {
    let mut tools = Vec::new();
    if pages || desktops {
        let host = json!({ "host": { "type": "string", "description": "Also list the open windows of this desktop, such as `mac`" } });
        tools.push(tool(
            "computer_targets",
            &[
                (pages, "List what you can use: the pages that are open and the browser profiles."),
                (desktops, "List the desktops of this computer and of the PCs set up in fleet.json, with what each one allows."),
            ],
            &[(desktops, host)],
            &[],
        ));
    }
    if pages {
        tools.push(tool(
            "computer_open",
            &[(true, "Open a web page, signed in where the profile is. No window comes up: the person goes on undisturbed and can look at the page in NB Code. Returns a `session_id`, numbered elements to click or type in, and the page's text.")],
            &[(true, json!({
                "url": { "type": "string", "description": "The address" },
                "session_id": { "type": "string", "description": "Go to the address in this open page instead of a new one" },
                "label": { "type": "string", "description": "What the page is for, as the person reads it" },
                "profile_id": { "type": "string", "description": "A browser profile from computer_targets (default: the active one)" },
                "width": { "type": "integer", "description": "Pixels" },
                "height": { "type": "integer", "description": "Pixels" },
                "mobile": { "type": "boolean", "description": "Be a phone, 390x844 unless sized" },
                "fast": { "type": "boolean", "description": "Only read the page: returns its text at once, without sign-ins, and leaves no page open. For documentation and the like. If that fails or shows too little, open it without this" },
                "window": { "type": "boolean", "description": "Open a Chrome window on the person's screen. Only when they asked to have it there (default false)" }
            }))],
            &["url"],
        ));
    }
    if pages || desktops {
        tools.push(tool(
            "computer_observe",
            &[
                (pages, "Look at an open page (`session_id`): its numbered elements, text and errors, or with `log` what it logged or requested."),
                (desktops, "See a desktop, or one window of it (`app`, and `host` for another computer): its controls and a `state_id` for computer_act that lasts 45 seconds. All positions are pixels of the picture."),
            ],
            &[
                (true, json!({ "include_image": { "type": "boolean", "description": "Take a picture, and return `markdown` that shows it in your reply (default: for a desktop yes, for a page no)" } })),
                (pages, json!({
                    "session_id": { "type": "string", "description": "An open page, from computer_open or computer_targets" },
                    "max_elements": { "type": "integer", "description": format!("List fewer elements than the {MAX_ELEMENTS} a look returns at most") },
                    "include_page_text": { "type": "boolean", "description": "Default true" },
                    "log": { "type": "string", "enum": ["console", "network"], "description": "Return only what the page logged, or its requests" },
                    "errors_only": { "type": "boolean", "description": "For `log`" },
                    "limit": { "type": "integer", "description": "For `log` (default 50)" }
                })),
                (desktops, json!({
                    "app": { "type": "string", "description": "An app's name, or `Desktop` for the whole screen" },
                    "host": { "type": "string", "description": "`mac` (default) or an id from computer_targets" },
                    "window_id": { "type": "string", "description": "One window, from computer_targets" },
                    "pid": { "type": "integer", "description": "The process whose window it is" },
                    "window_title": { "type": "string", "description": "A part of the title" }
                })),
            ],
            &[],
        ));
        let mut actions: Vec<&str> = if pages { BROWSER_ACTIONS.to_vec() } else { Vec::new() };
        if desktops {
            actions.extend(DESKTOP_ACTIONS.iter().filter(|action| !pages || !BROWSER_ACTIONS.contains(action)));
        }
        tools.push(tool(
            "computer_act",
            &[
                (pages, "Do one thing on an open page (`session_id`) and see it afterwards."),
                (pages, BROWSER_ACT_HELP),
                (desktops, "On a desktop, do one thing where you just looked: with the `state_id` of that look, `x` and `y` in its picture, and one of the actions click, double_click, right_click, move, drag, scroll, type, key, ax_press, ax_setvalue or focus_window. A Windows PC refuses input while a person has used it in the last 20 seconds."),
            ],
            &[
                (true, json!({
                    "action": { "type": "string", "enum": actions, "description": "What to do" },
                    "text": { "type": "string", "description": "What to type" },
                    "key": { "type": "string", "description": "A key or combination, such as Enter, a or Control+Shift+K" },
                    "x": { "type": "number", "description": "Pixels from the left" },
                    "y": { "type": "number", "description": "Pixels from the top" }
                })),
                (pages, json!({
                    "session_id": { "type": "string", "description": "An open page, from computer_open or computer_targets" },
                    "expected_state_id": { "type": "string", "description": "Only act if the page is still in this state" },
                    "url": { "type": "string", "description": "For navigate" },
                    "index": { "type": "integer", "description": "Element number, or tab number for switch_tab" },
                    "files": { "type": "array", "items": { "type": "string" }, "description": "For upload_index: paths of files you may read" },
                    "clear_first": { "type": "boolean", "description": "For type_index: replace what is in the field (default true)" },
                    "submit": { "type": "boolean", "description": "For type_index: press Enter afterwards" },
                    "dy": { "type": "number", "description": "For scroll: pixels down on a page, negative for up (default 500). On a desktop steps of the wheel, where -3 is down" },
                    "script": { "type": "string", "description": "For eval_js: an expression, whose value is returned" },
                    "width": { "type": "integer", "description": "For set_viewport" },
                    "height": { "type": "integer", "description": "For set_viewport" },
                    "mobile": { "type": "boolean", "description": "For set_viewport: a touch screen and a phone's name for the site (default: narrower than 520)" },
                    "scheme": { "type": "string", "enum": ["system", "light", "dark"], "description": "For set_viewport: the colours the page is asked for" },
                    "network": { "type": "string", "enum": ["normal", "slow", "offline"], "description": "For set_viewport. It stays until you change it back" },
                    "zoom": { "type": "number", "description": "For set_viewport: 2 is 200%" },
                    "accept_dialog": { "type": "boolean", "description": "Answer a question the page asks with OK instead of Cancel" }
                })),
                (desktops, json!({
                    "state_id": { "type": "string", "description": "From computer_observe" },
                    "x2": { "type": "number", "description": "Where a drag ends" },
                    "y2": { "type": "number", "description": "Where a drag ends" },
                    "dx": { "type": "integer", "description": "For scroll, sideways" },
                    "dy": { "type": "number", "description": "For scroll: steps of the wheel, where -3 is down" },
                    "label": { "type": "string", "description": "The control to press or fill, for ax_press and ax_setvalue" },
                    "value": { "type": "string", "description": "For ax_setvalue" },
                    "window_id": { "type": "string", "description": "For focus_window" }
                })),
            ],
            &["action"],
        ));
    }
    if pages {
        let session = || json!({ "session_id": { "type": "string", "description": "The open page" } });
        tools.push(tool(
            "computer_sign_in",
            &[(true, "Sign in to the page a session shows, with a password or passkey the person saved in NB Code. Sign-ins the person marked \"without asking\" sign in automatically with no prompt; others ask for their fingerprint or a click, and every step is filled in for you, also a code from an authenticator app. If no sign-in matches in NB Code, this asks the person to sign in and waits up to 10 minutes. First check for an authorized signed-in tab in the right browser profile. Never repeat a pending request, switch accounts, or read passwords or cookies.")],
            &[(true, session()), (true, json!({ "account": { "type": "string", "description": "Which one, when several are saved" } }))],
            &["session_id"],
        ));
        tools.push(tool(
            "computer_close",
            &[(true, "Close a page when you are done with it. Its sign-ins stay.")],
            &[(true, session())],
            &["session_id"],
        ));
    }
    tools
}

/// What to tell an agent that calls a tool by the name it had before. A long chat can still know that one.
pub fn renamed(name: &str) -> Option<String> {
    let now = match name.trim_start_matches("preview_").trim_start_matches("browser_") {
        "open" => "computer_open",
        "act" | "click" | "evaluate" => "computer_act",
        "observe" | "screenshot" | "console" | "network" => "computer_observe",
        "status" | "profiles" | "computer_permissions" | "computer_windows" => "computer_targets",
        "close" => "computer_close",
        "nb_browser_signin" | "nb_browser_auth_status" => "computer_sign_in",
        _ => return None,
    };
    Some(format!("`{name}` is called `{now}` now, and takes other arguments. Look at its description before you use it."))
}

fn tool(name: &str, description: &[(bool, &str)], arguments: &[(bool, Value)], required: &[&str]) -> ToolDef {
    let description: Vec<&str> = description.iter().filter(|(may, _)| *may).map(|(_, text)| *text).collect();
    let mut properties = Map::new();
    for (_, some) in arguments.iter().filter(|(may, _)| *may) {
        for (name, about) in some.as_object().into_iter().flatten() {
            properties.entry(name).or_insert(about.clone());
        }
    }
    ToolDef {
        name: name.into(),
        description: description.join(" "),
        parameters: json!({ "type": "object", "properties": properties, "required": required }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_name_leads_to_the_tool_that_took_its_place() {
        let known: Vec<String> = computer_tools(true, true).into_iter().map(|tool| tool.name).collect();
        for (old, now) in [
            ("preview_open", "computer_open"),
            ("preview_evaluate", "computer_act"),
            ("browser_click", "computer_act"),
            ("preview_screenshot", "computer_observe"),
            ("browser_network", "computer_observe"),
            ("computer_permissions", "computer_targets"),
            ("nb_browser_signin", "computer_sign_in"),
            ("preview_close", "computer_close"),
        ] {
            assert!(renamed(old).unwrap().contains(&format!("`{now}`")) && known.iter().any(|name| name == now), "{old}");
        }
        assert!(known.iter().all(|name| renamed(name).is_none()) && renamed("make_coffee").is_none());
    }

    #[test]
    fn an_agent_is_offered_only_what_it_may_use() {
        let names = |pages, desktops| computer_tools(pages, desktops).into_iter().map(|tool| tool.name).collect::<Vec<_>>();
        assert!(names(false, false).is_empty());
        assert_eq!(names(false, true), ["computer_targets", "computer_observe", "computer_act"]);
        assert_eq!(names(true, true).len(), 6);
        let act =
            |pages, desktops| computer_tools(pages, desktops).into_iter().find(|tool| tool.name == "computer_act").unwrap().parameters;
        let does =
            |act: &Value, action: &str| act["properties"]["action"]["enum"].as_array().unwrap().iter().filter(|a| **a == action).count();
        assert_eq!((does(&act(true, false), "click_index"), does(&act(true, false), "drag")), (1, 0));
        assert_eq!((does(&act(false, true), "click_index"), does(&act(false, true), "drag")), (0, 1));
        assert_eq!(does(&act(true, true), "scroll"), 1, "both have it, and it is listed once");
        assert!(act(true, false)["properties"]["state_id"].is_null() && act(false, true)["properties"]["session_id"].is_null());
    }
}
