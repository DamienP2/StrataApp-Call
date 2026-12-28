//! Ce qui tourne pour chaque canal : l'arrivée de son invité (décodeurs) et son retour (codeurs).
//! Revu après chaque changement (un invité placé, un format, un réglage) et toutes les secondes :
//! ce qui doit tourner tourne, le reste s'arrête.
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use crate::{
    engine::Rt,
    media::{Feed, Ingest, Return, ReturnSrc},
    model::{Fmt, CHANNELS},
    rtc::Peer,
    App,
};

#[derive(Default)]
struct ChanRt {
    ingest: Option<Ingest>,
    ret: Option<Return>,
    /// Le lien WebRTC dont ils se servent : un autre (la page rechargée), et ils repartent.
    peer: usize,
    ret_src: ReturnSrc,
    /// Le dernier échec de démarrage (dit une fois).
    error: Option<String>,
    /// Le dernier échec du retour.
    ret_error: Option<String>,
}

/// Ce que la régie doit savoir d'un canal qui ne marche pas.
#[derive(Default)]
pub struct Status {
    pub error: Option<String>,
    pub ret_error: Option<String>,
    /// Depuis quand l'arrivée et le retour tournent.
    pub since: Option<std::time::Instant>,
    pub ret_since: Option<std::time::Instant>,
    /// Une image décodée est arrivée.
    pub decoded: bool,
    /// La dernière erreur des décodeurs.
    pub decoder: Option<String>,
}

#[derive(Default)]
pub struct Media {
    chans: Mutex<Vec<ChanRt>>,
    /// Les liens WebRTC des invités, par invité.
    pub peers: Mutex<HashMap<String, Arc<Peer>>>,
    /// Un tour de revue à la fois.
    busy: tokio::sync::Mutex<()>,
}

impl Media {
    pub fn new() -> Media {
        Media {
            chans: Mutex::new((0..CHANNELS).map(|_| ChanRt::default()).collect()),
            ..Media::default()
        }
    }

    pub fn peer(&self, id: &str) -> Option<Arc<Peer>> {
        self.peers.lock().unwrap().get(id).cloned()
    }

    /// Pour un tour du son : ce qui arrive, où va le retour.
    pub fn snapshot(&self) -> Vec<Rt> {
        self.chans
            .lock()
            .unwrap()
            .iter()
            .map(|c| Rt {
                feed: c.ingest.as_ref().map(|i| i.feed.clone()),
                ret: c.ret.as_ref().map(|r| r.audio.clone()),
            })
            .collect()
    }

    pub fn feed(&self, n: u8) -> Option<Arc<Feed>> {
        let c = self.chans.lock().unwrap();
        c.get(n as usize - 1)?
            .ingest
            .as_ref()
            .map(|i| i.feed.clone())
    }

    pub fn status(&self, n: u8) -> Status {
        let c = self.chans.lock().unwrap();
        let Some(c) = c.get(n as usize - 1) else {
            return Status::default();
        };
        Status {
            error: c.error.clone(),
            ret_error: c.ret_error.clone(),
            since: c.ingest.as_ref().map(|i| i.since),
            ret_since: c.ret.as_ref().map(|r| r.since),
            decoded: c.ingest.as_ref().is_some_and(|i| i.feed.decoded()),
            decoder: c.ingest.as_ref().and_then(|i| i.decoder_error()),
        }
    }

    /// La vignette de ce qui arrive sur un canal.
    pub fn thumb(&self, n: u8) -> Option<Vec<u8>> {
        self.feed(n)?.thumb.lock().unwrap().clone()
    }

    /// La vignette du retour envoyé à l'invité d'un canal.
    pub fn return_thumb(&self, n: u8) -> Option<Vec<u8>> {
        let c = self.chans.lock().unwrap();
        let t = c
            .get(n as usize - 1)?
            .ret
            .as_ref()?
            .thumb
            .lock()
            .unwrap()
            .clone();
        t
    }

    /// Un retour image part-il (une image il y a moins de 2 s) ?
    pub fn return_live(&self, n: u8) -> bool {
        let c = self.chans.lock().unwrap();
        c.get(n as usize - 1)
            .and_then(|c| c.ret.as_ref())
            .is_some_and(|r| {
                crate::model::now_ms()
                    .saturating_sub(r.live.load(std::sync::atomic::Ordering::Relaxed))
                    < 2000
            })
    }

    /// Revoit chaque canal.
    pub async fn reconcile(&self, app: &App) {
        if app.demo.is_some() {
            return;
        }
        let _busy = self.busy.lock().await;
        let s = app.settings();
        let sources = app.core.sources();
        let mxl = app.mxl();
        for n in 1..=CHANNELS as u8 {
            let i = n as usize - 1;
            let (want, fmt): (Option<String>, Fmt) = {
                let b = app.hub.board.lock().unwrap();
                (b.channels[i].guest.clone(), b.channels[i].fmt)
            };
            let peer = want
                .as_deref()
                .and_then(|g| self.peer(g))
                .filter(|p| p.connected.load(std::sync::atomic::Ordering::Relaxed));
            let key = peer.as_ref().map_or(0, |p| Arc::as_ptr(p) as usize);
            let other = {
                let mut c = self.chans.lock().unwrap();
                std::mem::replace(&mut c[i].peer, key) != key
            };
            let cfg = s.channel(n);
            let src = ReturnSrc {
                video: sources
                    .iter()
                    .find(|x| x.key == cfg.ret_video)
                    .and_then(|x| x.video.clone()),
                kbps: s.return_kbps,
                height: s.return_height,
            };
            // L'arrivée.
            let restart_in = {
                let c = self.chans.lock().unwrap();
                match (&c[i].ingest, &want, &peer) {
                    (Some(g), Some(w), Some(_)) => other || &g.guest != w || g.fmt != fmt,
                    (None, Some(_), Some(_)) => true,
                    (Some(_), _, _) => true,
                    _ => false,
                }
            };
            if want.is_none() {
                let mut c = self.chans.lock().unwrap();
                c[i].error = None;
                c[i].ret_error = None;
            }
            if restart_in {
                let old = self.chans.lock().unwrap()[i].ingest.take();
                drop(old);
                if let (Some(g), Some(p)) = (&want, &peer) {
                    match Ingest::start(
                        n,
                        g,
                        fmt,
                        p.clone(),
                        &app.tmp_dir(),
                        app.fluidity.channel(n),
                        app.pictures.clone(),
                    ) {
                        Ok(ing) => {
                            let mut c = self.chans.lock().unwrap();
                            c[i].ingest = Some(ing);
                            c[i].error = None;
                        }
                        Err(e) => {
                            let mut c = self.chans.lock().unwrap();
                            if c[i].error.as_deref() != Some(e.as_str()) {
                                tracing::warn!("WARN channel {n}: {e}");
                                c[i].error = Some(e);
                            }
                        }
                    }
                }
            }
            // Le retour.
            let restart_ret = {
                let c = self.chans.lock().unwrap();
                match (&c[i].ret, &want, &peer) {
                    (Some(r), Some(w), Some(_)) => other || &r.guest != w || c[i].ret_src != src,
                    (None, Some(_), Some(_)) => true,
                    (Some(_), _, _) => true,
                    _ => false,
                }
            };
            if restart_ret {
                let old = self.chans.lock().unwrap()[i].ret.take();
                drop(old);
                if let (Some(g), Some(p)) = (&want, &peer) {
                    match Return::start(
                        n,
                        g,
                        p.clone(),
                        src.clone(),
                        mxl.clone(),
                        app.pictures.clone(),
                    )
                    .await
                    {
                        Ok(r) => {
                            let mut c = self.chans.lock().unwrap();
                            c[i].ret = Some(r);
                            c[i].ret_src = src;
                            c[i].ret_error = None;
                        }
                        Err(e) => {
                            let mut c = self.chans.lock().unwrap();
                            if c[i].ret_error.as_deref() != Some(e.as_str()) {
                                tracing::warn!("WARN channel {n} return: {e}");
                                c[i].ret_error = Some(e);
                            }
                        }
                    }
                }
            }
        }
    }
}
