//! Les images de la page Canaux, en direct : ce qui arrive de chaque invité et le retour de chaque
//! canal, réduits en JPEG, chacun envoyé dès qu'il est fait par une seule connexion
//! (`/api/pictures`, un WebSocket). Rien n'est réduit quand aucune page ne regarde.
//!
//! Chaque image : un octet, la case (`0..4` l'invité du canal, `4..8` son retour), puis le JPEG. La
//! page répond un message par image reçue : au plus `FLIGHT` en route, une page ou une liaison
//! trop lente en saute, elle ne prend pas de retard.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc, Condvar, Mutex,
    },
    time::{Duration, Instant},
};

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        State,
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Router,
};
use futures_util::{SinkExt, StreamExt};
use tokio::sync::watch;

use crate::{image, model::CHANNELS, user::User, App};

/// Un invité et un retour par canal.
pub const SLOTS: usize = CHANNELS * 2;
/// Images envoyées à une page et pas encore reçues, au plus.
const FLIGHT: usize = 16;
/// Une image plus vieille n'est plus montrée.
const OLD: Duration = Duration::from_secs(2);

/// La case de l'invité d'un canal.
pub fn guest_slot(n: u8) -> usize {
    n as usize - 1
}

/// La case du retour d'un canal.
pub fn return_slot(n: u8) -> usize {
    CHANNELS + n as usize - 1
}

/// Une image UYVY à réduire.
struct Frame {
    data: Arc<Vec<u8>>,
    w: usize,
    h: usize,
}

/// Une image prête : son numéro, quand, le JPEG.
type Ready = (u64, Instant, Arc<Vec<u8>>);

#[derive(Default)]
struct Slot {
    todo: Mutex<Option<Frame>>,
    wake: Condvar,
    ready: Mutex<Option<Ready>>,
}

pub struct Pictures {
    slots: Vec<Arc<Slot>>,
    watching: AtomicUsize,
    /// Le numéro de la dernière image prête, toutes cases confondues.
    tick: Arc<watch::Sender<u64>>,
}

impl Pictures {
    pub fn new() -> Pictures {
        let tick = Arc::new(watch::channel(0u64).0);
        let slots: Vec<Arc<Slot>> = (0..SLOTS).map(|_| Arc::default()).collect();
        for (i, s) in slots.iter().enumerate() {
            let (s, tick) = (s.clone(), tick.clone());
            let _ = std::thread::Builder::new()
                .name(format!("call-image-{i}"))
                .spawn(move || reduce(&s, &tick));
        }
        Pictures {
            slots,
            watching: AtomicUsize::new(0),
            tick,
        }
    }

    /// Une page regarde-t-elle ?
    pub fn watched(&self) -> bool {
        self.watching.load(Ordering::Relaxed) > 0
    }

    /// Une image vient d'arriver : réduite par le fil de sa case (la précédente, pas encore
    /// commencée, est sautée). Sans attente : appelé par les fils des images.
    pub fn offer(&self, slot: usize, data: &Arc<Vec<u8>>, w: usize, h: usize) {
        if !self.watched() {
            return;
        }
        let s = &self.slots[slot];
        *s.todo.lock().unwrap() = Some(Frame {
            data: data.clone(),
            w,
            h,
        });
        s.wake.notify_one();
    }

    /// Les images prêtes après celles déjà envoyées (`sent`, par case), la plus ancienne d'abord.
    fn fresh(&self, sent: &[u64; SLOTS]) -> Option<(usize, u64, Arc<Vec<u8>>)> {
        self.slots
            .iter()
            .enumerate()
            .filter_map(|(i, s)| {
                let r = s.ready.lock().unwrap();
                let (k, at, j) = r.as_ref()?;
                (*k > sent[i] && at.elapsed() < OLD).then(|| (i, *k, j.clone()))
            })
            .min_by_key(|x| x.1)
    }
}

/// Le fil d'une case : réduit la dernière image offerte.
fn reduce(s: &Slot, tick: &watch::Sender<u64>) {
    loop {
        let f = {
            let mut t = s.todo.lock().unwrap();
            loop {
                match t.take() {
                    Some(f) => break f,
                    None => t = s.wake.wait(t).unwrap(),
                }
            }
        };
        let Some(j) = image::live_jpeg(&f.data, f.w, f.h) else {
            continue;
        };
        tick.send_modify(|k| {
            *k += 1;
            *s.ready.lock().unwrap() = Some((*k, Instant::now(), Arc::new(j)));
        });
    }
}

pub fn routes() -> Router<Arc<App>> {
    Router::new().route("/api/pictures", get(open))
}

async fn open(State(app): State<Arc<App>>, me: User, ws: WebSocketUpgrade) -> Response {
    if !app.access(&me) {
        return (StatusCode::FORBIDDEN, "no access").into_response();
    }
    ws.max_message_size(1024).on_upgrade(move |s| show(app, s))
}

/// Compte une page qui regarde, tant qu'elle est là.
struct Watching(Arc<App>);

impl Drop for Watching {
    fn drop(&mut self) {
        self.0.pictures.watching.fetch_sub(1, Ordering::SeqCst);
    }
}

async fn show(app: Arc<App>, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let mut tick = app.pictures.tick.subscribe();
    app.pictures.watching.fetch_add(1, Ordering::SeqCst);
    let _w = Watching(app.clone());
    let mut sent = [0u64; SLOTS];
    let mut flight = 0usize;
    loop {
        tokio::select! {
            m = stream.next() => match m {
                Some(Ok(Message::Text(_) | Message::Binary(_))) => flight = flight.saturating_sub(1),
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                _ => {}
            },
            r = tick.changed() => if r.is_err() { return },
        }
        while flight < FLIGHT {
            let Some((i, k, j)) = app.pictures.fresh(&sent) else {
                break;
            };
            sent[i] = k;
            let mut m = Vec::with_capacity(j.len() + 1);
            m.push(i as u8);
            m.extend_from_slice(&j);
            if sink.send(Message::Binary(m.into())).await.is_err() {
                return;
            }
            flight += 1;
        }
    }
}

/// Le retour d'un canal libre ne part vers personne : sa source est lue ici, seulement pendant
/// qu'une page regarde.
pub fn start(app: Arc<App>) {
    if app.demo.is_some() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("call-retours-libres".into())
        .spawn(move || idle_returns(&app));
}

fn idle_returns(app: &App) {
    let period = Duration::from_millis(40);
    let mut follow: HashMap<u8, (String, strata_mxl::Follow)> = HashMap::new();
    let mut free: Vec<(u8, String)> = Vec::new();
    let mut read: Option<Instant> = None;
    let (mut v210, mut next) = (Vec::new(), Instant::now());
    loop {
        if !app.pictures.watched() {
            follow.clear();
            read = None;
            std::thread::sleep(Duration::from_millis(200));
            next = Instant::now();
            continue;
        }
        // Les canaux libres et leur source, revus deux fois par seconde.
        if read.is_none_or(|t| t.elapsed() > Duration::from_millis(500)) {
            read = Some(Instant::now());
            free = free_returns(app);
            follow.retain(|n, (v, _)| free.iter().any(|(m, w)| m == n && w == v));
        }
        next += period;
        match next.checked_duration_since(Instant::now()) {
            Some(d) => std::thread::sleep(d),
            None => next = Instant::now(),
        }
        let Some(mxl) = (!free.is_empty()).then(|| app.mxl()).flatten() else {
            continue;
        };
        for (n, video) in &free {
            if !follow.contains_key(n) {
                let Some(id) = crate::engine::flow_uuid(video) else {
                    continue;
                };
                follow.insert(*n, (video.clone(), strata_mxl::Follow::new(id)));
            }
            let Some((_, f)) = follow.get_mut(n) else {
                continue;
            };
            let Some(r) = f.reader(&mxl) else { continue };
            let (w, h) = (r.video.width as usize, r.video.height as usize);
            if r.latest_into(Duration::from_secs(1), &mut v210) {
                app.pictures
                    .offer(return_slot(*n), &Arc::new(uyvy(&v210, w, h)), w, h);
            }
        }
    }
}

/// Les canaux sans invité qui ont une source d'image : (canal, son flux MXL).
fn free_returns(app: &App) -> Vec<(u8, String)> {
    let s = app.settings();
    let taken: Vec<bool> = {
        let b = app.hub.board.lock().unwrap();
        (1..=CHANNELS as u8).map(|n| b.on(n).is_some()).collect()
    };
    let wanted: Vec<u8> = (1..=CHANNELS as u8)
        .filter(|n| !taken[*n as usize - 1] && !s.channel(*n).ret_video.is_empty())
        .collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let sources = app.core.sources();
    wanted
        .into_iter()
        .filter_map(|n| {
            let key = &s.channel(n).ret_video;
            let v = sources.iter().find(|x| x.key == *key)?.video.clone()?;
            Some((n, v))
        })
        .collect()
}

/// Une image v210 en UYVY 8 bits.
pub fn uyvy(v210: &[u8], w: usize, h: usize) -> Vec<u8> {
    let stride = strata_mxl::v210_stride(w as u32);
    let mut out = vec![0u8; w * h * 2];
    for (line, from) in out
        .chunks_exact_mut((w * 2).max(1))
        .zip(v210.chunks_exact(stride.max(1)))
    {
        strata_mxl::v210_to_uyvy(from, line, w);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_done_unless_a_page_watches_and_the_oldest_goes_first() {
        let p = Pictures::new();
        let f = Arc::new(image::black(64, 36));
        p.offer(guest_slot(1), &f, 64, 36);
        std::thread::sleep(Duration::from_millis(60));
        let mut sent = [0u64; SLOTS];
        assert!(p.fresh(&sent).is_none(), "no one watches");
        p.watching.fetch_add(1, Ordering::SeqCst);
        let wait = |sent: &[u64; SLOTS]| {
            let t = Instant::now();
            loop {
                if let Some(x) = p.fresh(sent) {
                    return x;
                }
                assert!(t.elapsed() < Duration::from_secs(5), "no picture");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        p.offer(return_slot(4), &f, 64, 36);
        let (i, k, j) = wait(&sent);
        assert_eq!((i, &j[..2]), (7, &[0xFFu8, 0xD8][..]));
        p.offer(guest_slot(1), &f, 64, 36);
        while p.slots[0].ready.lock().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(p.fresh(&sent).unwrap().0, 7, "the oldest first");
        sent[i] = k;
        let (i, k, _) = wait(&sent);
        assert_eq!(i, 0);
        sent[i] = k;
        assert!(p.fresh(&sent).is_none(), "each picture once");
    }
}
