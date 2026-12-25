//! L'état partagé : la régie (canaux, file, invités), les invitations, les enregistrements, les
//! liens ouverts (invités, régies), les niveaux. Chaque changement monte un numéro que les régies
//! ouvertes suivent (WebSocket) ; chaque invité reçoit ce qui le concerne quand cela change.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::sync::{mpsc, watch};

use crate::{
    model::{Board, Channel, Invite, CHANNELS},
    rtc::Event,
};

/// Un enregistrement Off.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Recording {
    pub id: String,
    pub guest: String,
    pub show: String,
    pub by: String,
    pub file: String,
    pub mixed: bool,
    pub start: u64,
    pub secs: u64,
    pub bytes: u64,
    /// L'envoi vers le stockage : « queued », « running », « done », « error ».
    pub send: Option<String>,
    pub send_id: Option<String>,
}

/// Ce qu'on envoie à un navigateur d'invité.
#[derive(Debug)]
pub enum Out {
    Text(String),
    Close,
}

/// Le lien de signalisation d'un invité.
pub struct Link {
    pub session: u64,
    /// L'onglet de l'invité (tiré au hasard par sa page, gardé quand elle est rechargée).
    pub tab: String,
    pub tx: mpsc::UnboundedSender<Out>,
    /// Le dernier état envoyé (pour n'envoyer que ce qui change).
    pub last: String,
}

/// Ce que dit le lien WebRTC d'un invité : reste d'une page à l'autre, quand il la recharge.
pub struct Events {
    pub tx: mpsc::UnboundedSender<Event>,
    pub rx: Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Event>>>,
}

impl Events {
    fn new() -> Events {
        let (tx, rx) = mpsc::unbounded_channel();
        Events {
            tx,
            rx: Arc::new(tokio::sync::Mutex::new(rx)),
        }
    }
}

pub type EventTx = mpsc::UnboundedSender<Event>;
pub type EventRx = Arc<tokio::sync::Mutex<mpsc::UnboundedReceiver<Event>>>;

/// Une régie ouverte (son intercom en mode Intégré).
pub struct Op {
    pub user: String,
    talk: Mutex<BTreeSet<u8>>,
    listen: Mutex<BTreeSet<u8>>,
    mic: Mutex<VecDeque<f32>>,
    out: mpsc::Sender<Vec<u8>>,
}

impl Op {
    pub fn new(user: &str, out: mpsc::Sender<Vec<u8>>) -> Arc<Op> {
        Arc::new(Op {
            user: user.to_string(),
            talk: Mutex::new(BTreeSet::new()),
            listen: Mutex::new(BTreeSet::new()),
            mic: Mutex::new(VecDeque::new()),
            out,
        })
    }

    pub fn set(&self, talk: BTreeSet<u8>, listen: BTreeSet<u8>) {
        *self.talk.lock().unwrap() = talk;
        *self.listen.lock().unwrap() = listen;
    }

    pub fn talks_to(&self, n: u8) -> bool {
        self.talk.lock().unwrap().contains(&n)
    }

    pub fn talking(&self) -> BTreeSet<u8> {
        self.talk.lock().unwrap().clone()
    }

    pub fn listening(&self) -> BTreeSet<u8> {
        self.listen.lock().unwrap().clone()
    }

    /// Le micro de la régie : PCM 16 bits mono 48 kHz.
    pub fn push_pcm(&self, b: &[u8]) {
        let mut m = self.mic.lock().unwrap();
        m.extend(
            b.as_chunks::<2>()
                .0
                .iter()
                .map(|x| i16::from_le_bytes(*x) as f32 / 32768.0),
        );
        if m.len() > 48_000 / 5 {
            let d = m.len() - 48_000 / 20;
            m.drain(..d);
        }
    }

    pub fn pull(&self, n: usize, out: &mut Vec<f32>) {
        let mut m = self.mic.lock().unwrap();
        let k = n.min(m.len());
        out.clear();
        out.extend(m.drain(..k));
        out.resize(n, 0.0);
    }

    pub fn send_pcm(&self, pcm: &[f32]) {
        let b: Vec<u8> = pcm
            .iter()
            .flat_map(|x| ((x.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes())
            .collect();
        let _ = self.out.try_send(b);
    }
}

pub struct Hub {
    pub board: Mutex<Board>,
    pub invites: Mutex<Vec<Invite>>,
    pub recordings: Mutex<Vec<Recording>>,
    rev: watch::Sender<u64>,
    pub links: Mutex<HashMap<String, Link>>,
    events: Mutex<HashMap<String, Events>>,
    ops: Mutex<Vec<Arc<Op>>>,
    audio: Mutex<([f32; CHANNELS], [bool; CHANNELS])>,
    /// Les vignettes envoyées par les invités (JPEG), pendant leurs tests et en attente.
    pub snaps: Mutex<HashMap<String, Vec<u8>>>,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(default)]
struct Saved {
    channels: Vec<Channel>,
}

impl Hub {
    pub fn load(dir: &Path) -> Hub {
        let read = |f: &str| std::fs::read(dir.join(f)).ok();
        let invites: Vec<Invite> = read("invites.json")
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let recordings: Vec<Recording> = read("recordings.json")
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let saved: Saved = read("channels.json")
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let mut board = Board::default();
        for (i, c) in saved.channels.into_iter().take(CHANNELS).enumerate() {
            board.channels[i] = Channel {
                guest: None,
                tally: Default::default(),
                ..c
            };
        }
        Hub {
            board: Mutex::new(board),
            invites: Mutex::new(invites),
            recordings: Mutex::new(recordings),
            rev: watch::channel(0).0,
            links: Mutex::new(HashMap::new()),
            events: Mutex::new(HashMap::new()),
            ops: Mutex::new(Vec::new()),
            audio: Mutex::new(([-100.0; CHANNELS], [false; CHANNELS])),
            snaps: Mutex::new(HashMap::new()),
        }
    }

    pub fn save(&self, dir: &Path) {
        let write = |f: &str, v: Vec<u8>| {
            let tmp = dir.join(format!("{f}.tmp"));
            if std::fs::write(&tmp, v)
                .and_then(|_| std::fs::rename(&tmp, dir.join(f)))
                .is_err()
            {
                tracing::error!("ERROR cannot save {f}");
            }
        };
        let inv = serde_json::to_vec_pretty(&*self.invites.lock().unwrap()).unwrap_or_default();
        write("invites.json", inv);
        let rec = serde_json::to_vec_pretty(&*self.recordings.lock().unwrap()).unwrap_or_default();
        write("recordings.json", rec);
        let ch = Saved {
            channels: self.board.lock().unwrap().channels.to_vec(),
        };
        write(
            "channels.json",
            serde_json::to_vec_pretty(&ch).unwrap_or_default(),
        );
    }

    /// Quelque chose a changé : les régies se mettent à jour.
    pub fn bump(&self) {
        self.rev.send_modify(|r| *r += 1);
    }

    pub fn watch(&self) -> watch::Receiver<u64> {
        self.rev.subscribe()
    }

    pub fn add_op(&self, op: Arc<Op>) {
        self.ops.lock().unwrap().push(op);
    }

    pub fn remove_op(&self, op: &Arc<Op>) {
        self.ops.lock().unwrap().retain(|o| !Arc::ptr_eq(o, op));
    }

    pub fn ops(&self) -> Vec<Arc<Op>> {
        self.ops.lock().unwrap().clone()
    }

    pub fn set_audio(&self, levels: [f32; CHANNELS], talking: [bool; CHANNELS]) {
        *self.audio.lock().unwrap() = (levels, talking);
    }

    pub fn audio(&self) -> ([f32; CHANNELS], [bool; CHANNELS]) {
        *self.audio.lock().unwrap()
    }

    /// Envoie un message à un invité connecté.
    pub fn to_guest(&self, id: &str, v: &Value) -> bool {
        match self.links.lock().unwrap().get(id) {
            Some(l) => l.tx.send(Out::Text(v.to_string())).is_ok(),
            None => false,
        }
    }

    /// Les évènements du lien WebRTC d'un invité.
    pub fn events_of(&self, id: &str) -> (EventTx, EventRx) {
        let mut g = self.events.lock().unwrap();
        let e = g.entry(id.to_string()).or_insert_with(Events::new);
        (e.tx.clone(), e.rx.clone())
    }

    pub fn forget_events(&self, id: &str) {
        self.events.lock().unwrap().remove(id);
    }

    /// Sa page est-elle ouverte ?
    pub fn is_open(&self, id: &str) -> bool {
        self.links.lock().unwrap().contains_key(id)
    }

    /// Ferme le lien d'un invité.
    pub fn close_guest(&self, id: &str) {
        if let Some(l) = self.links.lock().unwrap().remove(id) {
            let _ = l.tx.send(Out::Close);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_mic_and_routes() {
        let (tx, mut rx) = mpsc::channel(4);
        let o = Op::new("ann", tx);
        o.set([1, 3].into(), [2].into());
        assert!(o.talks_to(3) && !o.talks_to(2));
        assert_eq!(o.listening(), [2].into());
        o.push_pcm(&[0x00, 0x40, 0x00, 0xC0]);
        let mut v = Vec::new();
        o.pull(3, &mut v);
        assert_eq!(v, [0.5, -0.5, 0.0]);
        o.send_pcm(&[1.0, -2.0]);
        assert_eq!(rx.try_recv().unwrap(), [0xFF, 0x7F, 0x01, 0x80]);
    }

    #[test]
    fn saved_state() {
        let dir = std::env::temp_dir().join(format!("call-hub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let h = Hub::load(&dir);
        h.board.lock().unwrap().channels[1].gain = -6.0;
        h.board.lock().unwrap().channels[1].guest = Some("x".into());
        h.invites.lock().unwrap().push(Invite {
            id: "i".into(),
            ..Invite::default()
        });
        h.save(&dir);
        let h = Hub::load(&dir);
        assert_eq!(h.board.lock().unwrap().channels[1].gain, -6.0);
        assert!(h.board.lock().unwrap().channels[1].guest.is_none());
        assert_eq!(h.invites.lock().unwrap().len(), 1);
        let w = h.watch();
        h.bump();
        assert!(w.has_changed().unwrap());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
