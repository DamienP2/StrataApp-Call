//! Les sorties des canaux : chaque canal donne ses flux MXL (`call/<n>`, image et son) à la
//! destination du Core réglée pour lui (sinon celle qui s'appelle « Call <n> »), par le
//! mécanisme `[outputs]` du Core. Revu toutes les 3 s : un Core relancé, une destination changée,
//! tout revient seul ; une destination qui n'est plus voulue est rendue.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use crate::{core::destination_for, engine::channel_flow, model::CHANNELS, App};

#[derive(Default)]
pub struct Outputs {
    started: Mutex<BTreeSet<String>>,
    /// Le dernier refus du Core, par destination.
    errors: Mutex<BTreeMap<String, String>>,
    wake: (Mutex<bool>, Condvar),
}

impl Outputs {
    pub fn poke(&self) {
        *self.wake.0.lock().unwrap() = true;
        self.wake.1.notify_all();
    }

    fn wait(&self) {
        let g = self.wake.0.lock().unwrap();
        let (mut g, _) = self
            .wake
            .1
            .wait_timeout_while(g, Duration::from_secs(3), |w| !*w)
            .unwrap();
        *g = false;
    }

    fn reconcile(&self, app: &App) {
        let listed = app.core.destinations();
        if listed.is_empty() {
            return;
        }
        let s = app.settings();
        let want: BTreeMap<String, String> = (1..=CHANNELS as u8)
            .filter_map(|n| {
                Some((
                    destination_for(&listed, &s.channel(n).output, n)?,
                    channel_flow(n),
                ))
            })
            .collect();
        let ours = format!("{}/", crate::core::app_id());
        let source_of = |id: &str| {
            listed
                .iter()
                .find(|d| d["id"] == id)
                .map(|d| d["source"].as_str().unwrap_or("").to_string())
        };
        for (id, flow) in &want {
            match source_of(id) {
                None => {
                    self.started.lock().unwrap().remove(id);
                }
                Some(src) if &src == flow && self.started.lock().unwrap().contains(id) => {}
                Some(_) => match app.core.start_destination(id, flow) {
                    Ok(()) => {
                        tracing::info!("{flow} sent to the destination {id} of the Core");
                        self.started.lock().unwrap().insert(id.clone());
                        self.errors.lock().unwrap().remove(id);
                    }
                    Err(e) => {
                        let mut errs = self.errors.lock().unwrap();
                        if errs.get(id) != Some(&e) {
                            tracing::warn!("WARN destination {id}: {e}");
                            errs.insert(id.clone(), e);
                        }
                    }
                },
            }
        }
        let gone: Vec<String> = listed
            .iter()
            .filter_map(|d| {
                let id = d["id"].as_str()?;
                let src = d["source"].as_str().unwrap_or("");
                let mine = self.started.lock().unwrap().contains(id) || src.starts_with(&ours);
                (mine && !want.contains_key(id) && !src.is_empty()).then(|| id.to_string())
            })
            .collect();
        for id in gone {
            match app.core.stop_destination(&id) {
                Ok(()) => {
                    tracing::info!("the destination {id} of the Core given back");
                    self.started.lock().unwrap().remove(&id);
                }
                Err(e) => tracing::warn!("WARN destination {id}: {e}"),
            }
        }
    }

    /// Toutes rendues (Call s'arrête).
    pub fn give_back_all(&self, app: &App) {
        let ids: Vec<String> = self.started.lock().unwrap().iter().cloned().collect();
        for id in ids {
            let _ = app.core.stop_destination(&id);
        }
        self.started.lock().unwrap().clear();
    }
}

pub fn run(app: Arc<App>) {
    loop {
        app.outputs.reconcile(&app);
        app.outputs.wait();
    }
}

/// Le nom de la destination d'un canal (pour la régie), d'après la liste du Core.
pub fn label(app: &App, n: u8) -> Option<String> {
    if let Some(d) = &app.demo {
        return Some(d.output(n));
    }
    let listed = app.core.destinations();
    let id = destination_for(&listed, &app.settings().channel(n).output, n)?;
    Some(
        listed
            .iter()
            .find(|d| d["id"] == id.as_str())
            .and_then(|d| d["name"].as_str().map(str::to_string))
            .unwrap_or(id),
    )
}

/// Ce qui empêche la sortie d'un canal, en clair (pour la régie).
pub fn problem(app: &App, n: u8) -> Option<String> {
    if app.demo.is_some() {
        return None;
    }
    let (listed, err) = app.core.destinations_checked();
    if let Some(e) = err {
        return Some(format!("Sortie : destinations du Core illisibles ({e})"));
    }
    let Some(id) = destination_for(&listed, &app.settings().channel(n).output, n) else {
        return Some(format!(
            "Sortie : pas de destination « Call {n} » dans le Core"
        ));
    };
    if !listed.iter().any(|d| d["id"] == id.as_str()) {
        return Some(format!("Sortie : destination {id} absente du Core"));
    }
    let e = app.outputs.errors.lock().unwrap().get(&id).cloned()?;
    Some(format!("Sortie : {e}"))
}
