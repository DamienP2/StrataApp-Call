//! L'API interne des invitations, pour les autres plugins (Newsroom) : sur l'écouteur interne
//! seulement, jamais du côté public. Authentifiée comme les échanges entre plugins et Core :
//! depuis la machine (127.0.0.1), sans session, avec `X-Strata-App: <plugin>` ; le plugin doit
//! être dans les réglages (`apiApps`, « newsroom » par défaut). Le Core retire les `X-Strata-*`
//! venus d'un navigateur : une page ne peut pas se faire passer pour un plugin. Une personne de
//! la régie avec les droits des invitations y a accès aussi (essais).
use axum::{
    extract::{ConnectInfo, FromRequestParts, Path, Query, State},
    http::{request::Parts, Method, StatusCode},
    response::sse::{Event, KeepAlive, Sse},
    routing::{get, post},
    Json, Router,
};
use futures_util::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashMap, convert::Infallible, net::SocketAddr, sync::Arc, time::Duration};

use crate::{
    blocking,
    invites::{self, Req},
    user::User,
    App,
};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/ext/invites", get(list).post(create))
        .route("/api/ext/invites/{id}", get(one).patch(patch))
        .route("/api/ext/invites/{id}/send", post(send))
        .route("/api/ext/invites/{id}/revoke", post(revoke))
        .route("/api/ext/events", get(events))
}

/// Qui appelle : un plugin (son id) ou une personne de la régie.
pub struct Caller(pub String);

impl FromRequestParts<Arc<App>> for Caller {
    type Rejection = (StatusCode, String);

    async fn from_request_parts(
        parts: &mut Parts,
        app: &Arc<App>,
    ) -> Result<Self, Self::Rejection> {
        let h = &parts.headers;
        if h.get("x-strata-user-id").is_none() {
            let local = parts
                .extensions
                .get::<ConnectInfo<SocketAddr>>()
                .is_some_and(|c| c.0.ip().is_loopback());
            let plugin = h
                .get("x-strata-app")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            if local && !plugin.is_empty() {
                let s = app.settings();
                if s.api_apps.split(',').map(str::trim).any(|a| a == plugin) {
                    return Ok(Caller(plugin.to_string()));
                }
                return Err((
                    StatusCode::FORBIDDEN,
                    format!("plugin {plugin} not allowed"),
                ));
            }
        }
        let u = User::from_request_parts(parts, app).await?;
        // Modifier et révoquer ont leur droit, comme dans la page.
        let edits = parts.method == Method::PATCH || parts.uri.path().ends_with("/revoke");
        let right = if edits {
            "call.invite.edit"
        } else {
            "call.invite"
        };
        if crate::can(&u, right) {
            Ok(Caller(u.display))
        } else {
            Err((StatusCode::FORBIDDEN, "forbidden".into()))
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Filter {
    show: String,
    ext: String,
    /// Avec les invitations révoquées et expirées.
    all: bool,
}

fn views(app: &App, f: &Filter) -> Vec<Value> {
    let list = app.hub.invites.lock().unwrap().clone();
    list.iter()
        .filter(|i| f.show.is_empty() || i.show == f.show)
        .filter(|i| f.ext.is_empty() || i.ext == f.ext)
        .map(|i| invites::view(app, i, true))
        .filter(|v| f.all || !matches!(v["state"].as_str(), Some("revoked" | "expired")))
        .collect()
}

async fn list(State(app): State<Arc<App>>, _c: Caller, Query(f): Query<Filter>) -> Json<Value> {
    Json(json!({ "invites": views(&app, &f), "now": crate::model::now_ms() }))
}

fn found(app: &App, id: &str) -> Result<Value, (StatusCode, String)> {
    let i = app
        .hub
        .invites
        .lock()
        .unwrap()
        .iter()
        .find(|i| i.id == id)
        .cloned();
    i.map(|i| invites::view(app, &i, true))
        .ok_or((StatusCode::NOT_FOUND, "no such invitation".into()))
}

async fn one(
    State(app): State<Arc<App>>,
    _c: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    Ok(Json(found(&app, &id)?))
}

async fn create(
    State(app): State<Arc<App>>,
    c: Caller,
    Json(r): Json<Req>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let i = invites::create(&app, &r, &c.0)?;
    Ok(Json(invites::view(&app, &i, true)))
}

async fn patch(
    State(app): State<Arc<App>>,
    _c: Caller,
    Path(id): Path<String>,
    Json(r): Json<Req>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let i = invites::patch(&app, &id, &r)?;
    Ok(Json(invites::view(&app, &i, true)))
}

/// Renvoyer l'e-mail maintenant.
async fn send(
    State(app): State<Arc<App>>,
    _c: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    let a = app.clone();
    let i = id.clone();
    blocking(move || invites::mail(&a, &i))
        .await?
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(found(&app, &id)?))
}

async fn revoke(
    State(app): State<Arc<App>>,
    _c: Caller,
    Path(id): Path<String>,
) -> Result<Json<Value>, (StatusCode, String)> {
    invites::revoke(&app, &id)?;
    Ok(Json(found(&app, &id)?))
}

/// Les changements d'état en direct (Server-Sent Events) : d'abord toutes les invitations
/// (`full`), puis à chaque changement celles qui ont changé et celles qui sont parties.
async fn events(
    State(app): State<Arc<App>>,
    _c: Caller,
    Query(f): Query<Filter>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let f = Filter { all: true, ..f };
    let w = app.hub.watch();
    let st = futures_util::stream::unfold(
        (app, w, HashMap::<String, String>::new(), true, f),
        |(app, mut w, last, first, f)| async move {
            loop {
                if !first {
                    let _ = tokio::time::timeout(Duration::from_secs(5), w.changed()).await;
                }
                let now: HashMap<String, Value> = views(&app, &f)
                    .into_iter()
                    .map(|v| (v["id"].as_str().unwrap_or_default().to_string(), v))
                    .collect();
                let changed: Vec<&Value> = now
                    .iter()
                    .filter(|(id, v)| last.get(*id) != Some(&v.to_string()))
                    .map(|(_, v)| v)
                    .collect();
                let removed: Vec<&String> =
                    last.keys().filter(|id| !now.contains_key(*id)).collect();
                if first || !changed.is_empty() || !removed.is_empty() {
                    let data = json!({ "full": first, "changed": changed, "removed": removed, "now": crate::model::now_ms() });
                    let ev = Event::default().event("invites").data(data.to_string());
                    let last = now
                        .iter()
                        .map(|(k, v)| (k.clone(), v.to_string()))
                        .collect();
                    return Some((Ok(ev), (app, w, last, false, f)));
                }
            }
        },
    );
    Sse::new(st).keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
}
