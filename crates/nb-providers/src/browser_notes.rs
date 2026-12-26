//! A closer look at one thing on a page, for the notes people make on it and for agents: how it looks and where in the
//! project it was written.

use crate::browser::{BrowserController, CdpClient};
use crate::browser_live::PAGE_JS;
use crate::browser_source::{Origin, trace};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::Path;

/// A part of the view, in the page's own pixels.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
pub struct Area {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

/// What someone pointed at.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Spot {
    At { x: f64, y: f64 },
    Box(Area),
}

#[derive(Serialize)]
pub struct Closer {
    /// A JPEG with a little of what is around it.
    picture: String,
    /// The part of the view that the picture shows.
    shown: Area,
    #[serde(flatten)]
    origin: Origin,
}

/// What is around a thing helps to recognise it.
const AROUND: f64 = 28.0;
/// Wide enough to read what is in it.
const WIDEST: f64 = 1400.0;

fn shown(thing: Area, view: (f64, f64)) -> Area {
    let (left, top) = ((thing.x - AROUND).max(0.0), (thing.y - AROUND).max(0.0));
    let (right, bottom) = ((thing.x + thing.w + AROUND).min(view.0), (thing.y + thing.h + AROUND).min(view.1));
    Area { x: left, y: top, w: (right - left).max(1.0), h: (bottom - top).max(1.0) }
}

impl BrowserController {
    /// Doesn't wait for what an agent does on the page meanwhile.
    pub async fn look_closer(&self, session_id: &str, spot: &Spot, project: Option<&Path>) -> Result<Closer> {
        let page = self.desk(session_id)?.page.borrow().clone();
        let cdp = CdpClient::open(&page.cdp.place).await?;
        let element = match spot {
            Spot::At { x, y } => format!("nb.at({x}, {y})"),
            Spot::Box(area) => format!("nb.holder({})", json!(area)),
        };
        cdp.evaluate_isolated(PAGE_JS).await?;
        let thing = match spot {
            Spot::At { .. } => serde_json::from_value(cdp.evaluate_isolated(&format!("nb.place({element})")).await?)
                .context("there is nothing at this place any more")?,
            Spot::Box(area) => *area,
        };
        let view = cdp.call("Page.getLayoutMetrics", json!({})).await?["cssVisualViewport"].clone();
        let part = |name: &str| view[name].as_f64().unwrap_or_default();
        let all = Area { x: 0.0, y: 0.0, w: part("clientWidth"), h: part("clientHeight") };
        // As for the live picture: only part of it from a page with a size of its own, and only from its connection.
        let sized = page.cdp.size().is_some();
        let shown = if sized { shown(thing, (all.w, all.h)) } else { all };
        let mut ask = json!({ "format": "jpeg", "quality": 88 });
        if sized {
            ask["clip"] = json!({ "x": shown.x + part("pageX"), "y": shown.y + part("pageY"), "width": shown.w, "height": shown.h, "scale": (WIDEST / shown.w).clamp(0.5, 2.0) });
        }
        let picture = page.cdp.picture(ask).await?;
        Ok(Closer { picture, shown, origin: origin(&cdp, node(&cdp, &element).await?, project).await? })
    }
}

/// Chrome's number for an element, which counts in every connection to the page.
async fn node(cdp: &CdpClient, element: &str) -> Result<i64> {
    let object = cdp.object_isolated(element).await?;
    let node = cdp.call("DOM.describeNode", json!({ "objectId": object })).await?;
    node["node"]["backendNodeId"].as_i64().context("this is no longer on the page")
}

async fn origin(cdp: &CdpClient, node: i64, project: Option<&Path>) -> Result<Origin> {
    let object = cdp.call("DOM.resolveNode", json!({ "backendNodeId": node })).await?;
    Ok(trace(cdp, object["object"]["objectId"].as_str().context("this is no longer on the page")?, project).await)
}

/// What an element is, how it is styled and where it was written, for an agent.
pub(crate) async fn describe(cdp: &CdpClient, element: &str, project: Option<&Path>) -> Result<Value> {
    cdp.evaluate_isolated(PAGE_JS).await?;
    let mut about = cdp.evaluate_isolated(&format!("((el) => el && nb.describe(el))({element})")).await?;
    let node = node(cdp, element).await?;
    // Looking for the source watches the page's scripts, which only its own connection should do.
    let origin = origin(&CdpClient::open(&cdp.place).await?, node, project).await?;
    about["source"] = json!(origin);
    Ok(about)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_shows_a_little_more_but_never_past_the_view() {
        let area = |x, y, w, h| Area { x, y, w, h };
        assert_eq!(shown(area(100.0, 100.0, 50.0, 20.0), (800.0, 600.0)), area(72.0, 72.0, 106.0, 76.0));
        assert_eq!(shown(area(-10.0, 580.0, 900.0, 90.0), (800.0, 600.0)), area(0.0, 552.0, 800.0, 48.0));
        let spot: Spot = serde_json::from_str(r#"{"box":{"x":1,"y":2,"w":3,"h":4}}"#).unwrap();
        assert!(matches!(spot, Spot::Box(area) if area.h == 4.0));
    }
}
