//! L'API de la régie : placer, raccrocher, le format et le gain d'un canal, l'équipement de
//! l'invité, les invitations (e-mail, lien, QR code), l'Off (enregistrer, les enregistrements),
//! les images (ce qui arrive, le retour), le tally local.
use axum::{
    body::Body,
    extract::{Path, Request, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

use crate::{
    blocking, can,
    hands::Hand,
    model::{self, now_ms, Fmt, Invite, Kind, Tally, CHANNELS, GAIN_MAX, GAIN_MIN},
    user::User,
    ApiResult, App,
};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/api/state", get(state))
        .route("/api/place", post(place))
        .route("/api/guests/{id}/hang", post(hang_guest))
        .route("/api/channels/{n}", post(channel))
        .route("/api/channels/{n}/hang", post(hang))
        .route("/api/channels/{n}/hand", post(take_hand))
        .route("/api/channels/{n}/preview", get(preview))
        .route("/api/channels/{n}/return", get(return_preview))
        .route("/api/sources", get(sources))
        .route("/api/sources/{input}", post(set_source))
        .route("/api/guests/{id}/snap", get(snap))
        .route("/api/guests/{id}/eq", post(equipment))
        .route("/api/guests/{id}/device", post(device))
        .route("/api/invites", post(invite))
        .route("/api/invites/{id}", delete(uninvite).patch(reinvite))
        .route("/api/invites/{id}/revoke", post(revoke))
        .route("/api/connections", get(connections))
        .route("/api/invites/{id}/link", get(link))
        .route("/api/invites/{id}/send", post(resend))
        .route("/api/invites/{id}/qr.svg", get(qr))
        .route("/api/off/rec", post(rec))
        .route("/api/recordings/{id}", delete(unrecord))
        .route("/api/recordings/{id}/file", get(rec_file))
        .route("/api/recordings/{id}/send", post(rec_send))
        .route("/api/tally", post(tally))
}

fn bad(s: &str) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, s.to_string())
}

fn forbid(u: &User, right: &str) -> ApiResult<()> {
    if can(u, right) {
        return Ok(());
    }
    let what = match right {
        "call.access" => "Accès",
        "call.place" => "Placer un invité sur un canal",
        "call.hang" => "Raccrocher",
        "call.device" => "Couper la caméra et le micro",
        "call.equipment" => "Régler l'équipement de l'invité",
        "call.return" => "Choisir le retour",
        "call.talk" => "Parler aux invités",
        "call.invite" => "Créer et envoyer une invitation",
        "call.invite.edit" => "Modifier et révoquer une invitation",
        "call.contacts" => "Voir les connexions des invités",
        "call.off" => "Enregistrer en off",
        "call.off.listen" => "Écouter, télécharger et envoyer un off",
        "call.off.delete" => "Supprimer un off",
        r => r,
    };
    Err((
        StatusCode::FORBIDDEN,
        format!("Droit manquant : {what} (Réglages › Call › Droits)"),
    ))
}

/// Le lien d'une invitation : pour qui l'envoie, et pour qui la modifie.
fn see_link(u: &User) -> ApiResult<()> {
    if can(u, "call.invite.edit") {
        return Ok(());
    }
    forbid(u, "call.invite")
}

const NO_CHANNEL: &str = "Ce poste n'a pas accès à ce canal";

fn no(m: &str) -> ApiResult<()> {
    Err((StatusCode::FORBIDDEN, m.into()))
}

/// Ce canal est-il montré à son poste (Core › Postes) ?
fn see(u: &User, n: u8) -> ApiResult<()> {
    if u.sees(&n.to_string()) {
        return Ok(());
    }
    no(NO_CHANNEL)
}

/// Une commande d'antenne sur ce canal : son poste y a droit, et la main (libre, il la prend).
fn on_air(app: &App, u: &User, n: u8) -> ApiResult<()> {
    if !u.drives(&n.to_string()) {
        return no(NO_CHANNEL);
    }
    match app.hands.claim(n, Hand::of(u)) {
        Ok(()) => Ok(()),
        Err(h) => Err((StatusCode::CONFLICT, format!("Main : {}", h.name))),
    }
}

/// Ce qui prépare les invités (l'attente, les invitations) : un canal au moins à son poste.
fn prepare(u: &User) -> ApiResult<()> {
    if u.prepares(None) {
        return Ok(());
    }
    no("Ce poste ne prépare aucun canal")
}

/// Les réglages d'un canal : occupé, c'est de l'antenne ; libre, de la préparation aussi.
fn settle(app: &App, u: &User, n: u8) -> ApiResult<()> {
    if app.hub.board.lock().unwrap().on(n).is_some() {
        return on_air(app, u, n);
    }
    see(u, n)
}

/// Les commandes d'un invité : sur un canal, celles de ce canal ; en attente, la préparation (ou
/// l'antenne d'un canal, pour qui va le placer).
fn reach_guest(app: &App, u: &User, id: &str) -> ApiResult<()> {
    let n = app.hub.board.lock().unwrap().channel_of(id);
    match n {
        Some(n) if n > 0 => on_air(app, u, n),
        _ if u.outputs.as_ref().is_none_or(|l| !l.is_empty()) => Ok(()),
        _ => prepare(u),
    }
}

/// « Prendre la main » sur un canal : rien ne change à l'antenne.
async fn take_hand(
    State(app): State<Arc<App>>,
    me: User,
    Path(n): Path<u8>,
) -> ApiResult<Json<Value>> {
    let any = [
        "call.place",
        "call.hang",
        "call.device",
        "call.equipment",
        "call.return",
    ];
    if !any.iter().any(|r| can(&me, r)) {
        forbid(&me, "call.place")?;
    }
    channel_no(n)?;
    if !me.drives(&n.to_string()) {
        no(NO_CHANNEL)?;
    }
    if let Some(who) = Hand::of(&me) {
        let name = who.name.clone();
        if let Some(old) = app.hands.take(n, who) {
            tracing::info!("channel {n}: {name} takes over from {}", old.name);
        }
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

/// L'état complet que voit la régie.
pub fn snapshot(app: &App) -> Value {
    let s = app.settings();
    let b = app.hub.board.lock().unwrap().clone();
    let (sources, sources_err) = if app.demo.is_some() {
        (Vec::new(), None)
    } else {
        app.core.sources_checked()
    };
    let flows = if app.demo.is_some() {
        Vec::new()
    } else {
        app.core.audio_flows()
    };
    let src_label = |k: &str| {
        sources.iter().find(|x| x.key == k).map(|x| {
            if x.label.is_empty() {
                x.key.clone()
            } else {
                x.label.clone()
            }
        })
    };
    let flow_label = |k: &str| {
        flows
            .iter()
            .find(|f| f.name == k)
            .map(|f| f.label.clone())
            .or_else(|| {
                sources
                    .iter()
                    .find(|x| x.audio.iter().any(|a| a == k))
                    .map(|x| {
                        if x.label.is_empty() {
                            x.key.clone()
                        } else {
                            x.label.clone()
                        }
                    })
            })
    };
    let snaps: Vec<String> = app.hub.snaps.lock().unwrap().keys().cloned().collect();
    let gview = |g: &model::Guest| {
        let mut v = serde_json::to_value(g).unwrap_or_default();
        v["snap"] = json!(snaps.contains(&g.id) || app.demo.is_some());
        v
    };
    let channels: Vec<Value> = (1..=CHANNELS as u8)
        .map(|n| {
            let c = &b.channels[n as usize - 1];
            let cfg = s.channel(n);
            // Ce que ses entrées prennent : la clé de la source (vide : aucune) et son nom.
            let (ret_key, sound_key, mx_key) = match &app.demo {
                Some(d) => (
                    d.source(&n.to_string()),
                    d.source(&format!("a{n}")),
                    d.source(crate::strata::MATRIX),
                ),
                None => (
                    cfg.ret_video.clone(),
                    crate::engine::sound_source(&sources, &cfg.ret_audio),
                    crate::engine::sound_source(&sources, &s.matrix_in),
                ),
            };
            let name = |k: &str| {
                src_label(k)
                    .or_else(|| flow_label(k))
                    .unwrap_or_else(|| k.to_string())
            };
            let ret = (!ret_key.is_empty()).then(|| name(&ret_key));
            let ret_audio = (!sound_key.is_empty()).then(|| name(&sound_key));
            // La source de l'entrée « Matrice » (vide : aucune) ; rien en mode Intégré.
            let mx = (!s.builtin()).then(|| name(&mx_key));
            let on = b.on(n).is_some();
            json!({
                "n": n,
                "guest": b.on(n).map(gview),
                "fmt": c.fmt, "gain": c.gain, "mute": c.mute, "tally": c.tally,
                "output": crate::outputs::label(app, n),
                "ret": ret, "retAudio": ret_audio, "mx": mx,
                "retKey": ret_key, "soundKey": sound_key, "mxKey": mx_key,
                "hand": app.hands.on(n),
                "awaited": b.awaited(n).map(|g| g.name.clone()),
                "live": app.demo.is_some() || app.media.feed(n).is_some_and(|f| f.live()),
                "retLive": if app.demo.is_some() || !on { ret.is_some() } else { app.media.return_live(n) },
                "issues": b.on(n).map(|g| issues(app, n, g, &sources, sources_err.as_deref())).unwrap_or_default(),
                "fluidity": app.fluidity.view(n),
            })
        })
        .collect();
    let waiting: Vec<Value> = b
        .waiting
        .iter()
        .filter_map(|w| b.guests.get(w))
        .map(gview)
        .collect();
    let offs: Vec<Value> = b
        .guests
        .values()
        .filter(|g| g.kind == Kind::Off)
        .map(gview)
        .collect();
    let (cur, joined, rec) = {
        let st = app.off.st.lock().unwrap();
        (
            st.guest.clone(),
            st.jpeer.is_some(),
            st.rec
                .as_ref()
                .map(|r| json!({"since": r.started, "mixed": r.mixed})),
        )
    };
    let rec = match &app.demo {
        Some(d) => d
            .recording()
            .map(|(since, mixed)| json!({"since": since, "mixed": mixed})),
        None => rec,
    };
    let invites: Vec<Value> = {
        let list = app.hub.invites.lock().unwrap().clone();
        let mut v: Vec<&Invite> = list.iter().collect();
        v.sort_by_key(|i| std::cmp::Reverse((i.air.unwrap_or(i.opens), i.created)));
        v.into_iter()
            .map(|i| crate::invites::view(app, i, false))
            .collect()
    };
    json!({
        "t": "state",
        "mode": s.intercom,
        "demo": app.demo.is_some(),
        "mail": !s.smtp_host.is_empty() || app.demo.is_some(),
        "linkHours": s.link_hours,
        "openDefault": s.open_default,
        "closeDefault": s.close_default,
        "access": crate::public::access(app),
        "public": crate::public::describe(app).into_iter().map(|(w, e)| json!({"what": w, "error": e})).collect::<Vec<_>>(),
        "channels": channels,
        "waiting": waiting,
        "off": { "guests": offs, "current": cur, "joined": joined, "rec": rec },
        "invites": invites,
        "recordings": *app.hub.recordings.lock().unwrap(),
        "now": now_ms(),
    })
}

/// Ce qui ne marche pas sur un canal occupé, en clair et dans l'ordre du trajet : la liaison
/// avec l'invité, son image, le retour, la sortie.
fn issues(
    app: &App,
    n: u8,
    g: &model::Guest,
    sources: &[crate::core::Source],
    sources_err: Option<&str>,
) -> Vec<String> {
    if app.demo.is_some() {
        return Vec::new();
    }
    let s = app.settings();
    let st = app.media.status(n);
    let secs = |t: Option<std::time::Instant>| t.map_or(0, |t| t.elapsed().as_secs());
    let mut out = Vec::new();
    let mxl = app.mxl();
    if g.away.is_some() {
        out.push("Reconnexion…".into());
    } else if !g.linked {
        if now_ms().saturating_sub(g.since.max(g.back)) > 15_000 {
            out.push(format!(
                "Pas de liaison média avec l'invité (UDP {}–{}, relais {})",
                s.udp_min, s.udp_max, s.turn_port
            ));
        } else {
            out.push("Liaison média en cours…".into());
        }
    } else if let Some(e) = &st.error {
        out.push(format!("Réception impossible : {e}"));
    } else if g.cam && !st.decoded && secs(st.since) >= 5 {
        let got = app
            .media
            .peer(&g.id)
            .map_or(0, |p| p.got[0].load(std::sync::atomic::Ordering::Relaxed));
        out.push(match (&st.decoder, got) {
            (Some(e), _) => format!("Image de l'invité non décodée : {e}"),
            (None, 0) => "Aucune image reçue de l'invité".into(),
            (None, _) => "Image de l'invité non décodée".into(),
        });
    }
    let cfg = s.channel(n);
    if !cfg.ret_video.is_empty() && g.linked {
        let found = sources.iter().find(|x| x.key == cfg.ret_video);
        if let Some(e) = &st.ret_error {
            out.push(format!("Retour : {e}"));
        } else if let (None, Some(e)) = (found, sources_err) {
            out.push(format!("Retour : sources du Core illisibles ({e})"));
        } else if found.is_none() {
            out.push(format!("Retour : source {} absente du Core", cfg.ret_video));
        } else if found.is_some_and(|x| x.video.is_none()) {
            out.push("Retour : la source n'a pas d'image".into());
        } else if mxl.is_none() {
            out.push("Retour : MXL indisponible".into());
        } else if secs(st.ret_since) >= 5 && !app.media.return_live(n) {
            let l = found.map(|x| x.label.clone()).unwrap_or_default();
            out.push(format!("Retour : pas d'image de « {l} »"));
        }
    }
    if mxl.is_none() {
        out.push("Sortie : MXL indisponible".into());
    } else if let Some(p) = crate::outputs::problem(app, n) {
        out.push(p);
    }
    out
}

async fn state(State(app): State<Arc<App>>, me: User) -> ApiResult<Json<Value>> {
    forbid(&me, "call.access")?;
    Ok(Json(snapshot(&app)))
}

#[derive(Deserialize)]
struct PlaceReq {
    guest: String,
    ch: u8,
}

async fn place(
    State(app): State<Arc<App>>,
    me: User,
    Json(r): Json<PlaceReq>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.place")?;
    let from = app.hub.board.lock().unwrap().channel_of(&r.guest);
    for n in [Some(r.ch), from].into_iter().flatten().filter(|n| *n > 0) {
        on_air(&app, &me, n)?;
    }
    let m = app
        .hub
        .board
        .lock()
        .unwrap()
        .place(&r.guest, r.ch)
        .map_err(bad)?;
    tracing::info!(
        "{} placed {} on {}",
        me.display,
        r.guest,
        if r.ch == 0 {
            "waiting".into()
        } else {
            format!("channel {}", r.ch)
        }
    );
    app.changed();
    app.save();
    Ok(Json(json!({ "channels": m.channels })))
}

#[derive(Deserialize)]
struct ChannelReq {
    fmt: Option<Fmt>,
    gain: Option<f32>,
    mute: Option<bool>,
}

fn channel_no(n: u8) -> ApiResult<usize> {
    if n == 0 || n as usize > CHANNELS {
        return Err((StatusCode::NOT_FOUND, "Ce canal n'existe pas".into()));
    }
    Ok(n as usize - 1)
}

async fn channel(
    State(app): State<Arc<App>>,
    me: User,
    Path(n): Path<u8>,
    Json(r): Json<ChannelReq>,
) -> ApiResult<Json<Value>> {
    // Couper le son, comme couper le micro ; le format et le gain, comme l'équipement.
    if r.mute.is_some() {
        forbid(&me, "call.device")?;
    }
    if r.fmt.is_some() || r.gain.is_some() {
        forbid(&me, "call.equipment")?;
    }
    let i = channel_no(n)?;
    settle(&app, &me, n)?;
    {
        let mut b = app.hub.board.lock().unwrap();
        let c = &mut b.channels[i];
        if let Some(f) = r.fmt {
            c.fmt = f;
        }
        if let Some(g) = r.gain {
            c.gain = g.clamp(GAIN_MIN, GAIN_MAX);
        }
        if let Some(m) = r.mute {
            c.mute = m;
        }
    }
    app.changed();
    app.save();
    Ok(Json(json!({ "ok": true })))
}

/// Raccroche un invité en attente (un absent garde sa place jusque-là).
async fn hang_guest(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.hang")?;
    if !app.hub.board.lock().unwrap().guests.contains_key(&id) {
        return Err((
            StatusCode::NOT_FOUND,
            "Cet invité n'est plus connecté".into(),
        ));
    }
    reach_guest(&app, &me, &id)?;
    crate::signal::hang_up(&app, &id);
    tracing::info!("{} hung up guest {id}", me.display);
    app.changed();
    Ok(Json(json!({ "guest": id })))
}

async fn hang(State(app): State<Arc<App>>, me: User, Path(n): Path<u8>) -> ApiResult<Json<Value>> {
    forbid(&me, "call.hang")?;
    channel_no(n)?;
    on_air(&app, &me, n)?;
    let id = app.hub.board.lock().unwrap().hang(n);
    if let Some(id) = &id {
        crate::signal::hang_up(&app, id);
        if let Some(d) = &app.demo {
            d.hung(id);
        }
        tracing::info!("{} hung up channel {n}", me.display);
    }
    app.changed();
    Ok(Json(json!({ "guest": id })))
}

fn jpeg(b: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        b,
    )
        .into_response()
}

fn svg(s: String) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        s,
    )
        .into_response()
}

async fn preview(State(app): State<Arc<App>>, me: User, Path(n): Path<u8>) -> ApiResult<Response> {
    forbid(&me, "call.access")?;
    channel_no(n)?;
    see(&me, n)?;
    if let Some(d) = &app.demo {
        let b = app.hub.board.lock().unwrap();
        let g = b.on(n).cloned();
        let fmt = b.channels[n as usize - 1].fmt;
        drop(b);
        return g
            .map(|g| svg(d.picture(&g.id, fmt, g.cam)))
            .ok_or((StatusCode::NOT_FOUND, "nothing".into()));
    }
    app.media
        .thumb(n)
        .map(jpeg)
        .ok_or((StatusCode::NOT_FOUND, "nothing".into()))
}

async fn return_preview(
    State(app): State<Arc<App>>,
    me: User,
    Path(n): Path<u8>,
) -> ApiResult<Response> {
    forbid(&me, "call.access")?;
    channel_no(n)?;
    see(&me, n)?;
    if let Some(d) = &app.demo {
        return Ok(svg(d.studio()));
    }
    app.media
        .return_thumb(n)
        .map(jpeg)
        .ok_or((StatusCode::NOT_FOUND, "nothing".into()))
}

/// Les sources que la régie peut donner à un retour ou à la matrice.
async fn sources(State(app): State<Arc<App>>, me: User) -> ApiResult<Json<crate::core::Choices>> {
    forbid(&me, "call.return")?;
    if let Some(d) = &app.demo {
        return Ok(Json(d.choices()));
    }
    crate::blocking(move || app.core.choices())
        .await?
        .map(Json)
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))
}

#[derive(Deserialize)]
struct SourceReq {
    #[serde(default)]
    source: String,
}

/// Donne sa source à une entrée de Call (`<n>` : l'image du retour, `a<n>` : son son, `mx` : la
/// matrice) : le lien du Routage du Core, fait par lui.
async fn set_source(
    State(app): State<Arc<App>>,
    me: User,
    Path(input): Path<String>,
    Json(r): Json<SourceReq>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.return")?;
    if !crate::strata::is_input(&input) {
        return Err((StatusCode::NOT_FOUND, "Cette entrée n'existe pas".into()));
    }
    if !me.takes(&input) {
        return Err((
            StatusCode::FORBIDDEN,
            "Ce poste n'a pas accès à cette entrée".into(),
        ));
    }
    // La matrice sert à tous les canaux ; un retour, au sien.
    match input.trim_start_matches('a').parse::<u8>() {
        Ok(n) => settle(&app, &me, n)?,
        Err(_) => (1..=CHANNELS as u8)
            .any(|n| me.sees(&n.to_string()))
            .then_some(())
            .map_or_else(|| no(NO_CHANNEL), Ok)?,
    }
    tracing::info!("{} gave {:?} to input {input}", me.display, r.source);
    if let Some(d) = &app.demo {
        d.link_input(&input, &r.source);
    } else {
        let a = app.clone();
        crate::blocking(move || a.core.link_input(&input, &r.source))
            .await?
            .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

async fn snap(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    forbid(&me, "call.access")?;
    if let Some(d) = &app.demo {
        return Ok(svg(d.picture(&id, Fmt::Wide, true)));
    }
    app.hub
        .snaps
        .lock()
        .unwrap()
        .get(&id)
        .cloned()
        .map(jpeg)
        .ok_or((StatusCode::NOT_FOUND, "nothing".into()))
}

async fn equipment(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
    Json(patch): Json<Value>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.equipment")?;
    reach_guest(&app, &me, &id)?;
    let eq = {
        let mut b = app.hub.board.lock().unwrap();
        let g = b.guests.get_mut(&id).ok_or((
            StatusCode::NOT_FOUND,
            "Cet invité n'est plus connecté".into(),
        ))?;
        let mut v = serde_json::to_value(&g.eq).unwrap_or_default();
        if let (Some(o), Some(p)) = (v.as_object_mut(), patch.as_object()) {
            for (k, x) in p {
                if o.contains_key(k) {
                    o.insert(k.clone(), x.clone());
                }
            }
        }
        let eq: model::Equipment = serde_json::from_value(v).map_err(|e| bad(&e.to_string()))?;
        if eq.quality != "720p" && eq.quality != "1080p" {
            return Err(bad("quality"));
        }
        g.eq = eq.clone();
        eq
    };
    app.hub.to_guest(&id, &json!({ "t": "eq", "eq": eq }));
    app.hub.bump();
    Ok(Json(json!({ "eq": eq })))
}

#[derive(Deserialize)]
struct DeviceReq {
    k: String,
    on: bool,
}

/// Couper la caméra ou le micro de l'invité : tout de suite. Les allumer : il doit accepter.
async fn device(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
    Json(r): Json<DeviceReq>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.device")?;
    if r.k != "cam" && r.k != "mic" {
        return Err(bad("k"));
    }
    reach_guest(&app, &me, &id)?;
    {
        let mut b = app.hub.board.lock().unwrap();
        let g = b.guests.get_mut(&id).ok_or((
            StatusCode::NOT_FOUND,
            "Cet invité n'est plus connecté".into(),
        ))?;
        if r.on {
            if !g.asking.contains(&r.k) {
                g.asking.push(r.k.clone());
            }
        } else {
            g.asking.retain(|a| a != &r.k);
            if r.k == "cam" {
                g.cam = false;
            } else {
                g.mic = false;
            }
        }
    }
    let msg = if r.on {
        json!({"t": "ask", "k": r.k})
    } else {
        json!({"t": "off", "k": r.k})
    };
    app.hub.to_guest(&id, &msg);
    if let Some(d) = &app.demo {
        d.device(&app, &id, &r.k, r.on);
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

async fn invite(
    State(app): State<Arc<App>>,
    me: User,
    Json(r): Json<crate::invites::Req>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.invite")?;
    prepare(&me)?;
    if r.kind == Some(Kind::Off) {
        forbid(&me, "call.off")?;
    }
    let i = crate::invites::create(&app, &r, &me.display)?;
    Ok(Json(crate::invites::view(&app, &i, true)))
}

async fn reinvite(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
    Json(r): Json<crate::invites::Req>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.invite.edit")?;
    // L'envoyer, ou choisir quand elle part, c'est l'envoyer.
    if r.send.is_some() {
        forbid(&me, "call.invite")?;
    }
    prepare(&me)?;
    let i = crate::invites::patch(&app, &id, &r)?;
    Ok(Json(crate::invites::view(&app, &i, true)))
}

async fn revoke(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.invite.edit")?;
    prepare(&me)?;
    crate::invites::revoke(&app, &id)?;
    Ok(Json(json!({ "ok": true })))
}

/// Supprimer de la liste (révoquée d'abord).
async fn uninvite(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.invite.edit")?;
    prepare(&me)?;
    let _ = crate::invites::revoke(&app, &id);
    app.hub.invites.lock().unwrap().retain(|i| i.id != id);
    app.save();
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

fn token_of(app: &App, id: &str) -> ApiResult<String> {
    app.hub
        .invites
        .lock()
        .unwrap()
        .iter()
        .find(|i| i.id == id)
        .map(|i| i.token.clone())
        .ok_or((StatusCode::NOT_FOUND, "no such invitation".into()))
}

async fn link(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    see_link(&me)?;
    let t = token_of(&app, &id)?;
    Ok(Json(json!({ "link": app.link(&t) })))
}

async fn resend(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.invite")?;
    prepare(&me)?;
    let a = app.clone();
    blocking(move || crate::invites::mail(&a, &id))
        .await?
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    Ok(Json(json!({ "ok": true })))
}

/// Le journal des connexions des invités.
async fn connections(State(app): State<Arc<App>>, me: User) -> ApiResult<Json<Value>> {
    forbid(&me, "call.contacts")?;
    Ok(Json(json!({ "entries": app.guard.entries() })))
}

/// Le QR code du lien (SVG).
pub fn qr_svg(text: &str) -> Option<String> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    Some(
        code.render::<qrcode::render::svg::Color>()
            .min_dimensions(160, 160)
            .quiet_zone(true)
            .build(),
    )
}

async fn qr(State(app): State<Arc<App>>, me: User, Path(id): Path<String>) -> ApiResult<Response> {
    see_link(&me)?;
    let t = token_of(&app, &id)?;
    let s = qr_svg(&app.link(&t)).ok_or((StatusCode::INTERNAL_SERVER_ERROR, "qr".into()))?;
    Ok(svg(s))
}

#[derive(Deserialize)]
struct RecReq {
    on: bool,
    #[serde(default)]
    mixed: bool,
}

async fn rec(
    State(app): State<Arc<App>>,
    me: User,
    Json(r): Json<RecReq>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.off")?;
    if let Some(d) = &app.demo {
        d.record(&app, r.on, r.mixed, &me.display);
        app.hub.bump();
        return Ok(Json(json!({ "ok": true })));
    }
    let a = app.clone();
    if r.on {
        blocking(move || a.off.start_recording(&a, r.mixed))
            .await?
            .map_err(|e| (StatusCode::CONFLICT, e))?;
    } else {
        blocking(move || a.off.stop_recording(&a)).await?;
    }
    app.changed();
    Ok(Json(json!({ "ok": true })))
}

async fn unrecord(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.off.delete")?;
    let gone = {
        let mut l = app.hub.recordings.lock().unwrap();
        let pos = l
            .iter()
            .position(|r| r.id == id)
            .ok_or((StatusCode::NOT_FOUND, "no such recording".into()))?;
        l.remove(pos)
    };
    let _ = std::fs::remove_file(&gone.file);
    app.save();
    app.hub.bump();
    Ok(Json(json!({ "ok": true })))
}

async fn rec_file(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    forbid(&me, "call.off.listen")?;
    let file = app
        .hub
        .recordings
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.id == id)
        .map(|r| r.file.clone());
    let file = file.ok_or((StatusCode::NOT_FOUND, "no such recording".into()))?;
    let res = tower_http::services::ServeFile::new(file)
        .oneshot(req)
        .await
        .unwrap_or_else(|e| match e {});
    Ok(res.map(Body::new))
}

async fn rec_send(
    State(app): State<Arc<App>>,
    me: User,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    forbid(&me, "call.off.listen")?;
    let s = app.settings();
    let r = app
        .hub
        .recordings
        .lock()
        .unwrap()
        .iter()
        .find(|r| r.id == id)
        .cloned();
    let r = r.ok_or((StatusCode::NOT_FOUND, "no such recording".into()))?;
    if app.demo.is_some() {
        set_send(&app, &id, Some("done"), None);
        return Ok(Json(json!({ "ok": true })));
    }
    if s.send_server.is_empty() {
        return Err((StatusCode::CONFLICT, "no storage server".into()));
    }
    let name = std::path::Path::new(&r.file)
        .file_name()
        .map(|x| x.to_string_lossy().to_string())
        .unwrap_or_default();
    let (a, srv, dir, file) = (
        app.clone(),
        s.send_server.clone(),
        s.send_dir.clone(),
        r.file.clone(),
    );
    let sid = blocking(move || a.core.send_file(&srv, &file, &dir, &name))
        .await?
        .map_err(|e| (StatusCode::BAD_GATEWAY, e))?;
    set_send(&app, &id, Some("queued"), Some(sid.clone()));
    // Suivi de l'envoi.
    let a = app.clone();
    tokio::spawn(async move {
        for _ in 0..3600 {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            let (b, s2) = (a.clone(), sid.clone());
            let Ok(Ok(v)) = blocking(move || b.core.send_state(&s2)).await else {
                continue;
            };
            let st = v["state"].as_str().unwrap_or("queued").to_string();
            set_send(&a, &id, Some(&st), None);
            if st == "done" || st == "error" {
                break;
            }
        }
    });
    Ok(Json(json!({ "ok": true })))
}

fn set_send(app: &App, id: &str, st: Option<&str>, sid: Option<String>) {
    {
        let mut l = app.hub.recordings.lock().unwrap();
        if let Some(r) = l.iter_mut().find(|r| r.id == id) {
            if r.send.as_deref() == st && sid.is_none() {
                return;
            }
            r.send = st.map(str::to_string);
            if sid.is_some() {
                r.send_id = sid;
            }
        }
    }
    app.save();
    app.hub.bump();
}

#[derive(Deserialize)]
struct TallyReq {
    channel: Option<u8>,
    index: Option<u32>,
    tally: Tally,
}

/// Le tally d'un canal, depuis la machine (un automate, une autre appli) : par canal ou par index
/// TSL.
async fn tally(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(r): Json<TallyReq>,
) -> ApiResult<Json<Value>> {
    if let Some(u) = User::from_headers(&headers) {
        forbid(&u, "call.place")?;
    }
    let changed = match (r.channel, r.index) {
        (Some(n), _) => {
            let i = channel_no(n)?;
            let mut b = app.hub.board.lock().unwrap();
            let c = b.channels[i].tally != r.tally;
            b.channels[i].tally = r.tally;
            c
        }
        (None, Some(x)) => crate::tally::apply(&app, &[(x, r.tally)]),
        _ => return Err(bad("channel or index")),
    };
    if changed {
        app.changed();
    }
    Ok(Json(json!({ "ok": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emails_and_qr() {
        assert!(
            crate::invites::valid_email("a@b.fr")
                && !crate::invites::valid_email("a@b")
                && !crate::invites::valid_email("@b.fr")
                && !crate::invites::valid_email("a b@c.fr")
        );
        let s = qr_svg("https://call.exemple.fr/j/abc").unwrap();
        assert!(s.starts_with("<?xml") || s.contains("<svg"));
    }
    /// Chaque droit de la fiche est vérifié ici ou au temps réel, et aucun autre.
    #[test]
    fn the_rights_of_the_manifest() {
        let ids: Vec<&str> = include_str!("../strata-app.toml")
            .split("[[rights]]")
            .skip(1)
            .filter_map(|b| b.split("id = \"").nth(1)?.split('"').next())
            .collect();
        let code = [
            include_str!("api.rs"),
            include_str!("signal.rs"),
            include_str!("ext.rs"),
        ]
        .map(|f| f.split("mod tests {").next().unwrap());
        for id in &ids {
            assert!(
                code.iter().any(|c| c.contains(&format!("\"{id}\""))),
                "{id}"
            );
            let u = User {
                rights: Some(vec![]),
                ..User::default()
            };
            let said = forbid(&u, id).unwrap_err().1;
            assert!(!said.contains(id), "{id} has no name");
        }
        for c in code {
            for used in c.split("\"call.").skip(1) {
                let used = format!("call.{}", used.split('"').next().unwrap());
                assert!(ids.contains(&used.as_str()), "{used}");
            }
        }
    }
}
