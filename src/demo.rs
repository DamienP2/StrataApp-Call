//! Le mode démo (`STRATA_CALL_DEMO=1`) : quatre canaux, des invités en attente et en test, des
//! vumètres, des images dessinées, un entretien Off et ses enregistrements ; sans caméra, sans
//! réseau, sans Core. Un invité finit son test au bout de quelques secondes et part seul sur
//! son canal ; une caméra rallumée est acceptée par l'invité au bout de 2 s.
use serde_json::json;
use std::sync::{Arc, Mutex};

use crate::{
    hub::Recording,
    model::{
        now_ms, short_id, token, Check, Equipment, Fmt, Guest, Invite, Kind, NetStats, Tally,
        Tests, CHANNELS,
    },
    App,
};

/// Un invité dessiné : teintes du fond, peau, cheveux, vêtement.
struct Look {
    id: &'static str,
    name: &'static str,
    device: &'static str,
    h: (u32, u32),
    skin: &'static str,
    hair: &'static str,
    shirt: &'static str,
}

const LOOKS: [Look; 7] = [
    Look {
        id: "claire",
        name: "Claire Martin",
        device: "Mac",
        h: (210, 250),
        skin: "#c9a48a",
        hair: "#3b2a20",
        shirt: "#4b5d8f",
    },
    Look {
        id: "marc",
        name: "Marc Dubois",
        device: "iPhone",
        h: (30, 10),
        skin: "#e0b9a0",
        hair: "#8a6a4a",
        shirt: "#2f3b33",
    },
    Look {
        id: "sofia",
        name: "Sofia Rossi",
        device: "PC",
        h: (280, 300),
        skin: "#b88468",
        hair: "#1a1412",
        shirt: "#7a3b4a",
    },
    Look {
        id: "karim",
        name: "Karim Benali",
        device: "Android",
        h: (160, 190),
        skin: "#9a6a50",
        hair: "#141010",
        shirt: "#3c3c3c",
    },
    Look {
        id: "julie",
        name: "Julie Petit",
        device: "iPhone",
        h: (200, 220),
        skin: "#e8c4aa",
        hair: "#c49a5a",
        shirt: "#5a4a7a",
    },
    Look {
        id: "thomas",
        name: "Thomas Leroy",
        device: "PC",
        h: (100, 130),
        skin: "#d8b090",
        hair: "#4a3020",
        shirt: "#2a4a6a",
    },
    Look {
        id: "paul",
        name: "Paul Girard",
        device: "Mac",
        h: (40, 60),
        skin: "#c99a7a",
        hair: "#5a5a5a",
        shirt: "#3a4a3a",
    },
];

const JOURNALIST: Look = Look {
    id: "journalist",
    name: "",
    device: "",
    h: (190, 220),
    skin: "#d8b090",
    hair: "#2a1f1a",
    shirt: "#33405a",
};

/// Aujourd'hui à HH:MM (heure locale).
fn today_at(now: u64, hm: &str) -> u64 {
    let (h, m) = hm.split_once(':').unwrap_or(("20", "00"));
    let t = (now / 1000) as libc::time_t;
    // SAFETY: localtime_r et mktime sur notre `tm`.
    let e = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_hour = h.parse().unwrap_or(20);
        tm.tm_min = m.parse().unwrap_or(0);
        tm.tm_sec = 0;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm)
    };
    e.max(0) as u64 * 1000
}

fn role(id: &str) -> &'static str {
    match id {
        "claire" => "Maire de Lyon",
        "marc" => "Envoyé spécial",
        "sofia" => "Économiste",
        "karim" => "Médecin urgentiste",
        "julie" => "Avocate",
        "thomas" => "Député",
        "paul" => "Chef d'entreprise",
        _ => "",
    }
}

pub struct Demo {
    levels: Mutex<[f32; CHANNELS]>,
    rec: Mutex<Option<(u64, bool, String)>>,
    seed: Mutex<u64>,
    /// La source choisie pour une entrée (`<n>`, `a<n>`, `mx`).
    linked: Mutex<std::collections::BTreeMap<String, String>>,
}

fn person(l: &Look, vb: &str) -> String {
    let (h1, h2) = l.h;
    format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" preserveAspectRatio="xMidYMid slice"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="hsl({h1},30%,30%)"/><stop offset="1" stop-color="hsl({h2},30%,12%)"/></linearGradient></defs><rect x="-200" y="-200" width="600" height="600" fill="url(#g)"/><rect x="18" y="14" width="34" height="46" rx="3" fill="rgba(255,255,255,.06)"/><path d="M48 90c2-20 15-28 32-28s30 8 32 28Z" fill="{}"/><ellipse cx="80" cy="44" rx="15" ry="18" fill="{}"/><path d="M64 42c0-14 7-21 16-21s17 7 16 21c-3-7-8-10-16-10s-13 3-16 10Z" fill="{}"/></svg>"##,
        l.shirt, l.skin, l.hair
    )
}

fn look(id: &str) -> &'static Look {
    if id == "journalist" {
        return &JOURNALIST;
    }
    LOOKS.iter().find(|l| l.id == id).unwrap_or(&LOOKS[0])
}

impl Demo {
    pub fn new() -> Demo {
        Demo {
            levels: Mutex::new([-20.0; CHANNELS]),
            rec: Mutex::new(None),
            seed: Mutex::new(7),
            linked: Mutex::default(),
        }
    }

    fn rand(&self) -> f32 {
        let mut s = self.seed.lock().unwrap();
        *s = s
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        ((*s >> 33) as f32) / (1u64 << 31) as f32
    }

    /// Les invitations, les invités, les canaux et les enregistrements de la démo.
    pub fn populate(&self, app: &App) {
        let now = now_ms();
        let mk = |l: &Look, kind: Kind, show: &str, at: &str, target: u8, fmt: Fmt| Invite {
            id: l.id.into(),
            token: token(),
            name: l.name.into(),
            email: format!("{}@exemple.fr", l.id),
            kind,
            show: show.into(),
            role: role(l.id).into(),
            air: Some(today_at(now, at)),
            target,
            fmt,
            created: now - 3_600_000,
            send_at: Some(now - 3_500_000),
            opens: today_at(now, at).min(now) - 3_600_000,
            closes: today_at(now, at).max(now) + 2 * 3_600_000,
            by: "Régie".into(),
            mailed: Some(now - 3_500_000),
            seen: Some(now - 600_000),
            ..Invite::default()
        };
        let invites = vec![
            mk(
                &LOOKS[0],
                Kind::Direct,
                "France Soir",
                "20:55",
                1,
                Fmt::Wide,
            ),
            mk(
                &LOOKS[1],
                Kind::Direct,
                "France Soir",
                "20:55",
                2,
                Fmt::Tall,
            ),
            mk(
                &LOOKS[2],
                Kind::Direct,
                "France Soir",
                "21:10",
                3,
                Fmt::Wide,
            ),
            mk(&LOOKS[3], Kind::Direct, "Le Débat", "21:30", 0, Fmt::Wide),
            mk(&LOOKS[4], Kind::Direct, "Le Débat", "21:30", 0, Fmt::Wide),
            mk(&LOOKS[5], Kind::Direct, "Le Débat", "21:45", 4, Fmt::Wide),
            mk(&LOOKS[6], Kind::Off, "Économie", "18:30", 0, Fmt::Wide),
            Invite {
                mailed: None,
                seen: None,
                send_at: Some(now + 40 * 60_000),
                opens: now + 50 * 60_000,
                closes: today_at(now, "22:00").max(now + 50 * 60_000) + 2 * 3_600_000,
                ..mk(
                    &Look {
                        id: "ines",
                        name: "Inès Morel",
                        ..LOOKS[4]
                    },
                    Kind::Direct,
                    "Le Débat",
                    "22:00",
                    0,
                    Fmt::Wide,
                )
            },
            Invite {
                revoked: Some(now - 1_800_000),
                seen: None,
                ..mk(
                    &Look {
                        id: "hugo",
                        name: "Hugo Lambert",
                        ..LOOKS[5]
                    },
                    Kind::Direct,
                    "Le Débat",
                    "21:45",
                    0,
                    Fmt::Wide,
                )
            },
        ];
        let ok = Tests {
            cam: Check::Ok,
            mic: Check::Ok,
            spk: Check::Ok,
            net: Check::Ok,
        };
        let mut b = app.hub.board.lock().unwrap();
        *b = Default::default();
        for (i, inv) in invites.iter().enumerate().take(7) {
            let l = &LOOKS[i];
            let phone = l.device == "iPhone" || l.device == "Android";
            let (stats, net) = match l.id {
                "sofia" => (
                    NetStats {
                        kbps: 1600.0,
                        rtt: 190.0,
                        loss: 1.0,
                        w: 1280,
                        h: 720,
                    },
                    Check::Warn,
                ),
                "marc" => (
                    NetStats {
                        kbps: 3400.0,
                        rtt: 110.0,
                        loss: 0.0,
                        w: 1080,
                        h: 1920,
                    },
                    Check::Ok,
                ),
                _ => (
                    NetStats {
                        kbps: 4100.0,
                        rtt: 82.0,
                        loss: 0.0,
                        w: 1920,
                        h: 1080,
                    },
                    Check::Ok,
                ),
            };
            let testing = l.id == "thomas";
            let tests = if testing {
                Tests {
                    cam: Check::Ok,
                    mic: Check::Ok,
                    ..Tests::default()
                }
            } else {
                ok
            };
            b.join(Guest {
                id: inv.id.clone(),
                name: inv.name.clone(),
                kind: inv.kind,
                show: inv.show.clone(),
                device: l.device.into(),
                phone,
                tests,
                ready: !testing,
                stats,
                net,
                portrait: l.id == "marc",
                cam: l.id != "sofia",
                mic: true,
                eq: Equipment::default(),
                caps: crate::model::Caps {
                    cams: if phone {
                        vec![dev("front", "Avant"), dev("back", "Arrière")]
                    } else {
                        vec![dev("hd", "FaceTime HD"), dev("c920", "Logitech C920")]
                    },
                    mics: if phone {
                        vec![dev("phone", "Téléphone"), dev("ear", "Écouteurs")]
                    } else {
                        vec![dev("int", "Micro intégré"), dev("usb", "Casque USB")]
                    },
                    zoom: Some([1.0, 5.0, 0.1]),
                    exposure: Some([-2.0, 2.0, 0.1]),
                    torch: phone,
                },
                since: now - 600_000,
                auto: (inv.target > 0).then_some(inv.target),
                fmt: inv.fmt,
                linked: true,
                ..Guest::default()
            });
        }
        for (id, n) in [("claire", 1u8), ("marc", 2), ("sofia", 3)] {
            let _ = b.place(id, n);
        }
        b.channels[0] = crate::model::Channel {
            guest: Some("claire".into()),
            fmt: Fmt::Wide,
            gain: 0.0,
            mute: false,
            tally: Tally::Pgm,
        };
        b.channels[1] = crate::model::Channel {
            guest: Some("marc".into()),
            fmt: Fmt::Tall,
            gain: -2.0,
            mute: false,
            tally: Tally::Pgm,
        };
        b.channels[2] = crate::model::Channel {
            guest: Some("sofia".into()),
            fmt: Fmt::Wide,
            gain: -4.0,
            mute: false,
            tally: Tally::Pvw,
        };
        b.channels[3] = crate::model::Channel {
            guest: None,
            fmt: Fmt::Wide,
            gain: 0.0,
            mute: false,
            tally: Tally::Off,
        };
        drop(b);
        *app.hub.invites.lock().unwrap() = invites;
        {
            let mut st = app.off.st.lock().unwrap();
            st.guest = Some("paul".into());
        }
        let r = |guest: &str, ago: u64, secs: u64, mixed: bool| Recording {
            id: short_id(),
            guest: guest.into(),
            show: "Économie".into(),
            by: "Régie".into(),
            file: String::new(),
            mixed,
            start: now - ago,
            secs,
            bytes: secs * 600_000,
            send: None,
            send_id: None,
        };
        *app.hub.recordings.lock().unwrap() = vec![
            r("Paul Girard", 5_400_000, 1122, false),
            r("Inès Morel", 86_400_000 + 3_600_000, 1445, true),
            r("Hugo Lambert", 3 * 86_400_000, 591, true),
        ];
    }

    /// Les niveaux qui bougent, pour les canaux occupés.
    pub fn levels(&self) -> Vec<f32> {
        let mut l = self.levels.lock().unwrap();
        for x in l.iter_mut() {
            *x = (*x + (self.rand() - 0.5) * 12.0).clamp(-48.0, -3.0);
        }
        l.to_vec()
    }

    /// L'image d'un invité : de face (16:9), ou cadrée en 9:16 au centre d'un fond flou.
    pub fn picture(&self, id: &str, fmt: Fmt, cam: bool) -> String {
        if !cam {
            return r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 90"><rect width="160" height="90" fill="#0d0f16"/><g transform="translate(68 33) scale(1)" fill="none" stroke="#8a90ad" stroke-width="2" stroke-linecap="round"><path d="m2 2 20 20M10.7 6H14a2 2 0 0 1 2 2v3.3l1 1L22 9v6.5M16 16a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h2"/></g></svg>"##.into();
        }
        let l = look(id);
        if fmt == Fmt::Tall {
            let p = person(l, "50 0 60 90");
            let inner = p.trim_start_matches(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="50 0 60 90" preserveAspectRatio="xMidYMid slice">"#).trim_end_matches("</svg>");
            return format!(
                r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 90"><defs><filter id="b"><feGaussianBlur stdDeviation="5"/></filter></defs><g filter="url(#b)" opacity=".55"><svg viewBox="50 0 60 90" width="160" height="90" preserveAspectRatio="xMidYMid slice">{inner}</svg></g><svg x="54.7" y="0" width="50.6" height="90" viewBox="50 0 60 90" preserveAspectRatio="xMidYMid slice">{inner}</svg></svg>"##
            );
        }
        person(l, "0 0 160 90")
    }

    /// Le retour : un plateau.
    pub fn studio(&self) -> String {
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 160 90" preserveAspectRatio="xMidYMid slice"><defs><linearGradient id="st" x1="0" y1="0" x2="0" y2="1"><stop offset="0" stop-color="#1a2a5a"/><stop offset="1" stop-color="#0a1024"/></linearGradient></defs><rect x="-200" y="-200" width="600" height="600" fill="url(#st)"/><rect x="-200" y="60" width="600" height="230" fill="#0b1330"/><circle cx="120" cy="30" r="22" fill="#2b4aa8" opacity=".35"/><path d="M14 90c2-18 12-26 26-26s24 8 26 26Z" fill="#2c3550"/><ellipse cx="40" cy="50" rx="11" ry="13" fill="#d8b090"/><path d="M29 48c0-10 5-15 11-15s12 5 11 15c-2-5-6-7-11-7s-9 2-11 7Z" fill="#3a2a20"/><rect x="88" y="16" width="60" height="38" rx="2" fill="#0d1530" stroke="#2a3560"/><path d="M106 54c1-9 6-13 12-13s11 4 12 13Z" fill="#4b5d8f"/><ellipse cx="118" cy="35" rx="6" ry="7.5" fill="#c9a48a"/><path d="M111.5 34c0-6 3-9 6.5-9s7 3 6.5 9c-1.5-3-3.5-4-6.5-4s-5 1-6.5 4Z" fill="#3b2a20"/><rect x="-200" y="74" width="600" height="16" fill="rgba(225,29,72,.9)"/><text x="6" y="85" fill="#fff" font-size="7" font-weight="700" font-family="Inter,system-ui">CLAIRE MARTIN · LYON</text></svg>"##.into()
    }

    /// La source d'une entrée de Call (`<n>`, `a<n>`, `mx`) ; vide : aucune (le son : celui de
    /// l'image).
    pub fn source(&self, input: &str) -> String {
        if let Some(k) = self.linked.lock().unwrap().get(input) {
            return k.clone();
        }
        match input {
            "2" => "PGM".into(),
            "a2" => "N-1 Call 2".into(),
            "a1" | "a3" | "a4" => String::new(),
            crate::strata::MATRIX => "Intercom".into(),
            n => format!("Retour Call {n}"),
        }
    }

    pub fn link_input(&self, input: &str, source: &str) {
        self.linked
            .lock()
            .unwrap()
            .insert(input.into(), source.into());
    }

    /// Les sources à choisir.
    pub fn choices(&self) -> crate::core::Choices {
        let of = |l: &[&str]| {
            l.iter()
                .map(|x| crate::core::Choice {
                    key: x.to_string(),
                    label: x.to_string(),
                })
                .collect()
        };
        crate::core::Choices {
            picture: of(&[
                "PGM",
                "Retour Call 1",
                "Retour Call 2",
                "Retour Call 3",
                "Retour Call 4",
                "Kairos AUX 1",
                "NDI Plateau",
            ]),
            sound: of(&[
                "PGM",
                "N-1 Call 1",
                "N-1 Call 2",
                "N-1 Call 3",
                "N-1 Call 4",
                "Intercom",
            ]),
        }
    }

    pub fn output(&self, n: u8) -> String {
        format!("Call {n}")
    }

    pub fn hung(&self, _id: &str) {}

    /// La caméra ou le micro rallumés : l'invité accepte au bout de 2 s.
    pub fn device(&self, app: &Arc<App>, id: &str, k: &str, on: bool) {
        if !on {
            return;
        }
        let (a, id, k) = (app.clone(), id.to_string(), k.to_string());
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(2200)).await;
            if let Some(g) = a.hub.board.lock().unwrap().guests.get_mut(&id) {
                g.asking.retain(|x| x != &k);
                if k == "cam" {
                    g.cam = true;
                } else {
                    g.mic = true;
                }
            }
            a.changed();
        });
    }

    pub fn recording(&self) -> Option<(u64, bool)> {
        self.rec.lock().unwrap().as_ref().map(|r| (r.0, r.1))
    }

    pub fn record(&self, app: &App, on: bool, mixed: bool, by: &str) {
        let mut r = self.rec.lock().unwrap();
        match (on, r.take()) {
            (true, None) => *r = Some((now_ms(), mixed, by.to_string())),
            (true, Some(x)) => *r = Some(x),
            (false, Some((start, mixed, by))) => {
                let secs = now_ms().saturating_sub(start) / 1000;
                app.hub.recordings.lock().unwrap().insert(
                    0,
                    Recording {
                        id: short_id(),
                        guest: "Paul Girard".into(),
                        show: "Économie".into(),
                        by,
                        file: String::new(),
                        mixed,
                        start,
                        secs,
                        bytes: secs * 600_000,
                        send: None,
                        send_id: None,
                    },
                );
            }
            (false, None) => {}
        }
    }
}

fn dev(id: &str, label: &str) -> crate::model::DeviceInfo {
    crate::model::DeviceInfo {
        id: id.into(),
        label: label.into(),
    }
}

/// La vie de la démo : Thomas finit son test et part seul sur le canal 4.
pub async fn run(app: Arc<App>) {
    tokio::time::sleep(std::time::Duration::from_secs(9)).await;
    {
        let mut b = app.hub.board.lock().unwrap();
        if let Some(g) = b.guests.get_mut("thomas") {
            g.tests.spk = Check::Ok;
            g.tests.net = Check::Ok;
        }
        b.tested("thomas");
    }
    app.changed();
    let _ = json!(null);
}
