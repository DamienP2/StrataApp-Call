//! Call fournisseur de contenus MOS, comme Graphics ou Air : chaque invitation est un objet
//! `call:<id>` que la rédaction met dans un sujet (« Invité Call »). Le Core lit les objets
//! (`/strata/mos/objects`), les canaux (`/strata/mos/channels`) et réserve une place
//! (`/strata/mos/create` : une invitation à compléter). Call suit les conducteurs du Core et dit
//! l'état de chaque élément Call à la rédaction (`/api/mos/stat`) : `NOT READY` tant que
//! l'invité n'est pas prêt, `READY` prêt ou sur un canal, `PLAY` sur un canal à l'antenne
//! (tally rouge), `STOP` quand il en sort. L'état fin (programmée, envoyée, en test…) est dans
//! l'objet (`mosPayload`) et dans l'API interne (`/api/ext/invites`, événements en direct).
use axum::{extract::State, routing::get, routing::post, Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    invites::{self, Req},
    model::{now_ms, Fmt, Invite, Kind, Tally, CHANNELS},
    App,
};

pub const SCHEMA: &str = "urn:strata:call";

/// Un élément Call d'un conducteur.
#[derive(Clone, Debug, PartialEq)]
pub struct MosRef {
    pub ro: String,
    pub story: String,
    pub item: String,
    pub obj: String,
    pub channel: String,
}

#[derive(Default)]
pub struct Mos {
    /// Invitation → ses éléments dans les conducteurs.
    refs: Mutex<HashMap<String, Vec<MosRef>>>,
    said: Mutex<HashMap<String, &'static str>>,
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/strata/mos/objects", get(objects))
        .route("/strata/mos/channels", get(channels))
        .route("/strata/mos/create", post(create))
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn kind(k: Kind) -> &'static str {
    if k == Kind::Off {
        "off"
    } else {
        "direct"
    }
}

/// « Direct · Canal 2 · 16:9 ».
pub fn description(i: &Invite) -> String {
    let ch = if i.kind == Kind::Off {
        String::new()
    } else if i.target == 0 {
        " · Attente".into()
    } else {
        format!(" · Canal {}", i.target)
    };
    let f = if i.fmt == Fmt::Tall { "9:16" } else { "16:9" };
    format!(
        "{}{ch} · {f}",
        if i.kind == Kind::Off { "Off" } else { "Direct" }
    )
}

/// L'objet MOS d'une invitation.
pub fn object(app: &App, i: &Invite) -> Value {
    let st = invites::state(app, i);
    let opt = |v: Option<u64>| v.map(|x| x.to_string()).unwrap_or_default();
    let payload = format!(
        r#"<call id="{}" name="{}" role="{}" email="{}" kind="{}" channel="{}" fmt="{}" show="{}" air="{}" send="{}" opens="{}" closes="{}" mailed="{}" state="{}"/>"#,
        esc(&i.id),
        esc(&i.name),
        esc(&i.role),
        esc(&i.email),
        kind(i.kind),
        i.target,
        if i.fmt == Fmt::Tall { "9:16" } else { "16:9" },
        esc(&i.show),
        opt(i.air),
        opt(i.send_at),
        i.opens,
        i.closes,
        opt(i.mailed),
        st
    );
    json!({
        "objID": format!("call:{}", i.id),
        "objSlug": if i.role.is_empty() { i.name.clone() } else { format!("{} · {}", i.name, i.role) },
        "objGroup": i.show,
        "objType": "VIDEO",
        "objTB": 25,
        "objDur": 0,
        "description": description(i),
        "ready": matches!(st, "ready" | "connected"),
        "mosExternalMetadata": [{ "mosSchema": SCHEMA, "mosPayload": payload }],
    })
}

/// Les invitations encore utiles (ni révoquées, ni fermées depuis plus d'un jour).
async fn objects(State(app): State<Arc<App>>) -> Json<Value> {
    let now = now_ms();
    let list = app.hub.invites.lock().unwrap().clone();
    let v: Vec<Value> = list
        .iter()
        .filter(|i| i.revoked.is_none() && i.closes + 24 * 3_600_000 > now)
        .map(|i| object(&app, i))
        .collect();
    Json(json!({ "objects": v }))
}

/// Les canaux de Call, que les régies se réservent.
async fn channels() -> Json<Value> {
    let v: Vec<Value> = (1..=CHANNELS)
        .map(|n| json!({ "id": n.to_string(), "name": format!("Call {n}"), "kind": "player" }))
        .collect();
    Json(json!({ "channels": v }))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct CreateReq {
    op: String,
    #[serde(rename = "objID")]
    obj_id: String,
    #[serde(rename = "objSlug")]
    slug: String,
    #[serde(rename = "objGroup")]
    group: String,
    #[serde(rename = "createdBy")]
    by: String,
}

/// Une place réservée par la rédaction : une invitation à compléter (nom, e-mail, heures) par
/// l'API interne. `update` change son nom et son émission, `delete` la révoque.
async fn create(
    State(app): State<Arc<App>>,
    Json(r): Json<CreateReq>,
) -> Result<Json<Value>, (axum::http::StatusCode, String)> {
    let id = r
        .obj_id
        .strip_prefix("call:")
        .unwrap_or_default()
        .to_string();
    let i = match r.op.as_str() {
        "new" => {
            let req = Req {
                name: Some(if r.slug.trim().is_empty() {
                    "Invité".into()
                } else {
                    r.slug.clone()
                }),
                show: Some(r.group.clone()),
                ext: Some("mos".into()),
                ..Req::default()
            };
            invites::create(&app, &req, if r.by.is_empty() { "MOS" } else { &r.by })?
        }
        "update" => invites::patch(
            &app,
            &id,
            &Req {
                name: (!r.slug.trim().is_empty()).then(|| r.slug.clone()),
                show: Some(r.group.clone()),
                ..Req::default()
            },
        )?,
        "delete" => {
            invites::revoke(&app, &id)?;
            return Ok(Json(json!({ "objID": r.obj_id, "deleted": true })));
        }
        _ => return Err((axum::http::StatusCode::BAD_REQUEST, "op".into())),
    };
    let mut o = object(&app, &i);
    o["ready"] = json!(false);
    Ok(Json(o))
}

/// Les éléments Call des conducteurs.
pub fn refs_of(ros: &[Value]) -> HashMap<String, Vec<MosRef>> {
    let mut out: HashMap<String, Vec<MosRef>> = HashMap::new();
    for ro in ros {
        let ro_id = ro["id"].as_str().unwrap_or_default();
        for st in ro["stories"].as_array().into_iter().flatten() {
            for it in st["items"].as_array().into_iter().flatten() {
                let obj = it["objId"].as_str().unwrap_or_default();
                let Some(id) = obj.strip_prefix("call:") else {
                    continue;
                };
                out.entry(id.to_string()).or_default().push(MosRef {
                    ro: ro_id.into(),
                    story: st["id"].as_str().unwrap_or_default().into(),
                    item: it["id"].as_str().unwrap_or_default().into(),
                    obj: obj.into(),
                    channel: it["channel"].as_str().unwrap_or_default().into(),
                });
            }
        }
    }
    out
}

/// L'état MOS d'une invitation : PLAY sur un canal à l'antenne, READY prêt, NOT READY sinon.
pub fn status(app: &App, id: &str) -> &'static str {
    let b = app.hub.board.lock().unwrap();
    if let Some(n) = b.channel_of(id) {
        if b.channels[n as usize - 1].tally == Tally::Pgm {
            return "PLAY";
        }
        return "READY";
    }
    match b.guests.get(id) {
        Some(g) if g.ready => "READY",
        _ => "NOT READY",
    }
}

impl Mos {
    /// Dit l'état de chaque élément Call (une fois par changement, tout avec `again`).
    pub fn report(&self, app: &App, again: bool) {
        let refs = self.refs.lock().unwrap().clone();
        for (id, list) in refs {
            let st = status(app, &id);
            for r in list {
                let key = format!("{}\u{1}{}\u{1}{}", r.ro, r.story, r.item);
                let prev = {
                    let mut said = self.said.lock().unwrap();
                    let prev = said.insert(key, st);
                    if !again && prev == Some(st) {
                        continue;
                    }
                    prev
                };
                let say = |status: &str| {
                    let body = json!({ "roId": r.ro, "storyId": r.story, "itemId": r.item, "objId": r.obj,
                        "channel": r.channel, "status": status });
                    if let Err(e) = app.core.send("POST", "/api/mos/stat", Some(&body)) {
                        tracing::debug!("MOS stat: {e}");
                    }
                };
                if prev == Some("PLAY") && st != "PLAY" {
                    say("STOP");
                }
                say(st);
            }
        }
    }

    /// Les conducteurs du Core, suivis en attente longue (fil à part).
    pub fn run(app: Arc<App>) {
        let mut rev: Option<u64> = None;
        loop {
            let path = match rev {
                Some(r) => format!("/api/mos/running-orders?rev={r}"),
                None => "/api/mos/running-orders".into(),
            };
            match app.core.long_get(&path, 35) {
                Ok(v) => {
                    rev = v["rev"].as_u64();
                    if v["unchanged"] != true {
                        let ros = v["runningOrders"].as_array().cloned().unwrap_or_default();
                        *app.mos.refs.lock().unwrap() = refs_of(&ros);
                        app.mos.report(&app, true);
                    }
                }
                Err(e) => {
                    tracing::debug!("MOS: {e}");
                    rev = None;
                    std::thread::sleep(Duration::from_secs(5));
                }
            }
        }
    }

    /// Les changements d'état (invité prêt, à l'antenne…) partent aussitôt.
    pub async fn watch(app: Arc<App>) {
        let mut w = app.hub.watch();
        loop {
            let _ = tokio::time::timeout(Duration::from_secs(5), w.changed()).await;
            let a = app.clone();
            let _ = tokio::task::spawn_blocking(move || a.mos.report(&a, false)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rundown_items_and_text() {
        let ros = vec![json!({"id": "RO-1", "stories": [
            {"id": "S1", "items": [
                {"id": "1", "objId": "graphics:demo/lt"},
                {"id": "2", "objId": "call:abc", "channel": "2"}]},
            {"id": "S2", "items": [{"id": "7", "objId": "call:abc"}]}]})];
        let r = refs_of(&ros);
        assert_eq!(r.len(), 1);
        assert_eq!(r["abc"].len(), 2);
        assert_eq!(
            r["abc"][0],
            MosRef {
                ro: "RO-1".into(),
                story: "S1".into(),
                item: "2".into(),
                obj: "call:abc".into(),
                channel: "2".into()
            }
        );
        let i = Invite {
            target: 2,
            ..Invite::default()
        };
        assert_eq!(description(&i), "Direct · Canal 2 · 16:9");
        let i = Invite {
            kind: Kind::Off,
            fmt: Fmt::Tall,
            ..Invite::default()
        };
        assert_eq!(description(&i), "Off · 9:16");
        assert_eq!(esc("a<\"b\">&"), "a&lt;&quot;b&quot;&gt;&amp;");
    }
}
