//! Les invitations : créer, changer les heures, envoyer (tout de suite ou à l'heure prévue),
//! révoquer ; leur état. Partagé par la régie (`/api/invites`), l'API interne des plugins
//! (`/api/ext/invites`, Newsroom) et les objets MOS (`call:<id>`).
//!
//! Trois heures règlent une invitation : l'envoi de l'e-mail, l'ouverture du lien, sa fermeture.
//! Chacune se donne en millisecondes, ou par un préréglage calculé depuis l'heure d'antenne :
//! ouverture `now`, `60`, `30` (minutes avant) ; fermeture `60`, `120`, `240` (minutes après) ou
//! `eod` (fin de la journée) ; envoi `now` ou `none`.
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::{collections::HashSet, sync::Arc, time::Duration};

use crate::{
    config::Settings,
    model::{end_of_day, now_ms, short_id, token, Fmt, Invite, Kind, Place, CHANNELS},
    App,
};

pub type Err = (StatusCode, String);

fn bad(s: &str) -> Err {
    (StatusCode::BAD_REQUEST, s.to_string())
}

/// Une heure : un préréglage (« 60 », « eod », « now »…) ou des millisecondes.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(untagged)]
pub enum When {
    At(u64),
    Preset(String),
}

/// Ce qu'on donne pour créer ou changer une invitation (tout est facultatif pour changer).
#[derive(Deserialize, Default, Clone, Debug)]
#[serde(default, rename_all = "camelCase")]
pub struct Req {
    pub name: Option<String>,
    pub role: Option<String>,
    pub email: Option<String>,
    pub kind: Option<Kind>,
    pub show: Option<String>,
    /// L'heure d'antenne (ms) ; `null` pour l'enlever.
    #[serde(deserialize_with = "some_null")]
    pub air: Option<Option<u64>>,
    /// 0 : en attente ; 1 à 4 : le canal.
    pub target: Option<u8>,
    pub fmt: Option<Fmt>,
    pub send: Option<When>,
    pub opens: Option<When>,
    pub closes: Option<When>,
    pub ext: Option<String>,
}

fn some_null<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<u64>>, D::Error> {
    Ok(Some(Option::<u64>::deserialize(d)?))
}

pub fn valid_email(e: &str) -> bool {
    let e = e.trim();
    e.len() < 200
        && e.split_once('@')
            .is_some_and(|(a, d)| !a.is_empty() && d.contains('.') && !d.starts_with('.'))
        && !e.contains(char::is_whitespace)
}

const MIN: u64 = 60_000;
const MAX_SPAN: u64 = 31 * 24 * 60 * MIN;

/// L'ouverture : préréglage depuis l'heure d'antenne, ou une heure.
pub fn opens(w: &When, air: Option<u64>, now: u64) -> Result<u64, Err> {
    match w {
        When::At(t) => Ok(*t),
        When::Preset(p) => match p.as_str() {
            "now" => Ok(now),
            "60" | "30" => Ok(air
                .map(|a| a.saturating_sub(p.parse::<u64>().unwrap_or(60) * MIN))
                .unwrap_or(now)),
            _ => Err(bad("opens")),
        },
    }
}

/// La fermeture : préréglage depuis l'heure d'antenne (sans elle : `link_hours` après
/// l'ouverture), ou une heure.
pub fn closes(w: &When, air: Option<u64>, open: u64, s: &Settings) -> Result<u64, Err> {
    let base = air.unwrap_or(open);
    match w {
        When::At(t) => Ok(*t),
        When::Preset(p) => match p.as_str() {
            "60" | "120" | "240" if air.is_some() => {
                Ok(base + p.parse::<u64>().unwrap_or(60) * MIN)
            }
            "60" | "120" | "240" => Ok(open + s.link_hours as u64 * 60 * MIN),
            "eod" => Ok(end_of_day(base)),
            _ => Err(bad("closes")),
        },
    }
}

fn send_at(w: &When, now: u64) -> Result<Option<u64>, Err> {
    match w {
        When::At(t) => Ok(Some(*t)),
        When::Preset(p) if p == "now" => Ok(Some(now)),
        When::Preset(p) if p == "none" => Ok(None),
        _ => Err(bad("send")),
    }
}

fn text(v: &Option<String>, max: usize) -> Option<String> {
    v.as_ref().map(|x| x.trim().chars().take(max).collect())
}

/// Applique une demande à une invitation (neuve ou existante).
pub fn apply(i: &mut Invite, r: &Req, s: &Settings, now: u64, new: bool) -> Result<(), Err> {
    if let Some(n) = text(&r.name, 120) {
        if n.is_empty() {
            return Err(bad("name"));
        }
        i.name = n;
    }
    if new && i.name.is_empty() {
        return Err(bad("name"));
    }
    if let Some(x) = text(&r.role, 120) {
        i.role = x;
    }
    if let Some(e) = text(&r.email, 200) {
        if !e.is_empty() && !valid_email(&e) {
            return Err(bad("email"));
        }
        if e != i.email {
            i.mailed = None;
            i.mail_tries = 0;
            i.mail_error = None;
        }
        i.email = e;
    }
    if let Some(k) = r.kind {
        i.kind = k;
    }
    if let Some(x) = text(&r.show, 120) {
        i.show = x;
    }
    if let Some(a) = r.air {
        i.air = a;
    }
    if let Some(t) = r.target {
        if t as usize > CHANNELS {
            return Err(bad("target"));
        }
        i.target = t;
    }
    if i.kind == Kind::Off {
        i.target = 0;
    }
    if let Some(f) = r.fmt {
        i.fmt = f;
    }
    if let Some(x) = text(&r.ext, 200) {
        i.ext = x;
    }
    // Les heures : par défaut, celles des réglages.
    let open_w = r
        .opens
        .clone()
        .or_else(|| new.then(|| When::Preset(s.open_default.clone())));
    if let Some(w) = &open_w {
        i.opens = opens(w, i.air, now)?;
    }
    let close_w = r
        .closes
        .clone()
        .or_else(|| new.then(|| When::Preset(s.close_default.clone())));
    if let Some(w) = &close_w {
        i.closes = closes(w, i.air, i.opens, s)?;
    }
    let send_w = r.send.clone().or_else(|| {
        new.then(|| When::Preset(if i.email.is_empty() { "none" } else { "now" }.into()))
    });
    if let Some(w) = &send_w {
        i.send_at = send_at(w, now)?;
        i.mail_tries = 0;
        i.mail_error = None;
        if r.send.is_some() {
            i.mailed = None;
        }
    }
    if i.closes <= i.opens || i.closes.saturating_sub(i.opens) > MAX_SPAN {
        return Err(bad("closes"));
    }
    if new && i.closes <= now {
        return Err(bad("closes"));
    }
    if i.send_at.is_some() && i.email.is_empty() {
        i.send_at = None;
    }
    Ok(())
}

/// Une invitation neuve.
pub fn create(app: &Arc<App>, r: &Req, by: &str) -> Result<Invite, Err> {
    let now = now_ms();
    let mut i = Invite {
        id: short_id(),
        token: token(),
        created: now,
        by: by.chars().take(120).collect(),
        ..Invite::default()
    };
    apply(&mut i, r, &app.settings(), now, true)?;
    app.hub.invites.lock().unwrap().push(i.clone());
    app.save();
    tracing::info!("{by} invited {} ({})", i.id, i.name);
    app.wake_mail();
    app.hub.bump();
    Ok(i)
}

/// Changer une invitation (les heures, surtout).
pub fn patch(app: &Arc<App>, id: &str, r: &Req) -> Result<Invite, Err> {
    let s = app.settings();
    let i = {
        let mut list = app.hub.invites.lock().unwrap();
        let i = list
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or((StatusCode::NOT_FOUND, "no such invitation".into()))?;
        if i.revoked.is_some() {
            return Err((StatusCode::CONFLICT, "revoked".into()));
        }
        let mut n = i.clone();
        apply(&mut n, r, &s, now_ms(), false)?;
        *i = n.clone();
        n
    };
    app.save();
    app.wake_mail();
    app.changed();
    Ok(i)
}

/// Révoquer : le lien ne vaut plus rien, l'invité connecté s'en va.
pub fn revoke(app: &Arc<App>, id: &str) -> Result<(), Err> {
    {
        let mut list = app.hub.invites.lock().unwrap();
        let i = list
            .iter_mut()
            .find(|i| i.id == id)
            .ok_or((StatusCode::NOT_FOUND, "no such invitation".into()))?;
        i.revoked.get_or_insert(now_ms());
    }
    app.hub
        .to_guest(id, &json!({ "t": "end", "why": "revoked" }));
    crate::signal::hang_up(app, id);
    app.save();
    app.changed();
    Ok(())
}

/// L'état d'une invitation : programmée, envoyée, active, en test, prêt, connecté, expirée,
/// révoquée (ou créée : ni envoyée, ni ouverte).
pub fn state(app: &App, i: &Invite) -> &'static str {
    if i.revoked.is_some() {
        return "revoked";
    }
    {
        let b = app.hub.board.lock().unwrap();
        if let Some(g) = b.guests.get(&i.id) {
            let joined = app.off.st.lock().unwrap().guest.as_deref() == Some(i.id.as_str());
            return match g.place {
                Place::Ch(_) => "connected",
                Place::Off if joined => "connected",
                _ if g.ready => "ready",
                _ => "test",
            };
        }
    }
    let now = now_ms();
    if now >= i.closes {
        "expired"
    } else if now >= i.opens {
        "active"
    } else if i.mailed.is_some() {
        "sent"
    } else if i.send_at.is_some() {
        "scheduled"
    } else {
        "created"
    }
}

/// Ce qu'on montre d'une invitation (le lien pour la régie et les plugins seulement).
pub fn view(app: &App, i: &Invite, link: bool) -> Value {
    let (tests, channel, tally) = {
        let b = app.hub.board.lock().unwrap();
        let ch = b.channel_of(&i.id);
        (
            b.guests.get(&i.id).map(|g| g.tests),
            ch,
            ch.map(|n| b.channels[n as usize - 1].tally),
        )
    };
    let mut v = json!({
        "id": i.id, "name": i.name, "role": i.role, "email": i.email, "kind": i.kind, "show": i.show,
        "air": i.air, "target": i.target, "fmt": i.fmt, "created": i.created, "by": i.by, "ext": i.ext,
        "sendAt": i.send_at, "opens": i.opens, "closes": i.closes, "revoked": i.revoked,
        "mailed": i.mailed, "mailError": i.mail_error, "seen": i.seen,
        "state": state(app, i), "tests": tests, "channel": channel, "tally": tally,
        "objId": format!("call:{}", i.id),
    });
    if link {
        v["link"] = json!(app.link(&i.token));
    }
    v
}

/// Envoie l'e-mail d'une invitation (bloquant) ; garde l'heure ou l'erreur.
pub fn mail(app: &App, id: &str) -> Result<(), String> {
    let inv = app
        .hub
        .invites
        .lock()
        .unwrap()
        .iter()
        .find(|i| i.id == id)
        .cloned()
        .ok_or("no such invitation")?;
    if inv.email.is_empty() {
        return Err("no e-mail".into());
    }
    if inv.revoked.is_some() {
        return Err("revoked".into());
    }
    let link = app.link(&inv.token);
    let r = if app.demo.is_some() {
        Ok(())
    } else {
        crate::mail::send(&app.settings(), &inv, &link)
    };
    {
        let mut list = app.hub.invites.lock().unwrap();
        if let Some(i) = list.iter_mut().find(|i| i.id == id) {
            match &r {
                Ok(()) => {
                    i.mailed = Some(now_ms());
                    i.mail_error = None;
                }
                Err(e) => {
                    i.mail_error = Some(e.clone());
                    i.mail_tries += 1;
                }
            }
        }
    }
    match &r {
        Ok(()) => tracing::info!("invitation {} mailed", inv.id),
        Err(e) => tracing::warn!("WARN invitation e-mail to {}: {e}", inv.email),
    }
    app.save();
    app.hub.bump();
    r
}

/// Le planificateur : envoie les e-mails à leur heure, rattrape ceux manqués pendant un arrêt
/// (tant que le lien n'est pas fermé), réessaie après un échec. Les invitations sont gardées sur
/// disque (`invites.json`) : rien ne se perd à un redémarrage.
pub async fn scheduler(app: Arc<App>) {
    let busy = Arc::new(std::sync::Mutex::new(HashSet::<String>::new()));
    loop {
        let now = now_ms();
        let due: Vec<String> = app
            .hub
            .invites
            .lock()
            .unwrap()
            .iter()
            .filter(|i| i.mail_due(now))
            .map(|i| i.id.clone())
            .collect();
        for id in due {
            if !busy.lock().unwrap().insert(id.clone()) {
                continue;
            }
            let (a, b) = (app.clone(), busy.clone());
            tokio::task::spawn_blocking(move || {
                let _ = mail(&a, &id);
                b.lock().unwrap().remove(&id);
            });
        }
        crate::signal::sweep(&app);
        let _ = tokio::time::timeout(Duration::from_secs(5), app.mail_wake.notified()).await;
    }
}

/// Le relais TURN : l'invitation existe, n'est pas révoquée, et son lien est ouvert (ou
/// l'invité est déjà là).
pub fn relay_allowed(app: &App, id: &str) -> bool {
    let now = now_ms();
    let here = app.hub.links.lock().unwrap().contains_key(id);
    app.hub
        .invites
        .lock()
        .unwrap()
        .iter()
        .any(|i| i.id == id && i.revoked.is_none() && (here || i.valid(now)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Settings {
        Settings::default()
    }

    #[test]
    fn presets_from_the_air_time() {
        let air = 1_000 * MIN;
        let now = 100 * MIN;
        let p = |x: &str| When::Preset(x.into());
        assert_eq!(opens(&p("now"), Some(air), now).unwrap(), now);
        assert_eq!(opens(&p("60"), Some(air), now).unwrap(), air - 60 * MIN);
        assert_eq!(opens(&p("30"), Some(air), now).unwrap(), air - 30 * MIN);
        assert_eq!(opens(&p("60"), None, now).unwrap(), now);
        assert_eq!(opens(&When::At(5), Some(air), now).unwrap(), 5);
        assert!(opens(&p("x"), Some(air), now).is_err());
        assert_eq!(
            closes(&p("120"), Some(air), 0, &s()).unwrap(),
            air + 120 * MIN
        );
        assert_eq!(
            closes(&p("240"), Some(air), 0, &s()).unwrap(),
            air + 240 * MIN
        );
        assert_eq!(
            closes(&p("60"), None, now, &s()).unwrap(),
            now + 24 * 60 * MIN
        );
        let eod = closes(&p("eod"), Some(air), 0, &s()).unwrap();
        assert!(eod >= air && eod < air + 24 * 60 * MIN);
        assert!(closes(&p("x"), Some(air), 0, &s()).is_err());
    }

    #[test]
    fn create_and_change() {
        let now = 100 * MIN;
        let air = now + 180 * MIN;
        let mut i = Invite::default();
        let r: Req = serde_json::from_value(json!({
            "name": " Claire ", "email": "claire@exemple.fr", "air": air, "target": 2,
        }))
        .unwrap();
        apply(&mut i, &r, &s(), now, true).unwrap();
        assert_eq!(i.name, "Claire");
        // Les réglages par défaut : ouvre 1 h avant, ferme 2 h après, envoi tout de suite.
        assert_eq!(
            (i.opens, i.closes, i.send_at),
            (air - 60 * MIN, air + 120 * MIN, Some(now))
        );
        // Un envoi programmé, une fermeture précise.
        let r: Req =
            serde_json::from_value(json!({ "send": now + 30 * MIN, "closes": air + 10 * MIN }))
                .unwrap();
        apply(&mut i, &r, &s(), now, false).unwrap();
        assert_eq!(
            (i.send_at, i.closes),
            (Some(now + 30 * MIN), air + 10 * MIN)
        );
        // Fermer avant d'ouvrir : non.
        let r: Req = serde_json::from_value(json!({ "closes": air - 120 * MIN })).unwrap();
        assert!(apply(&mut i.clone(), &r, &s(), now, false).is_err());
        // L'heure d'antenne enlevée, un Off : jamais de canal.
        let r: Req = serde_json::from_value(json!({ "air": null, "kind": "off" })).unwrap();
        apply(&mut i, &r, &s(), now, false).unwrap();
        assert_eq!((i.air, i.target), (None, 0));
        // Sans e-mail, rien à envoyer.
        let mut j = Invite::default();
        let r: Req = serde_json::from_value(json!({ "name": "Marc" })).unwrap();
        apply(&mut j, &r, &s(), now, true).unwrap();
        assert_eq!(j.send_at, None);
        assert!(apply(&mut Invite::default(), &Req::default(), &s(), now, true).is_err());
        let r: Req =
            serde_json::from_value(json!({ "name": "X", "email": "pas-un-mail" })).unwrap();
        assert!(apply(&mut Invite::default(), &r, &s(), now, true).is_err());
    }
}
