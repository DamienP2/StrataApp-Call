//! Les réglages de Call, montrés par le Core (Réglages › Call) : `GET/PUT /strata/settings`.
//! Tout ce qui est configuration est ici, rien dans l'interface du plugin : par canal ses voies
//! de la matrice et l'index TSL ; le mode de l'intercom ; le côté public des invités (adresse,
//! certificat, ports, relais TURN) ; les invitations ; les qualités ; l'e-mail ; l'Off.
//! Aucun flux ne se choisit ici : tout se relie dans le Routage du Core. Entrées
//! (`/strata/inputs`) : le retour de chaque canal (image, son) et la matrice ; sorties
//! (`/strata/outputs`) : chaque canal et la matrice.
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post, put},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::sync::Arc;

use crate::{config::Settings, model::CHANNELS, user::User, ApiResult, App};

pub fn routes() -> Router<Arc<App>> {
    Router::new()
        .route("/strata/settings", get(get_settings).put(put_settings))
        .route("/strata/changed", post(changed))
        .route("/strata/outputs", get(outputs))
        .route("/strata/inputs", get(inputs))
        .route("/strata/inputs/{id}", put(set_input))
}

/// Les entrées, routées par le Core (Routage) : le retour de chaque canal, son image (`<n>`) et
/// son son, « Call n N-1 » (`a<n>` ; aucune source : le son de l'image) ; en mode Matrice, la matrice (`mx` :
/// chaque canal y entend sa voie). Un retour ne repart que vers l'invité (`monitor`) : le plugin qui reçoit son canal
/// peut le lui renvoyer sans que ce soit une boucle.
async fn inputs(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    me: User,
) -> ApiResult<Json<Value>> {
    admin(&me)?;
    let fr = is_fr(&headers);
    let a = app.clone();
    let sources = crate::blocking(move || {
        if a.demo.is_some() {
            Vec::new()
        } else {
            a.core.sources()
        }
    })
    .await?;
    let s = app.settings();
    let b = app.hub.board.lock().unwrap().clone();
    let mut l: Vec<Value> = Vec::new();
    for n in 1..=CHANNELS as u8 {
        let c = s.channel(n);
        let busy = b.on(n).is_some();
        l.push(
            json!({ "id": n.to_string(), "name": format!("Call {n}"), "source": c.ret_video,
            "kinds": ["video"], "busy": busy, "group": n.to_string(), "monitor": true }),
        );
        l.push(json!({ "id": format!("a{n}"), "name": format!("Call {n} N-1"),
            "source": crate::engine::sound_source(&sources, &c.ret_audio), "kinds": ["audio"], "busy": busy, "group": n.to_string(), "monitor": true }));
    }
    if !s.builtin() {
        let busy = (1..=CHANNELS as u8).any(|n| b.on(n).is_some());
        l.push(json!({ "id": MATRIX, "name": if fr { "Matrice" } else { "Matrix" },
            "source": crate::engine::sound_source(&sources, &s.matrix_in), "kinds": ["audio"], "busy": busy, "group": MATRIX }));
    }
    Ok(Json(json!({ "inputs": l })))
}

/// L'id de l'entrée et de la sortie de la matrice.
pub const MATRIX: &str = "mx";

/// Une entrée de Call.
#[derive(Debug, PartialEq)]
enum Input {
    /// L'image du retour d'un canal.
    Picture(u8),
    /// Le son du retour d'un canal.
    Sound(u8),
    Matrix,
}

fn input_of(id: &str) -> Option<Input> {
    if id == MATRIX {
        return Some(Input::Matrix);
    }
    let (audio, n) = match id.strip_prefix('a') {
        Some(n) => (true, n),
        None => (false, id),
    };
    let n = n.parse::<u8>().ok()?;
    (1..=CHANNELS as u8).contains(&n).then_some(if audio {
        Input::Sound(n)
    } else {
        Input::Picture(n)
    })
}

/// Une entrée de Call porte-t-elle cet id ?
pub fn is_input(id: &str) -> bool {
    input_of(id).is_some()
}

#[derive(Deserialize)]
struct InputPut {
    #[serde(default)]
    source: String,
    #[serde(default)]
    force: bool,
}

/// Le Core donne à une entrée sa source (vide : aucune).
async fn set_input(
    State(app): State<Arc<App>>,
    Path(id): Path<String>,
    me: User,
    Json(p): Json<InputPut>,
) -> ApiResult<StatusCode> {
    admin(&me)?;
    let input = input_of(&id).ok_or((StatusCode::NOT_FOUND, format!("no such input: {id}")))?;
    let busy = {
        let b = app.hub.board.lock().unwrap();
        match input {
            Input::Picture(n) | Input::Sound(n) => b.on(n).is_some(),
            Input::Matrix => (1..=CHANNELS as u8).any(|n| b.on(n).is_some()),
        }
    };
    if !p.force && busy {
        return Err((StatusCode::CONFLICT, "on air".into()));
    }
    let mut s = (*app.settings()).clone();
    let key = p.source.trim().to_string();
    let what = match input {
        Input::Picture(n) => {
            s.channels[n as usize - 1].ret_video = key.clone();
            format!("Call {n}: return picture")
        }
        Input::Sound(n) => {
            s.channels[n as usize - 1].ret_audio = key.clone();
            format!("Call {n}: return sound")
        }
        Input::Matrix => {
            s.matrix_in = key.clone();
            "matrix".to_string()
        }
    };
    app.set_settings(s)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    tracing::info!("{what} {key:?} (set in the Core by {})", me.display);
    app.changed();
    Ok(StatusCode::NO_CONTENT)
}

async fn changed(State(s): State<Arc<App>>) -> StatusCode {
    s.core.forget();
    s.changed();
    s.outputs.poke();
    StatusCode::NO_CONTENT
}

/// Les canaux, à qui le Core donne leur sortie (lus par le Core, depuis la machine).
async fn outputs(State(s): State<Arc<App>>) -> Json<Value> {
    Json(crate::outputs::channels(&s))
}

fn opt(value: impl ToString, label: impl ToString) -> Value {
    json!({ "value": value.to_string(), "label": label.to_string() })
}

/// Une option pour chaque valeur choisie qui n'est plus proposée (gardée telle quelle).
fn keep(mut opts: Vec<Value>, used: impl Iterator<Item = String>, fr: bool) -> Vec<Value> {
    for u in used {
        if !u.is_empty() && !opts.iter().any(|o| o["value"] == u.as_str()) {
            let l = if fr { "absente" } else { "missing" };
            opts.push(opt(&u, format!("{u} ({l})")));
        }
    }
    opts
}

/// Les serveurs d'envoi du Core (stockage, pas un flux) : (id, nom).
fn sends(app: &App) -> Vec<(String, String)> {
    if app.demo.is_some() {
        return Vec::new();
    }
    let Ok(rt) = app.core.runtime() else {
        return Vec::new();
    };
    rt["sends"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            let id = s["id"].as_str()?;
            Some((id.to_string(), s["name"].as_str().unwrap_or(id).to_string()))
        })
        .collect()
}

/// L'état des écouteurs publics, en une ligne (les erreurs d'abord).
fn public_status(app: &App, fr: bool) -> String {
    let st = crate::public::describe(app);
    let s = app.settings();
    let https = *app.public_https.lock().unwrap();
    let (base, via) = crate::public::guest_base(app);
    let w = |en: &str, f: &str| if fr { f.to_string() } else { en.to_string() };
    let mut parts = Vec::new();
    // L'écouteur public : le port effectif, ou pourquoi il ne tourne pas.
    parts.push(match https {
        Some((p, _)) if p == s.https_port => format!("HTTPS {p} {}", w("running", "en service")),
        Some((p, _)) => format!(
            "HTTPS {} {} · {} {p} {}",
            s.https_port,
            w("unavailable", "indisponible"),
            w("fallback", "repli"),
            w("running", "en service")
        ),
        None => format!(
            "HTTPS {} {}",
            s.https_port,
            w("unavailable", "indisponible")
        ),
    });
    let via = match via {
        crate::public::Via::Gate => w("through Gate", "par Gate"),
        crate::public::Via::Url => w("set address", "adresse réglée"),
        crate::public::Via::Public => w("public side", "côté public"),
        crate::public::Via::Core => w("through the Core", "par le Core"),
        crate::public::Via::Guess => w("not reachable", "non joignable"),
    };
    parts.push(format!("{} {base} ({via})", w("Links:", "Liens :")));
    if s.relay {
        parts.push(format!("TURN {} UDP/TCP", s.turn_port));
    }
    parts.push(format!(
        "{} {}–{}",
        w("media", "média"),
        s.udp_min,
        s.udp_max
    ));
    let errs: Vec<String> = st.iter().filter_map(|(_, e)| e.clone()).collect();
    parts.extend(errs);
    parts.join(" · ")
}

fn doc(app: &App, fr: bool) -> Value {
    let w = |en: &'static str, f: &'static str| if fr { f } else { en };
    let s = app.settings();
    let mut servers = vec![opt("", "—")];
    servers.extend(sends(app).iter().map(|(v, l)| opt(v, l)));
    let sends = keep(servers, std::iter::once(s.send_server.clone()), fr);
    let secret = |v: &str| {
        if v.is_empty() {
            ""
        } else {
            "••••••"
        }
    };
    // Un canal = une carte, toujours quatre (pas de lignes à ajouter ou retirer).
    let channel_cards: Vec<Value> = s
        .channels
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let n = i + 1;
            json!({
                "title": format!("Call {n}"), "icon": "cast",
                "fields": [
                    { "key": format!("ch{n}Tsl"), "type": "number", "label": w("TSL index (0: none)", "Index TSL (0 : aucun)"), "value": x.tsl, "min": 0, "max": 65535, "step": 1 },
                ],
            })
        })
        .collect();
    // Les voies de chaque canal dans l'entrée et la sortie « Matrice » (reliées dans le Routage).
    let matrix_cards: Vec<Value> = s
        .channels
        .iter()
        .enumerate()
        .map(|(i, x)| {
            let n = i + 1;
            json!({
                "title": format!("Call {n}"), "icon": "radio",
                "fields": [
                    { "key": format!("ch{n}MxRxCh"), "type": "number", "label": w("Matrix → guest", "Matrice → invité"), "value": x.mx_rx_ch, "min": 1, "max": 64, "step": 1 },
                    { "key": format!("ch{n}MxTxCh"), "type": "number", "label": w("Guest → matrix", "Invité → matrice"), "value": x.mx_tx_ch, "min": 1, "max": 64, "step": 1 },
                ],
            })
        })
        .collect();
    let canaux = json!({ "id": "canaux", "name": w("Channels", "Canaux"), "icon": "cast", "cards": channel_cards });
    let mut intercom_cards = vec![json!({
        "title": "Intercom", "icon": "radio",
        "fields": [
            { "key": "intercom", "type": "select", "label": w("Mode", "Mode"), "value": s.intercom,
              "hint": w("Matrix: each channel has its channel in the Matrix input and output. Built in: Talk and Listen in Call.",
                        "Matrice : chaque canal a sa voie dans l'entrée et la sortie Matrice. Intégré : Parler et Écouter dans Call."),
              "options": [opt("matrix", w("Matrix", "Matrice")), opt("builtin", w("Built in", "Intégré"))] },
            { "key": "talkThreshold", "type": "number", "label": w("“The control room is talking” threshold", "Seuil « La régie vous parle »"),
              "value": s.talk_threshold, "min": -70, "max": -10, "step": 1, "unit": "dBFS" },
        ],
    })];
    if !s.builtin() {
        intercom_cards.extend(matrix_cards);
    }
    json!({ "sections": [
        canaux,
        { "id": "intercom", "name": "Intercom", "icon": "radio", "cards": intercom_cards },
        {
            "id": "reseau", "name": w("Guests' network", "Réseau des invités"), "icon": "activity",
            "cards": [
                {
                    "title": w("Public side (DMZ)", "Côté public (DMZ)"), "icon": "activity",
                    "description": public_status(app, fr),
                    "fields": [
                        { "key": "publicUrl", "type": "text", "label": w("Public address", "Adresse publique"), "value": s.public_url,
                          "placeholder": "https://call.exemple.fr", "hint": w("Its name gets the Let's Encrypt certificate.", "Son nom reçoit le certificat Let's Encrypt.") },
                        { "key": "publicIp", "type": "text", "label": w("Public IP (1:1 NAT)", "IP publique (NAT 1:1)"), "value": s.public_ip, "placeholder": "203.0.113.10" },
                        { "key": "publicBind", "type": "text", "label": w("Local address of the public interface", "Adresse locale de l'interface publique"), "value": s.public_bind,
                          "placeholder": w("automatic", "automatique") },
                        { "key": "httpsPort", "type": "number", "label": w("HTTPS port", "Port HTTPS"), "value": s.https_port, "min": 1, "max": 65535, "step": 1 },
                        { "key": "httpsFallback", "type": "number", "label": w("Fallback port (0: none)", "Port de repli (0 : aucun)"), "value": s.https_fallback, "min": 0, "max": 65535, "step": 1 },
                        { "key": "tlsMode", "type": "select", "label": w("Certificate", "Certificat"), "value": s.tls_mode,
                          "options": [opt("acme", "Let's Encrypt"), opt("files", w("Files", "Fichiers")), opt("self", w("Self-signed (tests)", "Auto-signé (essais)"))] },
                        { "key": "tlsCert", "type": "text", "label": w("Certificate file (PEM)", "Fichier du certificat (PEM)"), "value": s.tls_cert, "placeholder": "/etc/ssl/call/fullchain.pem" },
                        { "key": "tlsKey", "type": "text", "label": w("Key file (PEM)", "Fichier de la clé (PEM)"), "value": s.tls_key, "placeholder": "/etc/ssl/call/privkey.pem" },
                        { "key": "acmeEmail", "type": "text", "label": w("Let's Encrypt contact", "Contact Let's Encrypt"), "value": s.acme_email, "placeholder": "admin@exemple.fr" },
                    ],
                },
                {
                    "title": w("Media and relay", "Média et relais"), "icon": "activity",
                    "fields": [
                        { "key": "udpMin", "type": "number", "label": w("Media ports from", "Ports du média, de"), "value": s.udp_min, "min": 1024, "max": 65535, "step": 1 },
                        { "key": "udpMax", "type": "number", "label": w("to", "à"), "value": s.udp_max, "min": 1024, "max": 65535, "step": 1 },
                        { "key": "iceTcp", "type": "switch", "label": "ICE-TCP", "value": s.ice_tcp },
                        { "key": "relay", "type": "switch", "label": w("Built-in TURN relay", "Relais TURN intégré"), "value": s.relay },
                        { "key": "turnPort", "type": "number", "label": w("Relay port (UDP and TCP)", "Port du relais (UDP et TCP)"), "value": s.turn_port, "min": 1, "max": 65535, "step": 1 },
                    ],
                },
                {
                    "title": w("Invitations", "Invitations"), "icon": "mail",
                    "fields": [
                        { "key": "openDefault", "type": "select", "label": w("Link opens", "Ouverture du lien"), "value": s.open_default,
                          "options": [opt("now", w("Now", "Maintenant")), opt("60", w("1 h before air", "1 h avant l'antenne")), opt("30", w("30 min before air", "30 min avant l'antenne"))] },
                        { "key": "closeDefault", "type": "select", "label": w("Link closes", "Fermeture du lien"), "value": s.close_default,
                          "options": [opt("60", w("1 h after air", "1 h après l'antenne")), opt("120", w("2 h after", "2 h après")), opt("240", w("4 h after", "4 h après")), opt("eod", w("End of day", "Fin de journée"))] },
                        { "key": "linkHours", "type": "number", "label": w("Without air time", "Sans heure d'antenne"), "value": s.link_hours, "min": 1, "max": 720, "step": 1, "unit": "h" },
                        { "key": "apiApps", "type": "text", "label": w("Plugins allowed to invite", "Plugins autorisés à inviter"), "value": s.api_apps, "placeholder": "newsroom" },
                    ],
                },
                {
                    "title": w("Quality", "Qualité"), "icon": "gauge",
                    "fields": [
                        { "key": "maxQuality", "type": "select", "label": w("Guest camera, at most", "Caméra de l'invité, au plus"), "value": s.max_quality,
                          "options": [opt("720p", "720p"), opt("1080p", "1080p")] },
                        { "key": "rate", "type": "select", "label": w("Output frame rate (1080p)", "Cadence des sorties (1080p)"), "value": s.rate,
                          "options": [opt("25", "25"), opt("50", "50"), opt("29.97", "29,97"), opt("59.94", "59,94")] },
                        { "key": "returnHeight", "type": "select", "label": w("Return picture", "Image du retour"), "value": s.return_height.to_string(),
                          "options": [opt("360", "360p"), opt("540", "540p"), opt("720", "720p"), opt("1080", "1080p")] },
                        { "key": "returnKbps", "type": "number", "label": w("Return bitrate", "Débit du retour"), "value": s.return_kbps, "min": 300, "max": 8000, "step": 100, "unit": "kb/s" },
                    ],
                },
                {
                    "title": "Tally", "icon": "radio",
                    "fields": [
                        { "key": "tslPort", "type": "number", "label": w("TSL UMD port (UDP, 3.1 and 5.0)", "Port TSL UMD (UDP, 3.1 et 5.0)"), "value": s.tsl_port, "min": 0, "max": 65535, "step": 1,
                          "hint": w("0: none. Each channel's index is set in Channels.", "0 : aucun. L'index de chaque canal se règle dans Canaux.") },
                    ],
                },
            ],
        },
        {
            "id": "email", "name": "E-mail", "icon": "settings",
            "cards": [{
                "title": w("Invitation e-mails (SMTP)", "E-mails d'invitation (SMTP)"), "icon": "settings",
                "fields": [
                    { "key": "smtpHost", "type": "text", "label": w("Server", "Serveur"), "value": s.smtp_host, "placeholder": "smtp.exemple.fr" },
                    { "key": "smtpPort", "type": "number", "label": "Port", "value": s.smtp_port, "min": 1, "max": 65535, "step": 1 },
                    { "key": "smtpSecurity", "type": "select", "label": w("Security", "Sécurité"), "value": s.smtp_security,
                      "options": [opt("starttls", "STARTTLS"), opt("tls", "TLS"), opt("none", w("None", "Aucune"))] },
                    { "key": "smtpUser", "type": "text", "label": w("User", "Utilisateur"), "value": s.smtp_user },
                    { "key": "smtpPass", "type": "secret", "label": w("Password", "Mot de passe"), "value": secret(&s.smtp_pass), "placeholder": "••••••" },
                    { "key": "smtpFrom", "type": "text", "label": w("Sender", "Expéditeur"), "value": s.smtp_from, "placeholder": "Régie <regie@exemple.fr>" },
                ],
            }],
        },
        {
            "id": "off", "name": "Off", "icon": "film",
            "cards": [{
                "title": w("Recordings", "Enregistrements"), "icon": "film",
                "fields": [
                    sel_value("sendServer", w("Send to", "Envoyer vers"), &sends, &s.send_server),
                    { "key": "sendDir", "type": "text", "label": w("Folder", "Dossier"), "value": s.send_dir },
                    { "key": "keepDays", "type": "number", "label": w("Keep (days, 0: always)", "Garder (jours, 0 : toujours)"), "value": s.keep_days,
                      "min": 0, "max": 3650, "step": 1, "space": "recordings" },
                ],
            }],
        },
    ]})
}

fn sel_value(key: &str, label: &str, options: &[Value], value: &str) -> Value {
    json!({ "key": key, "type": "select", "label": label, "options": options, "value": value })
}

fn is_fr(h: &HeaderMap) -> bool {
    h.get("x-strata-lang")
        .and_then(|v| v.to_str().ok())
        .is_none_or(|l| l.is_empty() || l.starts_with("fr"))
}

fn admin(me: &User) -> ApiResult<()> {
    if me.admin || me.rights.is_none() {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "forbidden".into()))
    }
}

async fn get_settings(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    me: User,
) -> ApiResult<Json<Value>> {
    admin(&me)?;
    let fr = is_fr(&headers);
    let a = app.clone();
    Ok(Json(crate::blocking(move || doc(&a, fr)).await?))
}

#[derive(Deserialize)]
struct Put {
    values: Map<String, Value>,
}

fn err(fr: bool, en: &str, f: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": if fr { f } else { en } })),
    )
}

/// Un réglage d'un canal : `ch2MxRxCh` → (2, "MxRxCh").
fn per_channel(key: &str) -> Option<(usize, &str)> {
    let rest = key.strip_prefix("ch")?;
    let d = rest.find(|c: char| !c.is_ascii_digit())?;
    let n: usize = rest[..d].parse().ok()?;
    (1..=CHANNELS).contains(&n).then_some((n, &rest[d..]))
}

/// Les valeurs changées appliquées aux réglages.
fn apply(
    s: &mut Settings,
    values: &Map<String, Value>,
    fr: bool,
) -> Result<(), (StatusCode, Json<Value>)> {
    let text = |v: &Value| {
        v.as_str().map(str::to_string).unwrap_or_else(|| {
            if v.is_null() {
                String::new()
            } else {
                v.to_string()
            }
        })
    };
    let num = |v: &Value| {
        v.as_f64().or_else(|| {
            v.as_str()
                .and_then(|x| x.trim().replace(',', ".").parse().ok())
        })
    };
    for (k, v) in values {
        match k.as_str() {
            "channels" | "matrix" => {
                let rows = v.as_array().cloned().unwrap_or_default();
                for (i, r) in rows.iter().take(CHANNELS).enumerate() {
                    let c = &mut s.channels[i];
                    if k == "channels" {
                        c.tsl = num(&r["tsl"]).unwrap_or(0.0).max(0.0) as u32;
                    } else {
                        c.mx_rx_ch = num(&r["mxRxCh"]).unwrap_or(1.0).max(1.0) as u32;
                        c.mx_tx_ch = num(&r["mxTxCh"]).unwrap_or(1.0).max(1.0) as u32;
                    }
                }
            }
            k if per_channel(k).is_some() => {
                let (n, field) = per_channel(k).unwrap_or_default();
                let c = &mut s.channels[n - 1];
                match field {
                    "Tsl" => c.tsl = num(v).unwrap_or(0.0).max(0.0) as u32,
                    "MxRxCh" => c.mx_rx_ch = num(v).unwrap_or(1.0).max(1.0) as u32,
                    "MxTxCh" => c.mx_tx_ch = num(v).unwrap_or(1.0).max(1.0) as u32,
                    _ => {}
                }
            }
            "intercom" => s.intercom = text(v),
            "talkThreshold" => s.talk_threshold = num(v).unwrap_or(-45.0) as f32,
            "publicUrl" => {
                let u = text(v).trim().to_string();
                if !u.is_empty() && !u.starts_with("https://") {
                    return Err(err(
                        fr,
                        "The public address starts with https://",
                        "L'adresse publique commence par https://",
                    ));
                }
                s.public_url = u;
            }
            "linkHours" => s.link_hours = num(v).unwrap_or(24.0) as u32,
            "openDefault" => s.open_default = text(v),
            "closeDefault" => s.close_default = text(v),
            "apiApps" => s.api_apps = text(v).replace(' ', ""),
            "publicIp" => {
                let ip = text(v).trim().to_string();
                if !ip.is_empty() && ip.parse::<std::net::IpAddr>().is_err() {
                    return Err(err(fr, "Invalid public IP", "IP publique invalide"));
                }
                s.public_ip = ip;
            }
            "publicBind" => {
                let ip = text(v).trim().to_string();
                if !ip.is_empty() && ip.parse::<std::net::IpAddr>().is_err() {
                    return Err(err(fr, "Invalid local address", "Adresse locale invalide"));
                }
                s.public_bind = ip;
            }
            "httpsPort" => s.https_port = num(v).unwrap_or(443.0) as u16,
            "httpsFallback" => s.https_fallback = num(v).unwrap_or(8443.0) as u16,
            "tlsMode" => s.tls_mode = text(v),
            "tlsCert" => s.tls_cert = text(v).trim().to_string(),
            "tlsKey" => s.tls_key = text(v).trim().to_string(),
            "acmeEmail" => s.acme_email = text(v).trim().to_string(),
            "udpMin" => s.udp_min = num(v).unwrap_or(40000.0) as u16,
            "udpMax" => s.udp_max = num(v).unwrap_or(40099.0) as u16,
            "iceTcp" => s.ice_tcp = v.as_bool().unwrap_or(true),
            "relay" => s.relay = v.as_bool().unwrap_or(true),
            "turnPort" => s.turn_port = num(v).unwrap_or(3478.0) as u16,
            "maxQuality" => s.max_quality = text(v),
            "rate" => s.rate = text(v),
            "returnHeight" => s.return_height = num(v).unwrap_or(720.0) as u32,
            "returnKbps" => s.return_kbps = num(v).unwrap_or(1500.0) as u32,
            "tslPort" => s.tsl_port = num(v).unwrap_or(0.0) as u16,
            "smtpHost" => s.smtp_host = text(v).trim().to_string(),
            "smtpPort" => s.smtp_port = num(v).unwrap_or(587.0) as u16,
            "smtpSecurity" => s.smtp_security = text(v),
            "smtpUser" => s.smtp_user = text(v),
            "smtpPass" => {
                let p = text(v);
                if !p.is_empty() && p != "••••••" {
                    s.smtp_pass = p;
                }
            }
            "smtpFrom" => s.smtp_from = text(v).trim().to_string(),
            "sendServer" => s.send_server = text(v),
            "sendDir" => s.send_dir = text(v).trim().trim_matches('/').to_string(),
            "keepDays" => s.keep_days = num(v).unwrap_or(30.0) as u32,
            _ => {}
        }
    }
    s.clamp();
    Ok(())
}

async fn put_settings(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    me: User,
    Json(p): Json<Put>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    admin(&me).map_err(|(c, e)| (c, Json(json!({ "error": e }))))?;
    let fr = is_fr(&headers);
    let mut s = (*app.settings()).clone();
    apply(&mut s, &p.values, fr)?;
    app.set_settings(s).map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": e.to_string() })),
        )
    })?;
    tracing::info!("settings changed by {}", me.display);
    app.changed();
    let a = app.clone();
    let d = crate::blocking(move || doc(&a, fr))
        .await
        .map_err(|(c, e)| (c, Json(json!({ "error": e }))))?;
    Ok(Json(d))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applied_values() {
        let mut s = Settings::default();
        let v = json!({
            "channels": [{ "output": "2110:c1", "retVideo": "2110in/pgm", "retAudio": "", "tsl": "3" }, { "output": "" }],
            "matrix": [{ "mxRx": "2110/odin-rx", "mxRxCh": 4, "mxTx": "2110/odin-tx", "mxTxCh": "2" }],
            "intercom": "builtin", "relay": false, "turnPort": 3479, "tlsMode": "files", "smtpPass": "s3cret", "publicUrl": "https://call.exemple.fr/", "rate": "50",
        });
        apply(&mut s, v.as_object().unwrap(), true).unwrap();
        // La sortie se donne dans le Core : celle d'avant reste, pour qu'il la reprenne.
        assert_eq!(s.channels[0].output, "");
        assert_eq!(s.channels[0].tsl, 3);
        assert_eq!((s.channels[0].mx_rx_ch, s.channels[0].mx_tx_ch), (4, 2));
        // Les flux de la matrice se relient dans le Core (entrée et sortie « Matrice »), plus ici.
        assert_eq!(
            (s.matrix_in.as_str(), s.channels[0].mx_rx.as_str()),
            ("", "")
        );
        assert!(s.builtin());
        assert_eq!(
            (s.relay, s.turn_port, s.tls_mode.as_str()),
            (false, 3479, "files")
        );
        assert_eq!(s.smtp_pass, "s3cret");
        assert_eq!(s.public_url, "https://call.exemple.fr");
        assert_eq!(s.rate(), (50, 1));
        // Le retour se route dans le Core (`/strata/inputs`), plus ici.
        let v = json!({ "ch2RetVideo": "pattern/mire1", "ch2RetAudio": "2110/son", "ch1MxRx": "2110/x", "ch4Tsl": 7, "ch3MxTxCh": "3", "ch9Output": "x" });
        apply(&mut s, v.as_object().unwrap(), true).unwrap();
        assert_eq!(s.channels[1].ret_video, "");
        assert_eq!(s.channels[1].ret_audio, "");
        assert_eq!(s.matrix_in, "");
        assert_eq!((s.channels[3].tsl, s.channels[2].mx_tx_ch), (7, 3));
        assert_eq!(per_channel("ch12x"), None);
        assert_eq!(input_of("3"), Some(Input::Picture(3)));
        assert_eq!(input_of("a2"), Some(Input::Sound(2)));
        assert_eq!(input_of("mx"), Some(Input::Matrix));
        assert_eq!(input_of("a9"), None);
        assert_eq!(input_of("x"), None);
        let bad = json!({ "publicUrl": "call.exemple.fr" });
        assert!(apply(&mut s, bad.as_object().unwrap(), true).is_err());
        let bad = json!({ "publicBind": "dmz" });
        assert!(apply(&mut s, bad.as_object().unwrap(), false).is_err());
        let bad = json!({ "publicIp": "x.y" });
        assert!(apply(&mut s, bad.as_object().unwrap(), false).is_err());
    }
}
