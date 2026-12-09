//! La signalisation, par WebSocket.
//!
//! - **Invité** (`/j/api/ws?t=<jeton>`, sans compte : chemin public du Core) : le jeton doit
//!   valoir (connu, pas expiré) et n'avoir aucune autre session ouverte. Il dit ses tests, ses
//!   mesures, ses appareils ; le serveur lui propose le lien WebRTC, lui dit où il est (file,
//!   canal, Off), son tally, quand la régie lui parle, et lui transmet les demandes de la régie
//!   (équipement, caméra et micro).
//! - **Régie** (`/api/ws`, derrière le Core) : l'état à chaque changement, les niveaux 10 fois par
//!   seconde ; l'intercom intégré (PCM 16 bits 48 kHz dans les deux sens) ; le lien WebRTC du
//!   journaliste en Off.
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, Query, State,
    },
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::sync::mpsc;

use crate::{
    can,
    hub::{Link, Op, Out},
    model::{self, find_token, now_ms, Check, Guest, Kind, Tally},
    rtc::{self, Event, Peer, Profile},
    user::User,
    App,
};

/// Sur l'écouteur interne : la régie seulement (celle de l'invité est du côté public).
pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/api/ws", get(regie_ws))
}

static SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Deserialize)]
pub struct Tq {
    #[serde(default)]
    t: String,
}

/// L'appareil d'après le navigateur : son nom court, et si c'est un téléphone.
pub fn device_of(ua: &str) -> (String, bool) {
    let u = ua.to_lowercase();
    if u.contains("iphone") {
        ("iPhone".into(), true)
    } else if u.contains("ipad") {
        ("iPad".into(), true)
    } else if u.contains("android") {
        ("Android".into(), u.contains("mobile"))
    } else if u.contains("macintosh") || u.contains("mac os") {
        ("Mac".into(), false)
    } else {
        ("PC".into(), false)
    }
}

/// Le réseau d'un lien : un invité écoute sur l'interface publique (et s'annonce à l'adresse
/// publique), le journaliste de l'Off sur toutes.
pub fn net(app: &App, guest: bool) -> rtc::Net {
    let s = app.settings();
    if guest {
        let ip = crate::public::local_ip(&s);
        rtc::Net {
            bind: Some(ip),
            public_ip: s.public_ip.clone(),
            port: rtc::free_port(ip, s.udp_min, s.udp_max, s.ice_tcp),
            tcp: s.ice_tcp,
        }
    } else {
        let any = std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED);
        rtc::Net {
            bind: None,
            public_ip: String::new(),
            port: rtc::free_port(any, s.udp_min, s.udp_max, false),
            tcp: false,
        }
    }
}

pub async fn guest_ws(
    State(app): State<Arc<App>>,
    ConnectInfo(from): ConnectInfo<std::net::SocketAddr>,
    Query(q): Query<Tq>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Response {
    let ua = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let ip = crate::public::client_ip(&headers, from.ip());
    ws.max_message_size(1 << 20)
        .on_upgrade(move |s| guest_session(app, q.t, ua, ip, s))
}

async fn send(sink: &mut futures_util::stream::SplitSink<WebSocket, Message>, v: Value) -> bool {
    sink.send(Message::Text(v.to_string().into())).await.is_ok()
}

/// Ce que l'invité doit savoir de sa place (envoyé quand cela change).
fn view(app: &App, g: &Guest) -> Value {
    let b = app.hub.board.lock().unwrap();
    let (talking, ch) = (app.hub.audio().1, b.channel_of(&g.id));
    let (place, fmt, tally, talk) = match ch {
        Some(n) => {
            let c = &b.channels[n as usize - 1];
            ("ch", c.fmt, c.tally, talking[n as usize - 1])
        }
        None => (
            if g.kind == Kind::Off { "off" } else { "wait" },
            g.fmt,
            Tally::Off,
            false,
        ),
    };
    drop(b);
    let (rec, joined) = {
        let st = app.off.st.lock().unwrap();
        let mine = st.guest.as_deref() == Some(g.id.as_str());
        (mine && st.rec.is_some(), mine && st.jpeer.is_some())
    };
    json!({
        "t": "view", "place": place, "ch": ch, "fmt": fmt, "tally": tally, "talk": talk,
        "rec": rec, "joined": joined, "ret": ch.is_some_and(|n| app.media.return_live(n)) || joined,
        "asking": g.asking,
    })
}

/// Chaque invité reçoit sa place, son tally, l'intercom, quand cela change.
pub fn notify_guests(app: &App) {
    let guests: Vec<Guest> = app
        .hub
        .board
        .lock()
        .unwrap()
        .guests
        .values()
        .cloned()
        .collect();
    for g in guests {
        let v = view(app, &g).to_string();
        let mut links = app.hub.links.lock().unwrap();
        if let Some(l) = links.get_mut(&g.id) {
            if l.last != v {
                l.last = v.clone();
                let _ = l.tx.send(Out::Text(v));
            }
        }
    }
}

fn with_guest(app: &App, id: &str, f: impl FnOnce(&mut Guest)) {
    if let Some(g) = app.hub.board.lock().unwrap().guests.get_mut(id) {
        f(g);
    }
}

async fn guest_session(
    app: Arc<App>,
    token: String,
    ua: String,
    ip: std::net::IpAddr,
    socket: WebSocket,
) {
    let (mut sink, mut stream) = socket.split();
    if app.guard.blocked(ip) {
        app.guard.record(ip, "", "", "blocked");
        let _ = send(&mut sink, json!({ "t": "end", "why": "limited" })).await;
        return;
    }
    let inv = {
        let list = app.hub.invites.lock().unwrap();
        match find_token(&list, &token, now_ms()) {
            Ok(i) => Ok(i.clone()),
            Err(why) => Err((
                why,
                list.iter().find(|i| model::same(&i.token, &token)).cloned(),
            )),
        }
    };
    let inv = match inv {
        Ok(i) => i,
        Err((why, known)) => {
            let (id, name, opens) = known.map(|i| (i.id, i.name, i.opens)).unwrap_or_default();
            let result = match why {
                "unknown" => {
                    if app.guard.fail(ip) {
                        app.guard.record(ip, "", "", "blocked");
                    }
                    "refused"
                }
                w => w,
            };
            app.guard.record(ip, &id, &name, result);
            let _ = send(
                &mut sink,
                json!({ "t": "end", "why": why, "opens": (why == "early").then_some(opens) }),
            )
            .await;
            return;
        }
    };
    let session = SESSION.fetch_add(1, Ordering::Relaxed);
    let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
    let taken = {
        let mut links = app.hub.links.lock().unwrap();
        let taken = links.contains_key(&inv.id);
        if !taken {
            links.insert(
                inv.id.clone(),
                Link {
                    session,
                    tx,
                    last: String::new(),
                },
            );
        }
        taken
    };
    if taken {
        app.guard.record(ip, &inv.id, &inv.name, "taken");
        let _ = send(&mut sink, json!({ "t": "end", "why": "taken" })).await;
        return;
    }
    app.guard.record(ip, &inv.id, &inv.name, "accepted");
    {
        let mut list = app.hub.invites.lock().unwrap();
        if let Some(i) = list.iter_mut().find(|i| i.id == inv.id) {
            i.seen.get_or_insert(now_ms());
        }
    }
    let (device, phone) = device_of(&ua);
    let s = app.settings();
    let eq = model::Equipment {
        quality: s.max_quality.clone(),
        ..model::Equipment::default()
    };
    app.hub.board.lock().unwrap().join(Guest {
        id: inv.id.clone(),
        name: inv.name.clone(),
        kind: inv.kind,
        show: inv.show.clone(),
        device,
        phone,
        since: now_ms(),
        auto: (inv.target > 0).then_some(inv.target),
        fmt: inv.fmt,
        eq,
        ..Guest::default()
    });
    // Le relais : des identifiants pour 12 h, liés à cette invitation.
    let (tu, tp) = crate::turn::credentials(&app.turn_secret, &inv.id, now_ms() / 1000 + 12 * 3600);
    let welcome = json!({
        "t": "welcome", "name": inv.name, "show": inv.show, "air": inv.air, "kind": inv.kind,
        "fmt": inv.fmt, "ice": s.ice_servers(&crate::public::host(&s), &tu, &tp, app.public_https.lock().unwrap().map(|h| h.0)), "quality": s.max_quality, "phone": phone,
        "demo": app.demo.is_some(),
    });
    let ok = send(&mut sink, welcome).await;
    tracing::info!(
        "guest {} connected ({})",
        inv.name,
        if phone { "phone" } else { "computer" }
    );
    app.changed();
    let (etx, mut erx) = mpsc::unbounded_channel::<Event>();
    let mut peer: Option<Arc<Peer>> = None;
    let mut check = tokio::time::interval(Duration::from_secs(15));
    let mut end = if ok { None } else { Some("closed") };
    while end.is_none() {
        tokio::select! {
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    match on_guest(&app, &inv.id, inv.kind, &v, &mut peer, &etx).await {
                        Ok(Some(reply)) => if !send(&mut sink, reply).await { end = Some("closed") },
                        Ok(None) => {}
                        Err(e) => { let _ = send(&mut sink, json!({"t": "error", "error": e})).await; }
                    }
                    if v["t"] == "bye" { end = Some("bye"); }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => end = Some("closed"),
                _ => {}
            },
            o = rx.recv() => match o {
                Some(Out::Text(s)) => if sink.send(Message::Text(s.into())).await.is_err() { end = Some("closed") },
                Some(Out::Close) | None => end = Some("hung up"),
            },
            Some(e) = erx.recv() => match e {
                Event::Ice(c) => if !send(&mut sink, json!({"t": "ice", "c": c})).await { end = Some("closed") },
                Event::State(st) => {
                    with_guest(&app, &inv.id, |g| g.linked = st == "connected");
                    app.changed();
                }
            },
            _ = check.tick() => {
                // L'heure de fermeture empêche d'entrer, pas de rester : un invité à l'antenne
                // n'est jamais coupé par l'horloge. Révoquée (ou supprimée), l'invitation le coupe.
                let kept = app.hub.invites.lock().unwrap().iter().any(|i| i.id == inv.id && i.revoked.is_none());
                if !kept {
                    let _ = send(&mut sink, json!({"t": "end", "why": "revoked"})).await;
                    end = Some("revoked");
                }
            }
        }
    }
    if end == Some("hung up") {
        let _ = send(&mut sink, json!({"t": "end", "why": "hang"})).await;
    }
    let _ = sink.close().await;
    // Parti : sa place se libère.
    {
        let mut links = app.hub.links.lock().unwrap();
        if links.get(&inv.id).is_some_and(|l| l.session == session) {
            links.remove(&inv.id);
        }
    }
    app.hub.board.lock().unwrap().remove(&inv.id);
    app.hub.snaps.lock().unwrap().remove(&inv.id);
    if let Some(p) = app.media.peers.lock().unwrap().remove(&inv.id) {
        tokio::spawn(async move { p.close().await });
    }
    {
        let mut st = app.off.st.lock().unwrap();
        if st.guest.as_deref() == Some(inv.id.as_str()) && st.jpeer.is_none() {
            st.guest = None;
        }
    }
    tracing::info!("guest {} left ({})", inv.name, end.unwrap_or(""));
    app.changed();
}

/// Un message de l'invité ; la réponse à lui renvoyer, s'il y en a une.
async fn on_guest(
    app: &Arc<App>,
    id: &str,
    kind: Kind,
    v: &Value,
    peer: &mut Option<Arc<Peer>>,
    etx: &mpsc::UnboundedSender<Event>,
) -> Result<Option<Value>, String> {
    let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
    match v["t"].as_str().unwrap_or_default() {
        // Sa caméra et son micro sont prêts : le serveur propose le lien.
        "rtc" => {
            if let Some(p) = peer.take() {
                p.close().await;
            }
            let profile = if kind == Kind::Off {
                Profile::Off
            } else {
                Profile::Direct
            };
            let p = Arc::new(rtc::peer(profile, &net(app, true), etx.clone()).await?);
            let sdp = p.offer().await?;
            app.media
                .peers
                .lock()
                .unwrap()
                .insert(id.to_string(), p.clone());
            *peer = Some(p);
            return Ok(Some(json!({ "t": "offer", "sdp": sdp })));
        }
        "answer" => {
            if let Some(p) = peer {
                p.answer(&s("sdp")).await?;
            }
        }
        "ice" => {
            if let Some(p) = peer {
                p.candidate(&v["c"]).await?;
            }
        }
        "check" => {
            let Some(c) = Check::parse(&s("v")) else {
                return Ok(None);
            };
            let k = s("k");
            let placed = {
                let mut b = app.hub.board.lock().unwrap();
                if let Some(g) = b.guests.get_mut(id) {
                    g.tests.set(&k, c);
                }
                b.tested(id)
            };
            if let Some(n) = placed {
                tracing::info!("guest {id} placed on channel {n} at the end of the test");
            }
            app.changed();
        }
        "stats" => {
            let st: model::NetStats = serde_json::from_value(v.clone()).unwrap_or_default();
            with_guest(app, id, |g| {
                g.stats = st;
                g.net = model::net_quality(st.kbps, st.rtt, st.loss);
            });
            app.hub.bump();
        }
        "orient" => {
            with_guest(app, id, |g| g.portrait = v["portrait"] == true);
            app.hub.bump();
        }
        "snap" => {
            use base64::Engine;
            let b = base64::engine::general_purpose::STANDARD
                .decode(s("jpg"))
                .map_err(|e| e.to_string())?;
            if b.len() < 300_000 && b.starts_with(&[0xFF, 0xD8]) {
                app.hub.snaps.lock().unwrap().insert(id.to_string(), b);
            }
        }
        "caps" => {
            let caps: model::Caps = serde_json::from_value(v["caps"].clone()).unwrap_or_default();
            with_guest(app, id, |g| g.caps = caps);
            app.hub.bump();
        }
        "state" => {
            with_guest(app, id, |g| {
                if let Some(c) = v["cam"].as_bool() {
                    g.cam = c;
                }
                if let Some(m) = v["mic"].as_bool() {
                    g.mic = m;
                }
                if let Ok(eq) = serde_json::from_value::<model::Equipment>(v["eq"].clone()) {
                    if v["eq"].is_object() {
                        g.eq = eq;
                    }
                }
            });
            app.hub.bump();
        }
        "consent" => {
            let k = s("k");
            let ok = v["ok"] == true;
            with_guest(app, id, |g| {
                g.asking.retain(|a| a != &k);
                if ok && k == "cam" {
                    g.cam = true;
                }
                if ok && k == "mic" {
                    g.mic = true;
                }
            });
            app.changed();
        }
        _ => {}
    }
    Ok(None)
}

async fn regie_ws(State(app): State<Arc<App>>, me: User, ws: WebSocketUpgrade) -> Response {
    if !app.access(&me) {
        return (StatusCode::FORBIDDEN, "no access").into_response();
    }
    ws.max_message_size(1 << 20)
        .on_upgrade(move |s| regie_session(app, me, s))
}

async fn regie_session(app: Arc<App>, me: User, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let session = SESSION.fetch_add(1, Ordering::Relaxed);
    let (ptx, mut prx) = mpsc::channel::<Vec<u8>>(64);
    let op = Op::new(&me.display, ptx);
    app.hub.add_op(op.clone());
    let mut watch = app.hub.watch();
    let (otx, mut orx) = mpsc::unbounded_channel::<String>();
    let (jetx, mut jerx) = mpsc::unbounded_channel::<Event>();
    let mut lv = tokio::time::interval(Duration::from_millis(100));
    let snap = crate::api::snapshot(&app);
    let mut alive = send(&mut sink, snap).await;
    while alive {
        tokio::select! {
            m = stream.next() => match m {
                Some(Ok(Message::Text(t))) => {
                    let Ok(v) = serde_json::from_str::<Value>(&t) else { continue };
                    on_regie(&app, &me, session, &op, &v, &otx, &jetx).await;
                }
                Some(Ok(Message::Binary(b))) => {
                    if can(&me, "call.talk") {
                        op.push_pcm(&b);
                    }
                }
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => alive = false,
                _ => {}
            },
            r = watch.changed() => {
                if r.is_err() { break; }
                tokio::time::sleep(Duration::from_millis(60)).await;
                watch.borrow_and_update();
                alive = send(&mut sink, crate::api::snapshot(&app)).await;
            },
            _ = lv.tick() => {
                let (levels, talking) = app.hub.audio();
                let lv = match &app.demo { Some(d) => d.levels(), None => levels.to_vec() };
                alive = send(&mut sink, json!({"t": "lv", "v": lv, "talk": talking})).await;
            },
            Some(b) = prx.recv() => alive = sink.send(Message::Binary(b.into())).await.is_ok(),
            Some(s) = orx.recv() => alive = sink.send(Message::Text(s.into())).await.is_ok(),
            Some(e) = jerx.recv() => match e {
                Event::Ice(c) => alive = send(&mut sink, json!({"t": "off-ice", "c": c})).await,
                Event::State(st) => { alive = send(&mut sink, json!({"t": "off-state", "state": st})).await; app.changed(); }
            },
        }
    }
    app.hub.remove_op(&op);
    leave_off(&app, Some(session)).await;
}

/// Le journaliste quitte l'entretien (ou sa régie se ferme).
async fn leave_off(app: &Arc<App>, session: Option<u64>) {
    let p = {
        let mut st = app.off.st.lock().unwrap();
        if session.is_some_and(|s| s != st.jsession) || st.jpeer.is_none() {
            return;
        }
        st.jtx = None;
        st.jpeer.take()
    };
    app.off.relink(app);
    if let Some(p) = p {
        p.close().await;
    }
    app.changed();
}

async fn on_regie(
    app: &Arc<App>,
    me: &User,
    session: u64,
    op: &Arc<Op>,
    v: &Value,
    otx: &mpsc::UnboundedSender<String>,
    jetx: &mpsc::UnboundedSender<Event>,
) {
    let set = |k: &str| -> BTreeSet<u8> {
        v[k].as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x.as_u64())
            .map(|x| x as u8)
            .collect()
    };
    match v["t"].as_str().unwrap_or_default() {
        "intercom" => {
            let talk = if can(me, "call.talk") {
                set("talk")
            } else {
                BTreeSet::new()
            };
            let before = op.talking();
            op.set(talk.clone(), set("listen"));
            if app.demo.is_some() && app.settings().builtin() {
                // En démo, pas de moteur du son : qui parle à qui suit les boutons.
                let ops = app.hub.ops();
                let talking: [bool; crate::model::CHANNELS] =
                    std::array::from_fn(|i| ops.iter().any(|o| o.talks_to(i as u8 + 1)));
                app.hub.set_audio(app.hub.audio().0, talking);
            }
            if before != talk {
                // La bulle « La régie vous parle » suit tout de suite.
                tokio::time::sleep(Duration::from_millis(30)).await;
                notify_guests(app);
            }
        }
        "off-join" => {
            if !can(me, "call.off") {
                let _ = otx.send(json!({"t": "off-error", "error": "forbidden"}).to_string());
                return;
            }
            let guest = v["guest"].as_str().map(str::to_string);
            let old = {
                let mut st = app.off.st.lock().unwrap();
                st.guest = guest;
                st.jtx = Some(otx.clone());
                st.juser = me.display.clone();
                st.jsession = session;
                st.jpeer.take()
            };
            app.off.relink(app);
            if let Some(o) = old {
                o.close().await;
            }
            match rtc::peer(Profile::Off, &net(app, false), jetx.clone()).await {
                Ok(p) => {
                    let p = Arc::new(p);
                    match p.offer().await {
                        Ok(sdp) => {
                            app.off.st.lock().unwrap().jpeer = Some(p);
                            let _ = otx
                                .send(json!({"t": "off-offer", "sdp": sdp, "ice": []}).to_string());
                        }
                        Err(e) => {
                            let _ = otx.send(json!({"t": "off-error", "error": e}).to_string());
                        }
                    }
                }
                Err(e) => {
                    let _ = otx.send(json!({"t": "off-error", "error": e}).to_string());
                }
            }
            app.changed();
        }
        "off-answer" => {
            let p = app.off.st.lock().unwrap().jpeer.clone();
            if let Some(p) = p {
                if let Err(e) = p.answer(v["sdp"].as_str().unwrap_or_default()).await {
                    let _ = otx.send(json!({"t": "off-error", "error": e}).to_string());
                }
            }
        }
        "off-ice" => {
            let p = app.off.st.lock().unwrap().jpeer.clone();
            if let Some(p) = p {
                let _ = p.candidate(&v["c"]).await;
            }
        }
        "off-leave" => leave_off(app, Some(session)).await,
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        assert_eq!(
            device_of("Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X)"),
            ("iPhone".into(), true)
        );
        assert_eq!(
            device_of("Mozilla/5.0 (Linux; Android 14; Pixel 8) Mobile"),
            ("Android".into(), true)
        );
        assert_eq!(
            device_of("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"),
            ("Mac".into(), false)
        );
        assert_eq!(
            device_of("Mozilla/5.0 (Windows NT 10.0; Win64; x64)"),
            ("PC".into(), false)
        );
    }
}
