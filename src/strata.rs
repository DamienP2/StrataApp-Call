//! Les réglages de Call, montrés par le Core (Réglages › Call) : `GET/PUT /strata/settings`.
//! Tout ce qui est configuration est ici, rien dans l'interface du plugin : par canal la sortie, le
//! retour (image et son), les ports de la matrice et l'index TSL ; le mode de l'intercom ; le
//! côté public des invités (adresse, certificat, ports, relais TURN) ; les invitations ; les
//! qualités ; l'e-mail ; l'Off.
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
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
}

async fn changed(State(s): State<Arc<App>>) -> StatusCode {
    s.core.forget();
    s.changed();
    StatusCode::NO_CONTENT
}

fn opt(value: impl ToString, label: impl ToString) -> Value {
    json!({ "value": value.to_string(), "label": label.to_string() })
}

/// Une option pour chaque valeur choisie qui n'est plus proposée (gardée telle quelle).
fn keep(mut opts: Vec<Value>, used: impl Iterator<Item = String>) -> Vec<Value> {
    for u in used {
        if !u.is_empty() && !opts.iter().any(|o| o["value"] == u.as_str()) {
            opts.push(opt(&u, &u));
        }
    }
    opts
}

/// Ce que les listes du Core proposent.
#[derive(Default)]
struct Choices {
    dests: Vec<(String, String)>,
    videos: Vec<(String, String)>,
    sounds: Vec<(String, String)>,
    flows_in: Vec<(String, String)>,
    flows_out: Vec<(String, String)>,
    sends: Vec<(String, String)>,
}

fn choices(app: &App) -> Choices {
    let mut c = Choices::default();
    if app.demo.is_some() {
        return c;
    }
    c.dests = app
        .core
        .destinations()
        .iter()
        .filter_map(|d| {
            Some((
                d["id"].as_str()?.to_string(),
                d["name"].as_str().unwrap_or("").to_string(),
            ))
        })
        .collect();
    let sources = app.core.sources();
    for s in &sources {
        let label = if s.label.is_empty() {
            s.key.clone()
        } else {
            s.label.clone()
        };
        if s.video.is_some() {
            c.videos.push((s.key.clone(), label.clone()));
        }
        for (i, a) in s.audio.iter().enumerate() {
            let l = if s.audio.len() > 1 {
                format!("{label} · {}", i + 1)
            } else {
                label.clone()
            };
            c.sounds.push((a.clone(), l));
        }
    }
    for f in app.core.audio_flows() {
        let l = format!("{} ({} c.)", f.label, f.channels);
        if f.input {
            if !c.sounds.iter().any(|x| x.0 == f.name) {
                c.sounds.push((f.name.clone(), f.label.clone()));
            }
            c.flows_in.push((f.name, l));
        } else {
            c.flows_out.push((f.name, l));
        }
    }
    if let Ok(rt) = app.core.runtime() {
        for s in rt["sends"].as_array().into_iter().flatten() {
            if let Some(id) = s["id"].as_str() {
                c.sends
                    .push((id.to_string(), s["name"].as_str().unwrap_or(id).to_string()));
            }
        }
    }
    c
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
    let c = choices(app);
    let auto = opt("", w("“Call n” (automatic)", "« Call n » (auto)"));
    let none = || opt("", "—");
    let mut dests = vec![auto];
    dests.extend(c.dests.iter().map(|(v, l)| opt(v, l)));
    let dests = keep(dests, s.channels.iter().map(|x| x.output.clone()));
    let mut videos = vec![none()];
    videos.extend(c.videos.iter().map(|(v, l)| opt(v, l)));
    let videos = keep(videos, s.channels.iter().map(|x| x.ret_video.clone()));
    let mut sounds = vec![opt(
        "",
        w(
            "Built in (the video's sound)",
            "Intégré (le son de la vidéo)",
        ),
    )];
    sounds.extend(c.sounds.iter().map(|(v, l)| opt(v, l)));
    let sounds = keep(sounds, s.channels.iter().map(|x| x.ret_audio.clone()));
    let mut rx = vec![none()];
    rx.extend(c.flows_in.iter().map(|(v, l)| opt(v, l)));
    let rx = keep(rx, s.channels.iter().map(|x| x.mx_rx.clone()));
    let mut tx = vec![none()];
    tx.extend(c.flows_out.iter().map(|(v, l)| opt(v, l)));
    let tx = keep(tx, s.channels.iter().map(|x| x.mx_tx.clone()));
    let mut sends = vec![none()];
    sends.extend(c.sends.iter().map(|(v, l)| opt(v, l)));
    let sends = keep(sends, std::iter::once(s.send_server.clone()));
    let col = |key: &str, ty: &str, label: &str| json!({ "key": key, "type": ty, "label": label });
    let sel = |key: &str, label: &str, options: &Vec<Value>| json!({ "key": key, "type": "select", "label": label, "options": options });
    let secret = |v: &str| {
        if v.is_empty() {
            ""
        } else {
            "••••••"
        }
    };
    json!({ "sections": [
        {
            "id": "canaux", "name": w("Channels", "Canaux"), "icon": "cast",
            "cards": [
                {
                    "title": w("Outputs and returns", "Sorties et retours"), "icon": "cast",
                    "fields": [{
                        "key": "channels", "type": "list", "label": "",
                        "columns": [
                            json!({ "key": "n", "type": "text", "label": w("Channel", "Canal"), "width": 70 }),
                            sel("output", w("Output", "Sortie"), &dests),
                            sel("retVideo", w("Return video", "Retour vidéo"), &videos),
                            sel("retAudio", w("Return sound", "Retour son"), &sounds),
                            col("tsl", "number", w("TSL index", "Index TSL")),
                        ],
                        "value": s.channels.iter().enumerate().map(|(i, x)| json!({
                            "n": format!("Call {}", i + 1), "output": x.output, "retVideo": x.ret_video, "retAudio": x.ret_audio, "tsl": x.tsl,
                        })).collect::<Vec<_>>(),
                    }],
                },
                {
                    "title": w("Intercom matrix ports", "Ports de la matrice d'ordres"), "icon": "radio",
                    "fields": [{
                        "key": "matrix", "type": "list", "label": "",
                        "columns": [
                            json!({ "key": "n", "type": "text", "label": w("Channel", "Canal"), "width": 70 }),
                            sel("mxRx", w("Matrix → guest", "Matrice → invité"), &rx),
                            col("mxRxCh", "number", w("Ch.", "Voie")),
                            sel("mxTx", w("Guest → matrix", "Invité → matrice"), &tx),
                            col("mxTxCh", "number", w("Ch.", "Voie")),
                        ],
                        "value": s.channels.iter().enumerate().map(|(i, x)| json!({
                            "n": format!("Call {}", i + 1), "mxRx": x.mx_rx, "mxRxCh": x.mx_rx_ch, "mxTx": x.mx_tx, "mxTxCh": x.mx_tx_ch,
                        })).collect::<Vec<_>>(),
                    }],
                },
            ],
        },
        {
            "id": "intercom", "name": "Intercom", "icon": "radio",
            "cards": [{
                "title": "Intercom", "icon": "radio",
                "fields": [
                    { "key": "intercom", "type": "select", "label": w("Mode", "Mode"), "value": s.intercom,
                      "hint": w("Matrix: each channel's ports go to the intercom matrix. Built in: Talk and Listen in Call.",
                                "Matrice : les ports de chaque canal vont à la matrice d'ordres. Intégré : Parler et Écouter dans Call."),
                      "options": [opt("matrix", w("Matrix", "Matrice")), opt("builtin", w("Built in", "Intégré"))] },
                    { "key": "talkThreshold", "type": "number", "label": w("“The control room is talking” threshold", "Seuil « La régie vous parle »"),
                      "value": s.talk_threshold, "min": -70, "max": -10, "step": 1, "unit": "dBFS" },
                ],
            }],
        },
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
                        c.output = text(&r["output"]);
                        c.ret_video = text(&r["retVideo"]);
                        c.ret_audio = text(&r["retAudio"]);
                        c.tsl = num(&r["tsl"]).unwrap_or(0.0).max(0.0) as u32;
                    } else {
                        c.mx_rx = text(&r["mxRx"]);
                        c.mx_rx_ch = num(&r["mxRxCh"]).unwrap_or(1.0).max(1.0) as u32;
                        c.mx_tx = text(&r["mxTx"]);
                        c.mx_tx_ch = num(&r["mxTxCh"]).unwrap_or(1.0).max(1.0) as u32;
                    }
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
        assert_eq!(s.channels[0].output, "2110:c1");
        assert_eq!(s.channels[0].tsl, 3);
        assert_eq!((s.channels[0].mx_rx_ch, s.channels[0].mx_tx_ch), (4, 2));
        assert!(s.builtin());
        assert_eq!(
            (s.relay, s.turn_port, s.tls_mode.as_str()),
            (false, 3479, "files")
        );
        assert_eq!(s.smtp_pass, "s3cret");
        assert_eq!(s.public_url, "https://call.exemple.fr");
        assert_eq!(s.rate(), (50, 1));
        let bad = json!({ "publicUrl": "call.exemple.fr" });
        assert!(apply(&mut s, bad.as_object().unwrap(), true).is_err());
        let bad = json!({ "publicBind": "dmz" });
        assert!(apply(&mut s, bad.as_object().unwrap(), false).is_err());
        let bad = json!({ "publicIp": "x.y" });
        assert!(apply(&mut s, bad.as_object().unwrap(), false).is_err());
    }
}
