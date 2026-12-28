//! Les invités par Strata Gate, le relais en DMZ (Core › Gate) : la page de l'invité passe par
//! `https://call.<domaine>`, le son et l'image par le TURN. Tout arrive ici du Core, sur cette
//! machine : un relais TURN de plus, sur 127.0.0.1 seulement, que le Core seul atteint.
//!
//! Rien du réseau interne ne part dehors : les adresses de Call sont annoncées sous `ALIAS`, une
//! adresse qui ne mène nulle part, et que ce relais-là reconnaît.
use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use crate::{
    config::Settings,
    turn::{self, Policy, Proto, Turn},
    App,
};

/// L'adresse sous laquelle un invité venu par Gate connaît Call (réservée à la documentation).
pub const ALIAS: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 1);

/// L'adresse à donner dehors, dite par le Core (`/api/app/gate`).
#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Way {
    pub url: String,
    pub host: String,
    pub turn: u16,
    pub https: u16,
    pub connected: bool,
}

pub struct Gate {
    way: Mutex<Option<Way>>,
    pub turn: Arc<Turn>,
    /// Où le Core porte le son et l'image : (UDP, TCP).
    at: Mutex<Option<(SocketAddr, SocketAddr)>>,
}

impl Gate {
    pub fn new(turn: Arc<Turn>) -> Gate {
        Gate {
            way: Mutex::new(None),
            turn,
            at: Mutex::new(None),
        }
    }

    pub fn way(&self) -> Option<Way> {
        self.way.lock().unwrap().clone()
    }
}

/// Le relais n'envoie qu'à Call, connu sous `ALIAS`.
pub fn policy(s: &Settings) -> Policy {
    Policy {
        public: Some(IpAddr::V4(ALIAS)),
        hidden: true,
        ..crate::public::policy(s)
    }
}

/// La requête vient-elle de Gate ? Le Core le dit ; il retire cet en-tête à tous les autres.
pub fn from_gate(headers: &HeaderMap, peer: IpAddr) -> bool {
    peer.to_canonical().is_loopback()
        && headers.get("x-strata-gate").is_some_and(|v| v == "1")
        && headers.get("x-strata-user-id").is_none()
}

/// Les serveurs ICE d'un invité venu par Gate : tout par le relais (TURN en UDP, sinon en TLS sur
/// le port des pages).
pub fn ice_servers(w: &Way, user: &str, pass: &str) -> Value {
    json!([{
        "urls": [
            format!("turn:{}:{}?transport=udp", w.host, w.turn),
            format!("turns:{}:{}?transport=tcp", w.host, w.https),
        ],
        "username": user, "credential": pass,
    }])
}

/// Ce qu'un invité venu par Gate répond : `ALIAS` redevient l'adresse de Call.
pub fn inside(text: &str, s: &Settings) -> String {
    text.replace(&ALIAS.to_string(), &crate::public::local_ip(s).to_string())
}

/// Demande au Core l'adresse à donner, et tient le relais prêt.
pub async fn run(app: Arc<App>) {
    if let Err(e) = open(&app).await {
        tracing::error!("ERROR gate relay: {e}");
    }
    loop {
        app.gate.turn.set_policy(policy(&app.settings()));
        let a = app.clone();
        let read = tokio::task::spawn_blocking(move || a.core.get("/api/app/gate")).await;
        // Un Core d'avant, ou qui ne répond pas : le dernier connu reste, sinon rien.
        if let Ok(Ok(v)) = read {
            let now: Option<Way> = serde_json::from_value(v).ok().flatten();
            let mut way = app.gate.way.lock().unwrap();
            if *way != now {
                match &now {
                    Some(w) => tracing::info!("guest links through Gate: {}", w.url),
                    None => tracing::info!("no Gate for the guests"),
                }
                *way = now;
                drop(way);
                app.hub.bump();
            }
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

async fn open(app: &Arc<App>) -> std::io::Result<()> {
    let udp = std::net::UdpSocket::bind("127.0.0.1:0")?;
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    *app.gate.at.lock().unwrap() = Some((udp.local_addr()?, tcp.local_addr()?));
    tokio::spawn(turn::serve_udp(app.gate.turn.clone(), udp));
    let t = app.gate.turn.clone();
    tokio::spawn(async move {
        loop {
            let Ok((c, from)) = tcp.accept().await else {
                continue;
            };
            let _ = c.set_nodelay(true);
            tokio::spawn(turn::serve_stream(
                t.clone(),
                Proto::Tcp,
                from,
                c,
                Vec::new(),
            ));
        }
    });
    Ok(())
}

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/strata/gate", get(read))
        .route("/strata/gate/cut", post(cut))
}

/// Seulement le Core, sur cette machine : ni une personne, ni un invité.
fn core_only(peer: SocketAddr, h: &HeaderMap) -> Result<(), StatusCode> {
    let relayed = [
        "x-strata-user-id",
        "x-strata-gate",
        "x-forwarded-for",
        "x-forwarded-host",
    ]
    .iter()
    .any(|k| h.contains_key(*k));
    if peer.ip().to_canonical().is_loopback() && !relayed {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

/// Où porter le son et l'image, et qui passe par Gate (contrat `[gate]` du Core).
async fn read(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    core_only(peer, &headers)?;
    let at = *app.gate.at.lock().unwrap();
    let sessions: Vec<Value> = app
        .hub
        .board
        .lock()
        .unwrap()
        .guests
        .values()
        .filter(|g| g.gate && g.away.is_none())
        .map(|g| {
            json!({
                "id": g.id, "name": g.name, "since": g.since / 1000,
                "kbps": g.stats.kbps, "ms": g.stats.rtt,
            })
        })
        .collect();
    Ok(Json(json!({
        "udp": at.map(|a| a.0), "tcp": at.map(|a| a.1), "sessions": sessions,
    })))
}

#[derive(Deserialize)]
struct Cut {
    id: String,
}

/// Raccroche un invité, depuis Core › Gate.
async fn cut(
    State(app): State<Arc<App>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(c): Json<Cut>,
) -> Result<StatusCode, StatusCode> {
    core_only(peer, &headers)?;
    crate::signal::hang_up(&app, &c.id);
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_from_inside_is_told() {
        let s = Settings {
            public_bind: "10.0.0.5".into(),
            public_ip: "203.0.113.7".into(),
            ..Settings::default()
        };
        let p = policy(&s);
        assert_eq!(p.face("10.0.0.5:41000".parse().unwrap()).ip(), ALIAS);
        assert_eq!(
            p.target(SocketAddr::new(ALIAS.into(), s.udp_min)),
            Some(SocketAddr::new("10.0.0.5".parse().unwrap(), s.udp_min))
        );
        assert_eq!(p.target(SocketAddr::new(ALIAS.into(), 22)), None);
        // L'adresse interne n'est même pas reconnue : elle ne se devine pas par ce relais.
        assert_eq!(p.target("10.0.0.5:40000".parse().unwrap()), None);
        assert_eq!(
            inside("candidate:1 1 udp 9 192.0.2.1 41000 typ relay", &s),
            "candidate:1 1 udp 9 10.0.0.5 41000 typ relay"
        );
        let w = Way {
            url: "https://call.gate.exemple.fr".into(),
            host: "call.gate.exemple.fr".into(),
            turn: 3478,
            https: 443,
            connected: true,
        };
        let ice = ice_servers(&w, "u", "p");
        assert_eq!(
            ice[0]["urls"][1],
            "turns:call.gate.exemple.fr:443?transport=tcp"
        );
    }

    #[test]
    fn only_the_core_says_gate() {
        let lo: IpAddr = "127.0.0.1".parse().unwrap();
        let mut h = HeaderMap::new();
        assert!(!from_gate(&h, lo));
        h.insert("x-strata-gate", "1".parse().unwrap());
        assert!(from_gate(&h, lo));
        assert!(!from_gate(&h, "198.51.100.4".parse().unwrap()));
        assert!(core_only("127.0.0.1:9".parse().unwrap(), &h).is_err());
        assert!(core_only("127.0.0.1:9".parse().unwrap(), &HeaderMap::new()).is_ok());
    }
}
