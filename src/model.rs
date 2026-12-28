//! La logique de la régie, sans réseau ni média : les invitations et leurs jetons, les invités
//! connectés et leurs tests, les quatre canaux, la file d'attente, le glisser-déposer (avec
//! échange), la connexion automatique en fin de test.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Le nombre de canaux.
pub const CHANNELS: usize = 4;

pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Direct (un canal vers l'antenne) ou Off (entretien enregistré avec un journaliste).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Direct,
    Off,
}

/// Le format de l'image d'un canal : 16:9 (téléphone à l'horizontale) ou 9:16 (à la verticale).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Fmt {
    #[default]
    #[serde(rename = "16:9")]
    Wide,
    #[serde(rename = "9:16")]
    Tall,
}

impl Fmt {
    /// L'orientation attendue du téléphone.
    pub fn portrait(self) -> bool {
        self == Fmt::Tall
    }
}

/// Le tally d'un canal, donné par la régie (TSL ou l'API locale).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Tally {
    #[default]
    Off,
    Pvw,
    Pgm,
}

/// Le résultat d'un test de l'invité.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum Check {
    #[default]
    Todo,
    Ok,
    Warn,
    Fail,
}

impl Check {
    pub fn parse(s: &str) -> Option<Check> {
        Some(match s {
            "ok" => Check::Ok,
            "warn" => Check::Warn,
            "fail" => Check::Fail,
            "todo" => Check::Todo,
            _ => return None,
        })
    }

    fn passed(self) -> bool {
        matches!(self, Check::Ok | Check::Warn)
    }
}

/// Les tests de l'invité : caméra, micro, son, réseau.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(default)]
pub struct Tests {
    pub cam: Check,
    pub mic: Check,
    pub spk: Check,
    pub net: Check,
}

impl Tests {
    pub fn set(&mut self, k: &str, v: Check) -> bool {
        let slot = match k {
            "cam" => &mut self.cam,
            "mic" => &mut self.mic,
            "spk" => &mut self.spk,
            "net" => &mut self.net,
            _ => return false,
        };
        *slot = v;
        true
    }

    /// Fini : caméra, micro et son validés, réseau mesuré (même faible).
    pub fn done(&self) -> bool {
        self.cam.passed() && self.mic.passed() && self.spk.passed() && self.net != Check::Todo
    }
}

/// La qualité du réseau d'après les mesures de l'invité.
pub fn net_quality(kbps: f64, rtt_ms: f64, loss_pct: f64) -> Check {
    if kbps < 300.0 || loss_pct > 10.0 || rtt_ms > 600.0 {
        Check::Fail
    } else if kbps < 1000.0 || loss_pct > 2.0 || rtt_ms > 200.0 {
        Check::Warn
    } else {
        Check::Ok
    }
}

/// Une invitation : un lien à jeton, pour une émission, une heure, un canal voulu. Trois heures
/// la règlent : l'envoi de l'e-mail (tout de suite ou programmé), l'ouverture du lien et sa
/// fermeture. Révoquée, elle ne vaut plus rien.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Invite {
    pub id: String,
    /// Le secret du lien (jamais montré hors de la régie).
    pub token: String,
    pub name: String,
    /// Sa fonction (« Maire de Lyon »).
    pub role: String,
    pub email: String,
    pub kind: Kind,
    /// L'émission.
    pub show: String,
    /// L'heure d'antenne (ms), s'il y en a une.
    pub air: Option<u64>,
    /// 0 : en attente ; 1 à 4 : le canal où il part seul à la fin de son test.
    pub target: u8,
    pub fmt: Fmt,
    pub created: u64,
    /// L'envoi programmé de l'e-mail (ms) ; None : aucun envoi prévu.
    pub send_at: Option<u64>,
    /// Le lien s'ouvre et se ferme (ms).
    pub opens: u64,
    #[serde(alias = "expires")]
    pub closes: u64,
    pub revoked: Option<u64>,
    /// Qui l'a créée (une personne, ou un plugin : « newsroom »).
    pub by: String,
    /// Une référence libre de celui qui l'a créée (l'élément du conducteur…).
    pub ext: String,
    /// L'e-mail envoyé (heure), ou son erreur, et les essais.
    pub mailed: Option<u64>,
    pub mail_error: Option<String>,
    pub mail_tries: u32,
    /// Première connexion de l'invité.
    pub seen: Option<u64>,
}

impl Invite {
    /// Le lien marche-t-il à cette heure ?
    pub fn valid(&self, now: u64) -> bool {
        self.revoked.is_none() && now >= self.opens && now < self.closes
    }

    /// L'e-mail est-il à envoyer maintenant (l'heure venue, le lien pas encore fermé) ? Après
    /// un échec, on réessaie : 1 min, 5 min, 15 min, puis toutes les 30 min, 6 fois au plus.
    pub fn mail_due(&self, now: u64) -> bool {
        let Some(at) = self.send_at else { return false };
        if self.mailed.is_some() || self.revoked.is_some() || self.email.is_empty() {
            return false;
        }
        if now < at || now >= self.closes || self.mail_tries >= 6 {
            return false;
        }
        now >= at + backoff_total(self.mail_tries)
    }
}

/// L'attente cumulée avant le n-ième essai (minutes : 0, 1, 6, 21, 51, 81).
fn backoff_total(tries: u32) -> u64 {
    [0u64, 1, 6, 21, 51, 81][tries.min(5) as usize] * 60_000
}

/// L'heure locale du serveur (fuseau `TZ`, celui du Core) : année, mois, jour, heure, minute.
pub fn local(ms: u64) -> (i32, u32, u32, u32, u32) {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r écrit dans `tm`, qui nous appartient.
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    (
        tm.tm_year + 1900,
        tm.tm_mon as u32 + 1,
        tm.tm_mday as u32,
        tm.tm_hour as u32,
        tm.tm_min as u32,
    )
}

/// La fin du jour local de `ms` (23:59:59).
pub fn end_of_day(ms: u64) -> u64 {
    let t = (ms / 1000) as libc::time_t;
    // SAFETY: localtime_r et mktime sur notre `tm`.
    let e = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm.tm_hour = 23;
        tm.tm_min = 59;
        tm.tm_sec = 59;
        tm.tm_isdst = -1;
        libc::mktime(&mut tm)
    };
    if e <= 0 {
        ms
    } else {
        e as u64 * 1000
    }
}

/// « 09/12 à 20:55 » (ou « 20:55 » le jour même de `today`).
pub fn when(ms: u64, today: u64) -> String {
    let (y, mo, d, h, mi) = local(ms);
    let (ty, tmo, td, _, _) = local(today);
    if (y, mo, d) == (ty, tmo, td) {
        format!("{h:02}:{mi:02}")
    } else {
        format!("{d:02}/{mo:02}/{y} à {h:02}:{mi:02}")
    }
}

/// Un jeton : 32 octets aléatoires en base64 (sans `+/=`), 43 caractères.
pub fn token() -> String {
    use base64::Engine;
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("random");
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

/// Un identifiant court (10 lettres et chiffres).
pub fn short_id() -> String {
    const A: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut b = [0u8; 10];
    getrandom::fill(&mut b).expect("random");
    b.iter().map(|x| A[*x as usize % A.len()] as char).collect()
}

/// Un jeton a-t-il la forme d'un jeton (avant de chercher) ?
pub fn token_shape(t: &str) -> bool {
    t.len() == 43
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Comparaison sans fuite de temps.
pub fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// L'invité peut-il entrer (ou revenir : `here`, il est déjà là) ? L'heure de fermeture empêche
/// d'entrer, pas de rester ni de revenir après un rechargement de la page.
pub fn admit<'a>(
    invites: &'a [Invite],
    t: &str,
    now: u64,
    here: impl Fn(&str) -> bool,
) -> Result<&'a Invite, &'static str> {
    match find_token(invites, t, now) {
        Err("expired") => invites
            .iter()
            .find(|i| same(&i.token, t) && here(&i.id))
            .ok_or("expired"),
        r => r,
    }
}

/// L'invitation d'un jeton, si elle vaut encore.
pub fn find_token<'a>(
    invites: &'a [Invite],
    t: &str,
    now: u64,
) -> Result<&'a Invite, &'static str> {
    if !token_shape(t) {
        return Err("unknown");
    }
    let i = invites
        .iter()
        .find(|i| same(&i.token, t))
        .ok_or("unknown")?;
    if i.revoked.is_some() {
        return Err("revoked");
    }
    if now < i.opens {
        return Err("early");
    }
    if now >= i.closes {
        return Err("expired");
    }
    Ok(i)
}

/// Les réglages de l'équipement de l'invité, pilotés par la régie.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Equipment {
    pub cam_id: String,
    pub mic_id: String,
    /// « 720p » ou « 1080p ».
    pub quality: String,
    pub zoom: Option<f64>,
    pub exposure: Option<f64>,
    /// Gain du micro chez l'invité (1 : tel quel).
    pub gain: f64,
    pub torch: bool,
    pub aec: bool,
    pub ns: bool,
}

impl Default for Equipment {
    fn default() -> Self {
        Equipment {
            cam_id: String::new(),
            mic_id: String::new(),
            quality: "1080p".into(),
            zoom: None,
            exposure: None,
            gain: 1.0,
            torch: false,
            aec: true,
            ns: true,
        }
    }
}

/// Un appareil de l'invité.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DeviceInfo {
    pub id: String,
    pub label: String,
}

/// Ce que l'appareil de l'invité sait faire.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Caps {
    pub cams: Vec<DeviceInfo>,
    pub mics: Vec<DeviceInfo>,
    /// [min, max, pas]
    pub zoom: Option<[f64; 3]>,
    pub exposure: Option<[f64; 3]>,
    pub torch: bool,
}

/// Les mesures du réseau de l'invité.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq)]
#[serde(default)]
pub struct NetStats {
    pub kbps: f64,
    pub rtt: f64,
    pub loss: f64,
    pub w: u32,
    pub h: u32,
}

/// Où est un invité connecté.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "lowercase", tag = "at", content = "n")]
pub enum Place {
    #[default]
    Wait,
    Ch(u8),
    Off,
}

/// Un invité connecté.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Guest {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    pub show: String,
    /// iPhone, Android, Mac, PC…
    pub device: String,
    pub phone: bool,
    pub tests: Tests,
    pub ready: bool,
    pub stats: NetStats,
    pub net: Check,
    pub portrait: bool,
    pub cam: bool,
    pub mic: bool,
    /// Une demande d'allumage en attente de son accord (« cam » ou « mic »).
    pub asking: Vec<String>,
    pub eq: Equipment,
    pub caps: Caps,
    pub since: u64,
    pub place: Place,
    /// Le canal où il part seul à la fin de son test (de l'invitation).
    pub auto: Option<u8>,
    pub fmt: Fmt,
    /// Il passe par Strata Gate.
    pub gate: bool,
    /// Le lien WebRTC est établi.
    pub linked: bool,
    /// Sa page ne répond plus depuis cet instant (rechargée, réseau perdu) ; sa place l'attend.
    pub away: Option<u64>,
    /// Quand il est revenu.
    #[serde(skip)]
    pub back: u64,
}

/// Un canal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Channel {
    pub guest: Option<String>,
    pub fmt: Fmt,
    /// Gain en dB (−40 à +12).
    pub gain: f32,
    pub mute: bool,
    pub tally: Tally,
}

impl Default for Channel {
    fn default() -> Self {
        Channel {
            guest: None,
            fmt: Fmt::Wide,
            gain: 0.0,
            mute: false,
            tally: Tally::Off,
        }
    }
}

pub const GAIN_MIN: f32 = -40.0;
pub const GAIN_MAX: f32 = 12.0;

/// La régie : les canaux, la file d'attente, les invités connectés.
#[derive(Clone, Debug, Default)]
pub struct Board {
    pub channels: [Channel; CHANNELS],
    /// Les invités Direct prêts ou en test, dans l'ordre de la file.
    pub waiting: Vec<String>,
    pub guests: BTreeMap<String, Guest>,
}

/// Où déposer un invité : la file (0) ou un canal (1 à 4).
pub type Dest = u8;

/// Ce qu'un déplacement a changé : les canaux dont l'invité a changé.
#[derive(Debug, Default, PartialEq)]
pub struct Moved {
    pub channels: Vec<u8>,
}

impl Board {
    /// Le canal d'un invité (1 à 4).
    pub fn channel_of(&self, id: &str) -> Option<u8> {
        self.channels
            .iter()
            .position(|c| c.guest.as_deref() == Some(id))
            .map(|i| i as u8 + 1)
    }

    /// L'invité d'un canal (1 à 4).
    pub fn on(&self, n: u8) -> Option<&Guest> {
        let c = self.channels.get((n as usize).checked_sub(1)?)?;
        self.guests.get(c.guest.as_deref()?)
    }

    /// Un invité arrive (ou revient) : dans la file (Direct) ou dans l'Off.
    pub fn join(&mut self, mut g: Guest) {
        let id = g.id.clone();
        self.remove(&id);
        g.place = if g.kind == Kind::Off {
            Place::Off
        } else {
            Place::Wait
        };
        if g.kind == Kind::Direct {
            self.waiting.push(id.clone());
        }
        self.guests.insert(id, g);
    }

    /// Sa page ne répond plus : il garde sa place, son canal et ses tests.
    pub fn leave_open(&mut self, id: &str, now: u64) {
        if let Some(g) = self.guests.get_mut(id) {
            g.away = Some(now);
            g.linked = false;
        }
    }

    /// Il revient sur la même invitation : tout est comme il l'a laissé. Faux : il n'était pas là.
    pub fn come_back(&mut self, id: &str, device: &str, phone: bool, now: u64) -> bool {
        let Some(g) = self.guests.get_mut(id) else {
            return false;
        };
        g.away = None;
        g.back = now;
        g.device = device.to_string();
        g.phone = phone;
        true
    }

    /// Un invité part : son canal se libère.
    pub fn remove(&mut self, id: &str) -> Moved {
        let mut m = Moved::default();
        if let Some(n) = self.channel_of(id) {
            self.channels[n as usize - 1].guest = None;
            m.channels.push(n);
        }
        self.waiting.retain(|w| w != id);
        self.guests.remove(id);
        m
    }

    fn set_place(&mut self, id: &str, p: Place) {
        if let Some(g) = self.guests.get_mut(id) {
            g.place = p;
        }
    }

    /// Glisser-déposer : un invité vers la file (0) ou un canal (1 à 4). Un canal occupé échange :
    /// son invité prend la place d'où vient celui qu'on dépose (l'autre canal, ou la file).
    pub fn place(&mut self, id: &str, dest: Dest) -> Result<Moved, &'static str> {
        let g = self
            .guests
            .get(id)
            .ok_or("Cet invité n'est plus connecté")?;
        if g.kind != Kind::Direct {
            return Err("Un invité Off ne va pas sur un canal");
        }
        if dest as usize > CHANNELS {
            return Err("Ce canal n'existe pas");
        }
        let from = self.channel_of(id);
        let mut m = Moved::default();
        if dest == 0 {
            if let Some(f) = from {
                self.channels[f as usize - 1].guest = None;
                self.waiting.retain(|w| w != id);
                self.waiting.insert(0, id.to_string());
                self.set_place(id, Place::Wait);
                m.channels.push(f);
            }
            return Ok(m);
        }
        if from == Some(dest) {
            return Ok(m);
        }
        let prev = self.channels[dest as usize - 1].guest.take();
        match from {
            Some(f) => {
                self.channels[f as usize - 1].guest = prev.clone();
                if let Some(p) = &prev {
                    self.set_place(p, Place::Ch(f));
                }
                m.channels.push(f);
            }
            None => {
                let pos = self.waiting.iter().position(|w| w == id).unwrap_or(0);
                self.waiting.retain(|w| w != id);
                if let Some(p) = &prev {
                    self.waiting.insert(pos.min(self.waiting.len()), p.clone());
                    self.set_place(p, Place::Wait);
                }
            }
        }
        self.channels[dest as usize - 1].guest = Some(id.to_string());
        if let Some(g) = self.guests.get_mut(id) {
            g.place = Place::Ch(dest);
            // Placé à la main : la connexion automatique ne joue plus.
            g.auto = None;
        }
        m.channels.push(dest);
        Ok(m)
    }

    /// Les tests de l'invité ont changé : prêt quand tout est passé ; s'il a un canal voulu et
    /// libre, il y part seul. Rend le canal pris.
    pub fn tested(&mut self, id: &str) -> Option<u8> {
        let g = self.guests.get_mut(id)?;
        let was = g.ready;
        g.ready = g.tests.done();
        if was || !g.ready || g.place != Place::Wait {
            return None;
        }
        let n = g.auto?;
        // Jamais à l'antenne tout seul : un canal pris ou à l'antenne (tally rouge), il attend.
        if n == 0 || n as usize > CHANNELS {
            return None;
        }
        let c = &self.channels[n as usize - 1];
        if c.guest.is_some() || c.tally == Tally::Pgm {
            return None;
        }
        self.place(id, n).ok()?;
        Some(n)
    }

    /// Raccrocher un canal : son invité part.
    pub fn hang(&mut self, n: u8) -> Option<String> {
        let c = self.channels.get_mut((n as usize).checked_sub(1)?)?;
        let id = c.guest.take()?;
        self.waiting.retain(|w| w != &id);
        self.guests.remove(&id);
        Some(id)
    }

    /// Le canal qu'attend un invité de la file (pour l'afficher sur le canal libre).
    pub fn awaited(&self, n: u8) -> Option<&Guest> {
        self.waiting
            .iter()
            .filter_map(|w| self.guests.get(w))
            .find(|g| g.auto == Some(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(id: &str) -> Guest {
        Guest {
            id: id.into(),
            name: id.into(),
            ..Guest::default()
        }
    }

    fn passed() -> Tests {
        Tests {
            cam: Check::Ok,
            mic: Check::Ok,
            spk: Check::Ok,
            net: Check::Warn,
        }
    }

    #[test]
    fn drag_and_drop_with_swap() {
        let mut b = Board::default();
        for id in ["a", "b", "c"] {
            b.join(guest(id));
        }
        assert_eq!(b.waiting, ["a", "b", "c"]);
        // File → canal libre.
        assert_eq!(b.place("a", 1).unwrap().channels, [1]);
        assert_eq!(b.channel_of("a"), Some(1));
        assert_eq!(b.waiting, ["b", "c"]);
        // File → canal occupé : échange avec la file, à la place de celui qu'on dépose.
        b.place("c", 1).unwrap();
        assert_eq!(b.channel_of("c"), Some(1));
        assert_eq!(b.waiting, ["b", "a"]);
        assert_eq!(b.guests["a"].place, Place::Wait);
        // Canal → canal libre, puis canal → canal occupé (échange).
        b.place("b", 2).unwrap();
        let m = b.place("c", 2).unwrap();
        assert_eq!(m.channels, [1, 2]);
        assert_eq!((b.channel_of("c"), b.channel_of("b")), (Some(2), Some(1)));
        assert_eq!(b.guests["b"].place, Place::Ch(1));
        // Même canal : rien.
        assert!(b.place("c", 2).unwrap().channels.is_empty());
        // Retour en attente : en tête de file.
        assert_eq!(b.place("c", 0).unwrap().channels, [2]);
        assert_eq!(b.waiting, ["c", "a"]);
        assert!(b.channels[1].guest.is_none());
        assert!(b.place("zz", 1).is_err());
        assert!(b.place("a", 5).is_err());
    }

    #[test]
    fn a_reload_keeps_the_place_the_tests_and_the_channel() {
        let mut b = Board::default();
        b.join(Guest {
            tests: passed(),
            ready: true,
            linked: true,
            ..guest("a")
        });
        b.place("a", 2).unwrap();
        b.leave_open("a", 7);
        assert_eq!(b.channel_of("a"), Some(2));
        let g = &b.guests["a"];
        assert!(g.away == Some(7) && !g.linked && g.ready);
        assert!(b.come_back("a", "Mac", false, 9));
        let g = &b.guests["a"];
        assert!(g.away.is_none() && g.ready && g.device == "Mac");
        assert_eq!(b.channel_of("a"), Some(2));
        // Raccroché pendant son absence : il recommence.
        b.leave_open("a", 8);
        b.hang(2);
        assert!(!b.come_back("a", "Mac", false, 9));
    }

    #[test]
    fn the_closing_time_does_not_stop_a_guest_from_coming_back() {
        let token = "t".repeat(43);
        let l = [Invite {
            id: "i".into(),
            token: token.clone(),
            opens: 10,
            closes: 20,
            ..Invite::default()
        }];
        assert_eq!(admit(&l, &token, 25, |_| false).err(), Some("expired"));
        assert_eq!(admit(&l, &token, 25, |i| i == "i").unwrap().id, "i");
        assert_eq!(admit(&l, &token, 5, |_| true).err(), Some("early"));
        let mut r = l.clone();
        r[0].revoked = Some(12);
        assert_eq!(admit(&r, &token, 15, |_| true).err(), Some("revoked"));
    }

    #[test]
    fn off_guests_stay_off_the_channels() {
        let mut b = Board::default();
        b.join(Guest {
            kind: Kind::Off,
            ..guest("o")
        });
        assert!(b.waiting.is_empty());
        assert_eq!(b.guests["o"].place, Place::Off);
        assert!(b.place("o", 1).is_err());
    }

    #[test]
    fn auto_connect_when_the_test_is_over() {
        let mut b = Board::default();
        b.join(Guest {
            auto: Some(4),
            ..guest("t")
        });
        assert_eq!(b.awaited(4).map(|g| g.id.as_str()), Some("t"));
        assert_eq!(b.tested("t"), None);
        b.guests.get_mut("t").unwrap().tests = passed();
        assert_eq!(b.tested("t"), Some(4));
        assert_eq!(b.channel_of("t"), Some(4));
        assert!(b.guests["t"].auto.is_none());
        // Déjà prêt : rien de plus.
        assert_eq!(b.tested("t"), None);
    }

    #[test]
    fn auto_connect_waits_when_the_channel_is_taken() {
        let mut b = Board::default();
        b.join(guest("x"));
        b.place("x", 2).unwrap();
        b.join(Guest {
            auto: Some(2),
            tests: passed(),
            ..guest("y")
        });
        assert_eq!(b.tested("y"), None);
        assert!(b.guests["y"].ready);
        assert_eq!(b.waiting, ["y"]);
        // Placé à la main ailleurs : l'automatique est oublié.
        b.place("y", 3).unwrap();
        assert!(b.guests["y"].auto.is_none());
    }

    #[test]
    fn hang_up_and_leave() {
        let mut b = Board::default();
        b.join(guest("a"));
        b.place("a", 3).unwrap();
        assert_eq!(b.hang(3).as_deref(), Some("a"));
        assert!(b.guests.is_empty() && b.channels[2].guest.is_none());
        assert_eq!(b.hang(3), None);
        assert_eq!(b.hang(9), None);
        b.join(guest("b"));
        b.place("b", 1).unwrap();
        assert_eq!(b.remove("b").channels, [1]);
        // Revenir (nouvelle connexion) : de nouveau dans la file, une seule fois.
        b.join(guest("c"));
        b.join(guest("c"));
        assert_eq!(b.waiting, ["c"]);
    }

    #[test]
    fn tests_and_network() {
        let mut t = Tests::default();
        assert!(!t.done());
        assert!(t.set("cam", Check::Ok) && t.set("mic", Check::Ok) && t.set("spk", Check::Ok));
        assert!(!t.set("x", Check::Ok));
        assert!(!t.done());
        t.set("net", Check::Warn);
        assert!(t.done());
        t.set("spk", Check::Fail);
        assert!(!t.done());
        assert_eq!(net_quality(4000.0, 60.0, 0.0), Check::Ok);
        assert_eq!(net_quality(800.0, 60.0, 0.0), Check::Warn);
        assert_eq!(net_quality(4000.0, 250.0, 0.5), Check::Warn);
        assert_eq!(net_quality(200.0, 60.0, 0.0), Check::Fail);
        assert_eq!(net_quality(4000.0, 60.0, 15.0), Check::Fail);
        assert_eq!(Check::parse("warn"), Some(Check::Warn));
        assert_eq!(Check::parse("?"), None);
    }

    #[test]
    fn tokens() {
        let t = token();
        assert_eq!(t.len(), 43);
        assert!(token_shape(&t));
        assert_ne!(t, token());
        assert!(!token_shape("abc"));
        assert!(!token_shape(&format!("{}!", &t[..42])));
        assert_eq!(short_id().len(), 10);
        let mut inv = vec![Invite {
            id: "i".into(),
            token: t.clone(),
            opens: 5,
            closes: 1000,
            ..Invite::default()
        }];
        assert_eq!(find_token(&inv, &t, 10).unwrap().id, "i");
        assert_eq!(find_token(&inv, &t, 1).unwrap_err(), "early");
        assert_eq!(find_token(&inv, &t, 1000).unwrap_err(), "expired");
        inv[0].revoked = Some(20);
        assert_eq!(find_token(&inv, &t, 10).unwrap_err(), "revoked");
        assert!(!inv[0].valid(10));
        assert_eq!(find_token(&inv, &token(), 10).unwrap_err(), "unknown");
        assert_eq!(find_token(&inv, "court", 10).unwrap_err(), "unknown");
        assert!(same("abc", "abc") && !same("abc", "abd") && !same("abc", "ab"));
    }

    #[test]
    fn scheduled_mail() {
        let m = 60_000;
        let mut i = Invite {
            email: "a@b.fr".into(),
            send_at: Some(10 * m),
            opens: 0,
            closes: 100 * m,
            ..Invite::default()
        };
        assert!(!i.mail_due(9 * m));
        assert!(i.mail_due(10 * m));
        // Manqué pendant un arrêt : rattrapé tant que le lien n'est pas fermé.
        assert!(i.mail_due(60 * m));
        assert!(!i.mail_due(100 * m));
        // Un échec : on réessaie 1 min plus tard, puis 5…
        i.mail_tries = 1;
        assert!(!i.mail_due(10 * m + 30_000));
        assert!(i.mail_due(11 * m));
        i.mail_tries = 2;
        assert!(!i.mail_due(15 * m) && i.mail_due(16 * m));
        i.mail_tries = 6;
        assert!(!i.mail_due(99 * m));
        i.mail_tries = 0;
        i.mailed = Some(10 * m);
        assert!(!i.mail_due(20 * m));
        i.mailed = None;
        i.revoked = Some(1);
        assert!(!i.mail_due(20 * m));
        i.revoked = None;
        i.send_at = None;
        assert!(!i.mail_due(20 * m));
        // Le serde garde les anciennes invitations (« expires »).
        let old: Invite =
            serde_json::from_value(serde_json::json!({"id": "x", "expires": 7})).unwrap();
        assert_eq!(old.closes, 7);
    }

    #[test]
    fn never_on_air_alone() {
        let mut b = Board::default();
        b.channels[0].tally = Tally::Pgm;
        b.join(Guest {
            auto: Some(1),
            tests: passed(),
            ..guest("p")
        });
        assert_eq!(b.tested("p"), None);
        assert_eq!(b.waiting, ["p"]);
        b.channels[1].tally = Tally::Pvw;
        b.join(Guest {
            auto: Some(2),
            tests: passed(),
            ..guest("q")
        });
        assert_eq!(b.tested("q"), Some(2));
    }

    #[test]
    fn serialized_names() {
        assert_eq!(serde_json::to_value(Fmt::Tall).unwrap(), "9:16");
        assert_eq!(
            serde_json::to_value(Place::Ch(2)).unwrap(),
            serde_json::json!({"at": "ch", "n": 2})
        );
        assert_eq!(
            serde_json::to_value(Place::Wait).unwrap(),
            serde_json::json!({"at": "wait"})
        );
        assert!(Fmt::Tall.portrait() && !Fmt::Wide.portrait());
    }
}
