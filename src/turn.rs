//! Le relais TURN intégré (RFC 8656, ce qu'il faut aux navigateurs) : pour l'invité dont le
//! réseau ne laisse pas passer le chemin direct (UDP bloqué, CGNAT, proxy d'entreprise). En UDP et
//! en TCP sur son port (3478), en TLS sur le port HTTPS public (443, trié avec la page).
//!
//! - Identifiants temporaires (le « TURN REST » habituel) : `<expiration>:<invitation>`, le mot de
//!   passe est le HMAC-SHA1 de ce nom par un secret du serveur ; l'invitation doit encore valoir.
//! - Il ne relaie que vers Call lui-même : ses adresses (locale de l'interface publique, IP
//!   publique) et la plage de ports du média. Toute autre adresse est refusée (403) : ce n'est
//!   pas un relais ouvert.
//! - Les adresses relayées sont des ports éphémères sur l'adresse locale : rien à ouvrir de plus.
use base64::Engine;
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, RwLock,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UdpSocket,
    sync::mpsc,
};

const COOKIE: u32 = 0x2112_A442;

const BINDING: u16 = 0x001;
const ALLOCATE: u16 = 0x003;
const REFRESH: u16 = 0x004;
const SEND: u16 = 0x006;
const DATA: u16 = 0x007;
const CREATE_PERMISSION: u16 = 0x008;
const CHANNEL_BIND: u16 = 0x009;

const A_USERNAME: u16 = 0x0006;
const A_INTEGRITY: u16 = 0x0008;
const A_ERROR: u16 = 0x0009;
const A_CHANNEL: u16 = 0x000C;
const A_LIFETIME: u16 = 0x000D;
const A_PEER: u16 = 0x0012;
const A_DATA: u16 = 0x0013;
const A_REALM: u16 = 0x0014;
const A_NONCE: u16 = 0x0015;
const A_RELAYED: u16 = 0x0016;
const A_TRANSPORT: u16 = 0x0019;
const A_MAPPED: u16 = 0x0020;
const A_SOFTWARE: u16 = 0x8022;
const A_FINGERPRINT: u16 = 0x8028;

const PERMISSION: Duration = Duration::from_secs(300);
const CHANNEL: Duration = Duration::from_secs(600);
const MAX_PER_USER: usize = 8;
const MAX_ALLOCS: usize = 400;

/// Vers où le relais a le droit d'envoyer : Call lui-même.
#[derive(Clone, Debug)]
pub struct Policy {
    /// L'adresse locale de l'interface publique (où écoutent les liens).
    pub local: IpAddr,
    /// L'adresse publique (NAT 1:1), qu'un invité peut nommer.
    pub public: Option<IpAddr>,
    pub min: u16,
    pub max: u16,
    /// L'adresse locale n'est ni dite ni reconnue : seulement `public`.
    pub hidden: bool,
}

impl Policy {
    fn own(&self, ip: IpAddr) -> bool {
        (ip == self.local && !self.hidden) || Some(ip) == self.public
    }

    /// L'adresse relayée, telle que l'invité la voit.
    pub fn face(&self, relayed: SocketAddr) -> SocketAddr {
        match self.public {
            Some(ip) if self.hidden => SocketAddr::new(ip, relayed.port()),
            _ => relayed,
        }
    }

    /// L'adresse réelle d'un pair nommé par l'invité, s'il a le droit d'y aller.
    pub fn target(&self, peer: SocketAddr) -> Option<SocketAddr> {
        (self.own(peer.ip()) && (self.min..=self.max).contains(&peer.port()))
            .then(|| SocketAddr::new(self.local, peer.port()))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Proto {
    Udp,
    Tcp,
    Tls,
}

/// Par où répondre à un client.
#[derive(Clone)]
pub enum Tx {
    /// Une copie bloquante-non du socket : un envoi UDP n'attend pas la boucle tokio.
    Udp(Arc<std::net::UdpSocket>, SocketAddr),
    Stream(mpsc::UnboundedSender<Vec<u8>>),
}

impl Tx {
    fn send(&self, b: Vec<u8>) {
        match self {
            Tx::Udp(s, a) => {
                let _ = s.send_to(&b, *a);
            }
            Tx::Stream(t) => {
                let _ = t.send(b);
            }
        }
    }

    fn stream(&self) -> bool {
        matches!(self, Tx::Stream(_))
    }
}

struct Alloc {
    user: String,
    key: [u8; 16],
    relay: Arc<UdpSocket>,
    relay_tx: std::net::UdpSocket,
    expires: Mutex<Instant>,
    perms: Mutex<HashMap<IpAddr, Instant>>,
    /// Canal → pair (tel que l'invité le nomme), avec son échéance.
    channels: Mutex<HashMap<u16, (SocketAddr, Instant)>>,
    /// Port du pair → l'adresse sous laquelle l'invité le connaît.
    faces: Mutex<HashMap<u16, SocketAddr>>,
    stop: AtomicBool,
}

type Check = Box<dyn Fn(&str) -> bool + Send + Sync>;
type Log = Box<dyn Fn(IpAddr, &str, &str) + Send + Sync>;

pub struct Turn {
    secret: Vec<u8>,
    realm: String,
    policy: RwLock<Policy>,
    /// L'invitation vaut-elle encore ?
    allowed: Check,
    /// Le journal : (adresse, invitation, résultat).
    log: Log,
    allocs: Mutex<HashMap<(Proto, SocketAddr), Arc<Alloc>>>,
}

fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn hmac_sha1(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut m = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("hmac key");
    m.update(data);
    m.finalize().into_bytes().into()
}

/// Le mot de passe d'un nom temporaire.
pub fn password(secret: &[u8], user: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(hmac_sha1(secret, user.as_bytes()))
}

/// Des identifiants pour une invitation, jusqu'à `until` (secondes).
pub fn credentials(secret: &[u8], invite: &str, until: u64) -> (String, String) {
    let user = format!("{until}:{invite}");
    let pass = password(secret, &user);
    (user, pass)
}

fn crc32(b: &[u8]) -> u32 {
    let mut c = !0u32;
    for x in b {
        c ^= *x as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                (c >> 1) ^ 0xEDB8_8320
            } else {
                c >> 1
            };
        }
    }
    !c
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_be_bytes([b[i], b[i + 1]])
}

/// Un message STUN lu.
struct Msg<'a> {
    method: u16,
    class: u16,
    tid: [u8; 12],
    raw: &'a [u8],
    /// (type, début de l'attribut (en-tête), valeur).
    attrs: Vec<(u16, usize, &'a [u8])>,
}

impl<'a> Msg<'a> {
    fn parse(b: &'a [u8]) -> Option<Msg<'a>> {
        if b.len() < 20 || b[0] & 0xC0 != 0 {
            return None;
        }
        let typ = u16_at(b, 0);
        let len = u16_at(b, 2) as usize;
        if u32::from_be_bytes([b[4], b[5], b[6], b[7]]) != COOKIE
            || 20 + len > b.len()
            || !len.is_multiple_of(4)
        {
            return None;
        }
        let method = (typ & 0x000F) | ((typ & 0x00E0) >> 1) | ((typ & 0x3E00) >> 2);
        let class = ((typ & 0x0010) >> 4) | ((typ & 0x0100) >> 7);
        let mut tid = [0u8; 12];
        tid.copy_from_slice(&b[8..20]);
        let mut attrs = Vec::new();
        let mut i = 20;
        while i + 4 <= 20 + len {
            let t = u16_at(b, i);
            let l = u16_at(b, i + 2) as usize;
            if i + 4 + l > 20 + len {
                return None;
            }
            attrs.push((t, i, &b[i + 4..i + 4 + l]));
            i += 4 + l.div_ceil(4) * 4;
        }
        Some(Msg {
            method,
            class,
            tid,
            raw: &b[..20 + len],
            attrs,
        })
    }

    fn get(&self, t: u16) -> Option<&'a [u8]> {
        self.attrs.iter().find(|a| a.0 == t).map(|a| a.2)
    }

    fn text(&self, t: u16) -> Option<String> {
        self.get(t).map(|v| String::from_utf8_lossy(v).into_owned())
    }

    fn addr(&self, v: &[u8]) -> Option<SocketAddr> {
        xor_addr_parse(v, &self.tid)
    }

    /// Le MESSAGE-INTEGRITY est-il bon pour cette clé ?
    fn integrity(&self, key: &[u8]) -> bool {
        let Some((_, at, v)) = self.attrs.iter().find(|a| a.0 == A_INTEGRITY) else {
            return false;
        };
        if v.len() != 20 {
            return false;
        }
        let mut head = self.raw[..*at].to_vec();
        let l = (*at - 20 + 24) as u16;
        head[2..4].copy_from_slice(&l.to_be_bytes());
        hmac_sha1(key, &head)[..] == v[..]
    }
}

fn xor_addr_parse(v: &[u8], tid: &[u8; 12]) -> Option<SocketAddr> {
    if v.len() < 8 {
        return None;
    }
    let port = u16_at(v, 2) ^ (COOKIE >> 16) as u16;
    let ip = match v[1] {
        1 => {
            let c = COOKIE.to_be_bytes();
            IpAddr::from([v[4] ^ c[0], v[5] ^ c[1], v[6] ^ c[2], v[7] ^ c[3]])
        }
        2 if v.len() >= 20 => {
            let mut k = [0u8; 16];
            k[..4].copy_from_slice(&COOKIE.to_be_bytes());
            k[4..].copy_from_slice(tid);
            let mut a = [0u8; 16];
            for i in 0..16 {
                a[i] = v[4 + i] ^ k[i];
            }
            IpAddr::from(a)
        }
        _ => return None,
    };
    Some(SocketAddr::new(ip, port))
}

fn xor_addr(a: SocketAddr, tid: &[u8; 12]) -> Vec<u8> {
    let mut v = vec![0u8];
    let port = a.port() ^ (COOKIE >> 16) as u16;
    match a.ip() {
        IpAddr::V4(ip) => {
            v.push(1);
            v.extend(port.to_be_bytes());
            for (x, c) in ip.octets().iter().zip(COOKIE.to_be_bytes()) {
                v.push(x ^ c);
            }
        }
        IpAddr::V6(ip) => {
            v.push(2);
            v.extend(port.to_be_bytes());
            let mut k = [0u8; 16];
            k[..4].copy_from_slice(&COOKIE.to_be_bytes());
            k[4..].copy_from_slice(tid);
            for (x, c) in ip.octets().iter().zip(k) {
                v.push(x ^ c);
            }
        }
    }
    v
}

/// Un message à écrire.
struct Out {
    b: Vec<u8>,
}

impl Out {
    fn new(method: u16, class: u16, tid: &[u8; 12]) -> Out {
        let typ = (method & 0x000F)
            | ((method & 0x0070) << 1)
            | ((method & 0x0F80) << 2)
            | ((class & 1) << 4)
            | ((class & 2) << 7);
        let mut b = Vec::with_capacity(128);
        b.extend(typ.to_be_bytes());
        b.extend([0, 0]);
        b.extend(COOKIE.to_be_bytes());
        b.extend(tid);
        Out { b }
    }

    fn attr(mut self, t: u16, v: &[u8]) -> Out {
        self.b.extend(t.to_be_bytes());
        self.b.extend((v.len() as u16).to_be_bytes());
        self.b.extend(v);
        while !self.b.len().is_multiple_of(4) {
            self.b.push(0);
        }
        self
    }

    fn set_len(&mut self, extra: usize) {
        let l = (self.b.len() - 20 + extra) as u16;
        self.b[2..4].copy_from_slice(&l.to_be_bytes());
    }

    /// Fini : l'intégrité (avec une clé) et l'empreinte.
    fn done(mut self, key: Option<&[u8]>) -> Vec<u8> {
        if let Some(k) = key {
            self.set_len(24);
            let mac = hmac_sha1(k, &self.b);
            self.b.extend(A_INTEGRITY.to_be_bytes());
            self.b.extend(20u16.to_be_bytes());
            self.b.extend(mac);
        }
        self.set_len(8);
        let fp = crc32(&self.b) ^ 0x5354_554E;
        self.b.extend(A_FINGERPRINT.to_be_bytes());
        self.b.extend(4u16.to_be_bytes());
        self.b.extend(fp.to_be_bytes());
        self.b
    }
}

fn error_value(code: u16, reason: &str) -> Vec<u8> {
    let mut v = vec![0, 0, (code / 100) as u8, (code % 100) as u8];
    v.extend(reason.as_bytes());
    v
}

/// Un ChannelData (pair → invité) ; complété à 4 octets sur un flux.
fn channel_data(n: u16, data: &[u8], pad: bool) -> Vec<u8> {
    let mut b = Vec::with_capacity(data.len() + 8);
    b.extend(n.to_be_bytes());
    b.extend((data.len() as u16).to_be_bytes());
    b.extend(data);
    if pad {
        while !b.len().is_multiple_of(4) {
            b.push(0);
        }
    }
    b
}

impl Turn {
    pub fn new(
        secret: Vec<u8>,
        realm: &str,
        policy: Policy,
        allowed: Check,
        log: Log,
    ) -> Arc<Turn> {
        Arc::new(Turn {
            secret,
            realm: realm.to_string(),
            policy: RwLock::new(policy),
            allowed,
            log,
            allocs: Mutex::new(HashMap::new()),
        })
    }

    pub fn set_policy(&self, p: Policy) {
        *self.policy.write().unwrap() = p;
    }

    pub fn policy(&self) -> Policy {
        self.policy.read().unwrap().clone()
    }

    /// Les allocations en cours.
    pub fn count(&self) -> usize {
        self.allocs.lock().unwrap().len()
    }

    fn nonce(&self) -> String {
        let t = now_s();
        let mac = hmac_sha1(&self.secret, format!("nonce{t}").as_bytes());
        format!(
            "{t:x}-{}",
            mac[..6]
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        )
    }

    /// Le nonce est-il de nous, et de moins de 10 min ?
    fn nonce_ok(&self, n: &str) -> Result<(), bool> {
        let Some((t, mac)) = n.split_once('-') else {
            return Err(false);
        };
        let Ok(t) = u64::from_str_radix(t, 16) else {
            return Err(false);
        };
        let good = hmac_sha1(&self.secret, format!("nonce{t}").as_bytes())[..6]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if good != mac {
            return Err(false);
        }
        if now_s().saturating_sub(t) > 600 {
            return Err(true);
        }
        Ok(())
    }

    fn key(&self, user: &str) -> [u8; 16] {
        let pass = password(&self.secret, user);
        let mut h = Md5::new();
        h.update(format!("{user}:{}:{pass}", self.realm).as_bytes());
        h.finalize().into()
    }

    fn error(&self, m: &Msg, code: u16, reason: &str, key: Option<&[u8]>) -> Vec<u8> {
        let mut o = Out::new(m.method, 3, &m.tid).attr(A_ERROR, &error_value(code, reason));
        if code == 401 || code == 438 {
            o = o
                .attr(A_REALM, self.realm.as_bytes())
                .attr(A_NONCE, self.nonce().as_bytes());
        }
        o.done(key)
    }

    /// L'authentification d'une requête : son nom et sa clé, sinon la réponse d'erreur.
    fn auth(&self, m: &Msg, ip: IpAddr) -> Result<(String, [u8; 16]), Vec<u8>> {
        let (Some(user), Some(nonce)) = (m.text(A_USERNAME), m.text(A_NONCE)) else {
            return Err(self.error(m, 401, "Unauthorized", None));
        };
        if m.get(A_INTEGRITY).is_none() || m.text(A_REALM).as_deref() != Some(self.realm.as_str()) {
            return Err(self.error(m, 401, "Unauthorized", None));
        }
        match self.nonce_ok(&nonce) {
            Ok(()) => {}
            Err(true) => return Err(self.error(m, 438, "Stale Nonce", None)),
            Err(false) => return Err(self.error(m, 401, "Unauthorized", None)),
        }
        let (exp, invite) = user.split_once(':').unwrap_or(("", ""));
        let key = self.key(&user);
        if !m.integrity(&key) {
            (self.log)(ip, invite, "relay-refused");
            return Err(self.error(m, 401, "Unauthorized", None));
        }
        if exp.parse::<u64>().map_or(true, |e| e <= now_s()) {
            (self.log)(ip, invite, "relay-expired");
            return Err(self.error(m, 401, "Unauthorized", None));
        }
        if !(self.allowed)(invite) {
            (self.log)(ip, invite, "relay-refused");
            return Err(self.error(m, 401, "Unauthorized", None));
        }
        Ok((user, key))
    }

    /// Ce que le client envoie (un message STUN ou un ChannelData) ; les réponses partent par `tx`.
    pub fn handle(self: &Arc<Self>, proto: Proto, client: SocketAddr, b: &[u8], tx: &Tx) {
        if b.len() >= 4 && (0x40..0x80).contains(&b[0]) {
            self.channel_data(proto, client, b);
            return;
        }
        let Some(m) = Msg::parse(b) else { return };
        let r = match (m.method, m.class) {
            (BINDING, 0) => Some(
                Out::new(BINDING, 2, &m.tid)
                    .attr(A_MAPPED, &xor_addr(client, &m.tid))
                    .attr(A_SOFTWARE, b"Strata Call")
                    .done(None),
            ),
            (SEND, 1) => {
                self.send_indication(proto, client, &m);
                None
            }
            (ALLOCATE, 0) => Some(self.allocate(proto, client, &m, tx)),
            (REFRESH, 0) | (CREATE_PERMISSION, 0) | (CHANNEL_BIND, 0) => {
                Some(self.on_alloc(proto, client, &m))
            }
            (_, 0) => Some(self.error(&m, 400, "Bad Request", None)),
            _ => None,
        };
        if let Some(r) = r {
            tx.send(r);
        }
    }

    fn allocate(self: &Arc<Self>, proto: Proto, client: SocketAddr, m: &Msg, tx: &Tx) -> Vec<u8> {
        let (user, key) = match self.auth(m, client.ip()) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let k = Some(&key[..]);
        if self.allocs.lock().unwrap().contains_key(&(proto, client)) {
            return self.error(m, 437, "Allocation Mismatch", k);
        }
        if m.get(A_TRANSPORT).is_none_or(|v| v.first() != Some(&17)) {
            return self.error(m, 442, "Unsupported Transport Protocol", k);
        }
        {
            let a = self.allocs.lock().unwrap();
            if a.len() >= MAX_ALLOCS
                || a.values().filter(|x| x.user == user).count() >= MAX_PER_USER
            {
                return self.error(m, 486, "Allocation Quota Reached", k);
            }
        }
        let policy = self.policy();
        let local = policy.local;
        let (relay, relay_tx) = match std::net::UdpSocket::bind(SocketAddr::new(local, 0))
            .and_then(|s| s.set_nonblocking(true).map(|_| s))
            .and_then(|s| Ok((s.try_clone()?, s)))
            .and_then(|(s, t)| Ok((UdpSocket::from_std(s)?, t)))
        {
            Ok((s, t)) => (Arc::new(s), t),
            Err(_) => return self.error(m, 508, "Insufficient Capacity", k),
        };
        let Ok(relayed) = relay.local_addr().map(|a| policy.face(a)) else {
            return self.error(m, 508, "Insufficient Capacity", k);
        };
        let life = lifetime(m).clamp(60, 3600);
        let a = Arc::new(Alloc {
            user: user.clone(),
            key,
            relay: relay.clone(),
            relay_tx,
            expires: Mutex::new(Instant::now() + Duration::from_secs(life)),
            perms: Mutex::new(HashMap::new()),
            channels: Mutex::new(HashMap::new()),
            faces: Mutex::new(HashMap::new()),
            stop: AtomicBool::new(false),
        });
        self.allocs
            .lock()
            .unwrap()
            .insert((proto, client), a.clone());
        let invite = user
            .split_once(':')
            .map(|x| x.1)
            .unwrap_or_default()
            .to_string();
        (self.log)(client.ip(), &invite, "relay");
        tokio::spawn(relay_loop(self.clone(), (proto, client), a, tx.clone()));
        Out::new(ALLOCATE, 2, &m.tid)
            .attr(A_RELAYED, &xor_addr(relayed, &m.tid))
            .attr(A_LIFETIME, &(life as u32).to_be_bytes())
            .attr(A_MAPPED, &xor_addr(client, &m.tid))
            .attr(A_SOFTWARE, b"Strata Call")
            .done(Some(&key))
    }

    /// Refresh, CreatePermission, ChannelBind : sur une allocation existante.
    fn on_alloc(&self, proto: Proto, client: SocketAddr, m: &Msg) -> Vec<u8> {
        let (user, key) = match self.auth(m, client.ip()) {
            Ok(x) => x,
            Err(r) => return r,
        };
        let k = Some(&key[..]);
        let Some(a) = self.allocs.lock().unwrap().get(&(proto, client)).cloned() else {
            return self.error(m, 437, "Allocation Mismatch", k);
        };
        if a.user != user {
            return self.error(m, 441, "Wrong Credentials", k);
        }
        let policy = self.policy();
        match m.method {
            REFRESH => {
                let life = lifetime(m).min(3600);
                if life == 0 {
                    a.stop.store(true, Ordering::SeqCst);
                    self.allocs.lock().unwrap().remove(&(proto, client));
                } else {
                    *a.expires.lock().unwrap() = Instant::now() + Duration::from_secs(life);
                }
                Out::new(REFRESH, 2, &m.tid)
                    .attr(A_LIFETIME, &(life as u32).to_be_bytes())
                    .done(Some(&a.key))
            }
            CREATE_PERMISSION => {
                let peers: Vec<SocketAddr> = m
                    .attrs
                    .iter()
                    .filter(|x| x.0 == A_PEER)
                    .filter_map(|x| m.addr(x.2))
                    .collect();
                if peers.is_empty() {
                    return self.error(m, 400, "Bad Request", k);
                }
                if peers.iter().any(|p| !policy.own(p.ip())) {
                    (self.log)(
                        client.ip(),
                        user.split_once(':').map(|x| x.1).unwrap_or_default(),
                        "relay-forbidden",
                    );
                    return self.error(m, 403, "Forbidden", k);
                }
                let until = Instant::now() + PERMISSION;
                let mut perms = a.perms.lock().unwrap();
                for p in peers {
                    perms.insert(p.ip(), until);
                }
                Out::new(CREATE_PERMISSION, 2, &m.tid).done(Some(&a.key))
            }
            _ => {
                let (Some(ch), Some(peer)) = (
                    m.get(A_CHANNEL)
                        .filter(|v| v.len() >= 2)
                        .map(|v| u16_at(v, 0)),
                    m.get(A_PEER).and_then(|v| m.addr(v)),
                ) else {
                    return self.error(m, 400, "Bad Request", k);
                };
                if !(0x4000..=0x4FFF).contains(&ch) {
                    return self.error(m, 400, "Bad Request", k);
                }
                if policy.target(peer).is_none() {
                    (self.log)(
                        client.ip(),
                        user.split_once(':').map(|x| x.1).unwrap_or_default(),
                        "relay-forbidden",
                    );
                    return self.error(m, 403, "Forbidden", k);
                }
                let mut chans = a.channels.lock().unwrap();
                let clash = chans.iter().any(|(n, (p, _))| (*n == ch) != (*p == peer));
                if clash {
                    return self.error(m, 400, "Bad Request", k);
                }
                let now = Instant::now();
                chans.insert(ch, (peer, now + CHANNEL));
                a.perms.lock().unwrap().insert(peer.ip(), now + PERMISSION);
                a.faces.lock().unwrap().insert(peer.port(), peer);
                Out::new(CHANNEL_BIND, 2, &m.tid).done(Some(&a.key))
            }
        }
    }

    fn alloc(&self, proto: Proto, client: SocketAddr) -> Option<Arc<Alloc>> {
        self.allocs.lock().unwrap().get(&(proto, client)).cloned()
    }

    /// Vers Call : seulement un pair permis, sur les adresses et les ports du média.
    fn relay_to(&self, a: &Alloc, peer: SocketAddr, data: &[u8]) {
        let Some(to) = self.policy().target(peer) else {
            return;
        };
        let ok = a
            .perms
            .lock()
            .unwrap()
            .get(&peer.ip())
            .is_some_and(|t| *t > Instant::now());
        if ok {
            a.faces.lock().unwrap().entry(peer.port()).or_insert(peer);
            let _ = a.relay_tx.send_to(data, to);
        }
    }

    fn send_indication(&self, proto: Proto, client: SocketAddr, m: &Msg) {
        let Some(a) = self.alloc(proto, client) else {
            return;
        };
        let (Some(peer), Some(data)) = (m.get(A_PEER).and_then(|v| m.addr(v)), m.get(A_DATA))
        else {
            return;
        };
        self.relay_to(&a, peer, data);
    }

    fn channel_data(&self, proto: Proto, client: SocketAddr, b: &[u8]) {
        let Some(a) = self.alloc(proto, client) else {
            return;
        };
        let n = u16_at(b, 0);
        let len = u16_at(b, 2) as usize;
        if b.len() < 4 + len {
            return;
        }
        let peer = a
            .channels
            .lock()
            .unwrap()
            .get(&n)
            .filter(|(_, t)| *t > Instant::now())
            .map(|x| x.0);
        if let Some(peer) = peer {
            self.relay_to(&a, peer, &b[4..4 + len]);
        }
    }

    /// Un client parti (TCP fermé) : son allocation avec lui.
    pub fn gone(&self, proto: Proto, client: SocketAddr) {
        if let Some(a) = self.allocs.lock().unwrap().remove(&(proto, client)) {
            a.stop.store(true, Ordering::SeqCst);
        }
    }
}

fn lifetime(m: &Msg) -> u64 {
    m.get(A_LIFETIME)
        .filter(|v| v.len() >= 4)
        .map(|v| u32::from_be_bytes([v[0], v[1], v[2], v[3]]) as u64)
        .unwrap_or(600)
}

/// Ce qui revient de Call vers l'adresse relayée : à l'invité, s'il l'a permis.
async fn relay_loop(turn: Arc<Turn>, id: (Proto, SocketAddr), a: Arc<Alloc>, tx: Tx) {
    let mut buf = vec![0u8; 65536];
    loop {
        if a.stop.load(Ordering::Relaxed) || *a.expires.lock().unwrap() < Instant::now() {
            break;
        }
        let r = tokio::time::timeout(Duration::from_secs(1), a.relay.recv_from(&mut buf)).await;
        let Ok(Ok((n, from))) = r else { continue };
        let policy = turn.policy();
        if from.ip() != policy.local || !(policy.min..=policy.max).contains(&from.port()) {
            continue;
        }
        let face = a
            .faces
            .lock()
            .unwrap()
            .get(&from.port())
            .copied()
            .unwrap_or_else(|| policy.face(from));
        let permitted = a
            .perms
            .lock()
            .unwrap()
            .get(&face.ip())
            .is_some_and(|t| *t > Instant::now());
        if !permitted {
            continue;
        }
        let ch = a
            .channels
            .lock()
            .unwrap()
            .iter()
            .find(|(_, (p, t))| *p == face && *t > Instant::now())
            .map(|(n, _)| *n);
        let out = match ch {
            Some(ch) => channel_data(ch, &buf[..n], tx.stream()),
            None => {
                let mut tid = [0u8; 12];
                let _ = getrandom::fill(&mut tid);
                Out::new(DATA, 1, &tid)
                    .attr(A_PEER, &xor_addr(face, &tid))
                    .attr(A_DATA, &buf[..n])
                    .done(None)
            }
        };
        tx.send(out);
    }
    let mut all = turn.allocs.lock().unwrap();
    if all.get(&id).is_some_and(|x| Arc::ptr_eq(x, &a)) {
        all.remove(&id);
    }
}

/// Le relais en UDP.
pub async fn serve_udp(turn: Arc<Turn>, std_sock: std::net::UdpSocket) {
    let Ok(sock) = std_sock
        .set_nonblocking(true)
        .and_then(|_| std_sock.try_clone())
        .and_then(UdpSocket::from_std)
    else {
        return;
    };
    let tx = Arc::new(std_sock);
    let mut buf = vec![0u8; 65536];
    loop {
        let Ok((n, from)) = sock.recv_from(&mut buf).await else {
            continue;
        };
        turn.handle(Proto::Udp, from, &buf[..n], &Tx::Udp(tx.clone(), from));
    }
}

/// Le relais sur un flux (TCP, ou TLS déjà ouvert) ; `first` : ce qui a déjà été lu.
pub async fn serve_stream<S>(
    turn: Arc<Turn>,
    proto: Proto,
    client: SocketAddr,
    s: S,
    first: Vec<u8>,
) where
    S: AsyncRead + AsyncWrite + Send + Unpin + 'static,
{
    let (mut r, mut w) = tokio::io::split(s);
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let writer = tokio::spawn(async move {
        while let Some(b) = rx.recv().await {
            if w.write_all(&b).await.is_err() {
                break;
            }
        }
        let _ = w.shutdown().await;
    });
    let tx = Tx::Stream(tx);
    let mut buf = first;
    let mut chunk = vec![0u8; 16384];
    loop {
        // Un message entier : STUN (20 + longueur) ou ChannelData (4 + longueur, complété à 4).
        while buf.len() >= 4 {
            let need = if (0x40..0x80).contains(&buf[0]) {
                (4 + u16_at(&buf, 2) as usize).div_ceil(4) * 4
            } else if buf[0] & 0xC0 == 0 {
                20 + u16_at(&buf, 2) as usize
            } else {
                buf.clear();
                break;
            };
            if buf.len() < need {
                break;
            }
            let m: Vec<u8> = buf.drain(..need).collect();
            turn.handle(proto, client, &m, &tx);
        }
        match tokio::time::timeout(Duration::from_secs(3600), r.read(&mut chunk)).await {
            Ok(Ok(n)) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => break,
        }
        if buf.len() > 1 << 20 {
            break;
        }
    }
    turn.gone(proto, client);
    drop(tx);
    writer.abort();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un petit client TURN, pour les essais.
    pub struct Client {
        pub user: String,
        pub pass: String,
        pub realm: String,
        pub nonce: String,
    }

    pub fn tid() -> [u8; 12] {
        let mut t = [0u8; 12];
        getrandom::fill(&mut t).unwrap();
        t
    }

    impl Client {
        pub fn key(&self) -> [u8; 16] {
            let mut h = Md5::new();
            h.update(format!("{}:{}:{}", self.user, self.realm, self.pass).as_bytes());
            h.finalize().into()
        }

        pub fn request(&self, method: u16, attrs: Vec<(u16, Vec<u8>)>) -> Vec<u8> {
            let t = tid();
            let mut o = Out::new(method, 0, &t);
            for (k, v) in attrs {
                o = o.attr(k, &v);
            }
            if self.nonce.is_empty() {
                return o.done(None);
            }
            o = o
                .attr(A_USERNAME, self.user.as_bytes())
                .attr(A_REALM, self.realm.as_bytes())
                .attr(A_NONCE, self.nonce.as_bytes());
            o.done(Some(&self.key()))
        }
    }

    /// (classe, code d'erreur, message lu).
    pub fn read(b: &[u8]) -> (u16, u16, Option<SocketAddr>, Option<String>, Option<String>) {
        let m = Msg::parse(b).expect("stun");
        let code = m
            .get(A_ERROR)
            .map(|v| v[2] as u16 * 100 + v[3] as u16)
            .unwrap_or(0);
        let relayed = m.get(A_RELAYED).and_then(|v| m.addr(v));
        (m.class, code, relayed, m.text(A_REALM), m.text(A_NONCE))
    }

    /// Un message entier lu sur un flux.
    pub async fn frame<R: AsyncRead + Unpin>(r: &mut R) -> Vec<u8> {
        let mut h = [0u8; 4];
        r.read_exact(&mut h).await.unwrap();
        let len = u16_at(&h, 2) as usize;
        let need = if (0x40..0x80).contains(&h[0]) {
            (4 + len).div_ceil(4) * 4 - 4
        } else {
            16 + len
        };
        let mut rest = vec![0u8; need];
        r.read_exact(&mut rest).await.unwrap();
        let mut v = h.to_vec();
        v.extend(rest);
        v
    }

    fn turn_for(media: u16, allowed: &'static str) -> Arc<Turn> {
        Turn::new(
            b"secret".to_vec(),
            "call",
            Policy {
                local: "127.0.0.1".parse().unwrap(),
                public: Some("203.0.113.7".parse().unwrap()),
                min: media,
                max: media,
                hidden: false,
            },
            Box::new(move |i| i == allowed),
            Box::new(|_, _, _| {}),
        )
    }

    #[test]
    fn messages() {
        let t = tid();
        let a: SocketAddr = "203.0.113.7:40002".parse().unwrap();
        assert_eq!(xor_addr_parse(&xor_addr(a, &t), &t), Some(a));
        let a6: SocketAddr = "[2001:db8::1]:3478".parse().unwrap();
        assert_eq!(xor_addr_parse(&xor_addr(a6, &t), &t), Some(a6));
        // Une réponse de liaison : son type, son empreinte.
        let b = Out::new(BINDING, 2, &t)
            .attr(A_MAPPED, &xor_addr(a, &t))
            .done(None);
        assert_eq!(u16_at(&b, 0), 0x0101);
        let m = Msg::parse(&b).unwrap();
        assert_eq!((m.method, m.class), (BINDING, 2));
        assert_eq!(Out::new(CHANNEL_BIND, 3, &t).b[..2], [0x01, 0x19]);
        assert_eq!(Out::new(DATA, 1, &t).b[..2], [0x00, 0x17]);
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        let p = Policy {
            local: "10.0.0.5".parse().unwrap(),
            public: Some("203.0.113.7".parse().unwrap()),
            min: 40000,
            max: 40099,
            hidden: false,
        };
        assert_eq!(p.target(a), Some("10.0.0.5:40002".parse().unwrap()));
        assert_eq!(p.target("203.0.113.7:22".parse().unwrap()), None);
        assert_eq!(p.target("8.8.8.8:40002".parse().unwrap()), None);
    }

    /// Le relais en TCP, de bout en bout : 401 puis l'allocation, un pair étranger refusé, des
    /// données vers le média et retour ; des identifiants expirés ou d'une autre invitation, refusés.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn relay_over_tcp() {
        let media = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let mport = media.local_addr().unwrap().port();
        media
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let turn = turn_for(mport, "inv1");
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let t2 = turn.clone();
        tokio::spawn(async move {
            loop {
                let (s, from) = l.accept().await.unwrap();
                tokio::spawn(serve_stream(t2.clone(), Proto::Tcp, from, s, Vec::new()));
            }
        });
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (user, pass) = credentials(b"secret", "inv1", now_s() + 600);
        let mut c = Client {
            user,
            pass,
            realm: String::new(),
            nonce: String::new(),
        };
        let udp = vec![(A_TRANSPORT, vec![17, 0, 0, 0])];
        s.write_all(&c.request(ALLOCATE, udp.clone()))
            .await
            .unwrap();
        let (class, code, _, realm, nonce) = read(&frame(&mut s).await);
        assert_eq!((class, code), (3, 401));
        c.realm = realm.unwrap();
        c.nonce = nonce.unwrap();
        s.write_all(&c.request(ALLOCATE, udp.clone()))
            .await
            .unwrap();
        let (class, code, relayed, _, _) = read(&frame(&mut s).await);
        assert_eq!((class, code), (2, 0));
        let relayed = relayed.unwrap();
        assert_eq!(relayed.ip(), "127.0.0.1".parse::<IpAddr>().unwrap());
        // Un relais ouvert ? Non : une autre adresse est refusée.
        let t = tid();
        let stranger: SocketAddr = "8.8.8.8:53".parse().unwrap();
        s.write_all(&c.request(CREATE_PERMISSION, vec![(A_PEER, xor_addr(stranger, &t))]))
            .await
            .unwrap();
        assert_eq!(read(&frame(&mut s).await).1, 403);
        let wrong_port: SocketAddr =
            SocketAddr::new("127.0.0.1".parse().unwrap(), mport.wrapping_add(1));
        s.write_all(&c.request(
            CHANNEL_BIND,
            vec![
                (A_CHANNEL, vec![0x40, 0, 0, 0]),
                (A_PEER, xor_addr(wrong_port, &t)),
            ],
        ))
        .await
        .unwrap();
        assert_eq!(read(&frame(&mut s).await).1, 403);
        // Le média de Call, nommé par son adresse publique : permis, et relayé.
        let public: SocketAddr = SocketAddr::new("203.0.113.7".parse().unwrap(), mport);
        s.write_all(&c.request(
            CHANNEL_BIND,
            vec![
                (A_CHANNEL, vec![0x40, 1, 0, 0]),
                (A_PEER, xor_addr(public, &t)),
            ],
        ))
        .await
        .unwrap();
        assert_eq!(read(&frame(&mut s).await).0, 2);
        s.write_all(&channel_data(0x4001, b"hello", true))
            .await
            .unwrap();
        let mut got = [0u8; 64];
        let (n, from) = media.recv_from(&mut got).unwrap();
        assert_eq!((&got[..n], from), (&b"hello"[..], relayed));
        media.send_to(b"back", relayed).unwrap();
        let back = frame(&mut s).await;
        assert_eq!((u16_at(&back, 0), &back[4..8]), (0x4001, &b"back"[..]));
        // Des identifiants expirés, ou d'une invitation qui ne vaut plus : refusés.
        for (user, pass) in [
            credentials(b"secret", "inv1", now_s() - 1),
            credentials(b"secret", "inv2", now_s() + 600),
            ("9999999999:inv1".to_string(), "faux".to_string()),
        ] {
            let mut s2 = tokio::net::TcpStream::connect(addr).await.unwrap();
            let c2 = Client {
                user,
                pass,
                realm: c.realm.clone(),
                nonce: c.nonce.clone(),
            };
            s2.write_all(&c2.request(ALLOCATE, udp.clone()))
                .await
                .unwrap();
            assert_eq!(read(&frame(&mut s2).await).1, 401);
        }
        assert_eq!(turn.count(), 1);
        drop(s);
        for _ in 0..50 {
            if turn.count() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(turn.count(), 0);
    }
}
