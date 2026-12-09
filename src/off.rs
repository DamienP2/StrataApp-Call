//! L'Off : un entretien en visio entre un journaliste (dans la régie, son navigateur) et un invité
//! Off, enregistré. Le serveur relaie l'image et le son de l'un vers l'autre (VP8 et Opus tels
//! quels) et les envoie à l'enregistreur.
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc::UnboundedSender;

use crate::{
    hub::Recording,
    media::Recorder,
    model::{now_ms, short_id},
    rtc::Peer,
    App,
};

#[derive(Default)]
pub struct OffSt {
    /// L'invité de l'entretien.
    pub guest: Option<String>,
    /// Le lien du journaliste et sa régie (pour sa signalisation).
    pub jpeer: Option<Arc<Peer>>,
    pub jtx: Option<UnboundedSender<String>>,
    pub juser: String,
    pub jsession: u64,
    pub rec: Option<Recorder>,
    /// Les deux liens branchés l'un sur l'autre.
    linked: Option<(String, usize)>,
}

#[derive(Default)]
pub struct Off {
    pub st: Mutex<OffSt>,
}

impl Off {
    /// Branche (ou débranche) l'invité et le journaliste l'un sur l'autre.
    pub fn relink(&self, app: &Arc<App>) {
        let mut st = self.st.lock().unwrap();
        let gpeer = st.guest.as_deref().and_then(|g| app.media.peer(g));
        let want = match (&st.guest, &gpeer, &st.jpeer) {
            (Some(g), Some(gp), Some(jp)) => Some((
                g.clone(),
                Arc::as_ptr(gp) as usize ^ Arc::as_ptr(jp) as usize,
            )),
            _ => None,
        };
        if want == st.linked {
            return;
        }
        // Débranche l'ancien.
        if let Some((g, _)) = st.linked.take() {
            if let Some(gp) = app.media.peer(&g) {
                let mut s = gp.sinks.lock().unwrap();
                s.video_track = None;
                s.audio_track = None;
            }
            if let Some(jp) = &st.jpeer {
                let mut s = jp.sinks.lock().unwrap();
                s.video_track = None;
                s.audio_track = None;
            }
            if let Some(r) = st.rec.take() {
                let (a, u) = (app.clone(), st.juser.clone());
                std::thread::spawn(move || finish(&a, r, &u, &g));
            }
        }
        if let (Some(w), Some(gp), Some(jp)) = (&want, &gpeer, &st.jpeer) {
            {
                let mut s = gp.sinks.lock().unwrap();
                s.video_track = Some(jp.video_out.clone());
                s.audio_track = Some(jp.audio_out.clone());
            }
            {
                let mut s = jp.sinks.lock().unwrap();
                s.video_track = Some(gp.video_out.clone());
                s.audio_track = Some(gp.audio_out.clone());
            }
            gp.key_frame();
            jp.key_frame();
            st.linked = Some(w.clone());
        }
    }

    pub fn recording(&self) -> Option<(u64, bool)> {
        self.st
            .lock()
            .unwrap()
            .rec
            .as_ref()
            .map(|r| (r.started, r.mixed))
    }

    /// Lance l'enregistrement de l'entretien.
    pub fn start_recording(&self, app: &App, mixed: bool) -> Result<(), String> {
        let mut st = self.st.lock().unwrap();
        if st.rec.is_some() {
            return Ok(());
        }
        let g = st.guest.clone().ok_or("no guest")?;
        let gp = app.media.peer(&g).ok_or("the guest is not connected")?;
        let jp = st.jpeer.clone().ok_or("join the interview first")?;
        let name = {
            let b = app.hub.board.lock().unwrap();
            b.guests.get(&g).map(|x| x.name.clone()).unwrap_or_default()
        };
        let file = format!("{}-{}", safe(&name), short_id());
        st.rec = Some(Recorder::start(
            &app.recordings_dir(),
            &app.tmp_dir(),
            &file,
            mixed,
            gp,
            jp,
        )?);
        Ok(())
    }

    pub fn stop_recording(&self, app: &App) {
        let mut st = self.st.lock().unwrap();
        if let Some(r) = st.rec.take() {
            let g = st.guest.clone().unwrap_or_default();
            let u = st.juser.clone();
            drop(st);
            finish(app, r, &u, &g);
        }
    }
}

/// Le fichier fermé, l'enregistrement noté.
fn finish(app: &App, r: Recorder, by: &str, guest: &str) {
    let (name, show) = {
        let b = app.hub.board.lock().unwrap();
        b.guests
            .get(guest)
            .map(|g| (g.name.clone(), g.show.clone()))
            .unwrap_or_default()
    };
    let started = r.started;
    let mixed = r.mixed;
    let file = r.stop();
    let bytes = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    let rec = Recording {
        id: short_id(),
        guest: name,
        show,
        by: by.to_string(),
        file: file.display().to_string(),
        mixed,
        start: started,
        secs: now_ms().saturating_sub(started) / 1000,
        bytes,
        send: None,
        send_id: None,
    };
    tracing::info!("recorded {}", rec.file);
    app.hub.recordings.lock().unwrap().insert(0, rec);
    app.save();
    app.hub.bump();
}

/// Un nom de fichier sûr.
pub fn safe(s: &str) -> String {
    let t: String = s
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .split('-')
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join("-");
    if t.is_empty() {
        "off".into()
    } else {
        t.chars().take(40).collect()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn safe_names() {
        assert_eq!(super::safe("Paul Girard / Éco"), "Paul-Girard-Éco");
        assert_eq!(super::safe("../"), "off");
    }
}
