//! Les sorties des canaux : chaque canal donne ses flux MXL (`call/<n>`, image et son) à la
//! destination que le Core lui donne (son canal « Call n », `/strata/outputs` : Réglages › Call ›
//! Sorties), par le mécanisme `[outputs]` du Core. Revu toutes les 3 s : un Core relancé, une
//! destination changée, tout revient seul ; une destination qui n'est plus voulue est rendue.
//!
//! En mode Matrice, un cinquième canal, « Matrice » (`mx`) : le micro de chaque invité sur sa voie
//! (`call/matrix`, son seul), vers le flux ST 2110 son que le Routage lui relie.
//!
//! Avant les canaux, la destination d'un canal était réglée ici (sinon celle qui s'appelle
//! « Call <n> ») : elle le reste tant que le Core ne l'a pas reprise (`/strata/outputs` la lui
//! dit), rien ne change à l'antenne.
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

use serde_json::{json, Value};

use crate::{
    config::Settings,
    core::destination_for,
    engine::{channel_flow, matrix_flow},
    model::CHANNELS,
    strata::MATRIX,
    App,
};

#[derive(Default)]
pub struct Outputs {
    started: Mutex<BTreeSet<String>>,
    /// Le dernier refus du Core, par destination.
    errors: Mutex<BTreeMap<String, String>>,
    /// Les destinations de Call, à la dernière lecture.
    listed: Mutex<Vec<Value>>,
    wake: (Mutex<bool>, Condvar),
}

/// L'id du canal du Core d'un canal de Call.
fn channel_id(n: u8) -> String {
    n.to_string()
}

/// La destination d'un canal : celle que le Core lui a donnée ; sinon, réservée à Call sans canal
/// (d'avant les canaux), celle d'avant (réglée, ou « Call <n> »).
pub fn held(listed: &[Value], s: &Settings, n: u8) -> Option<String> {
    if let Some(d) = given(listed, &channel_id(n)) {
        return Some(d);
    }
    let old = destination_for(listed, &s.channel(n).output, n)?;
    listed
        .iter()
        .any(|d| d["id"] == old.as_str() && d["channel"].as_str().unwrap_or("").is_empty())
        .then_some(old)
}

/// La destination que le Core a donnée au canal `id` (seulement elle : la matrice n'a rien d'avant).
fn given(listed: &[Value], id: &str) -> Option<String> {
    listed
        .iter()
        .find(|d| d["channel"].as_str() == Some(id))
        .and_then(|d| d["id"].as_str().map(str::to_string))
}

/// La destination de la matrice, à la dernière lecture (mode Matrice seulement).
pub fn matrix_dest(app: &App) -> Option<String> {
    if app.settings().builtin() {
        return None;
    }
    given(&app.outputs.listed.lock().unwrap(), MATRIX)
}

/// `GET /strata/outputs` : les canaux, une sortie chacun ; `outputs` : celle d'avant les canaux,
/// que le Core reprend ; `flow` : le flux MXL que le canal écrit, avec ou sans destination (la source
/// « Call n » du Core) ; `active` : un invité y est (sinon le Core ne propose pas cette source).
pub fn channels(app: &App) -> Value {
    let listed = app.outputs.listed.lock().unwrap().clone();
    let s = app.settings();
    let busy: Vec<bool> = {
        let b = app.hub.board.lock().unwrap();
        (1..=CHANNELS as u8).map(|n| b.on(n).is_some()).collect()
    };
    let mut l: Vec<Value> = (1..=CHANNELS as u8)
        .map(|n| {
            let before: Vec<String> = destination_for(&listed, &s.channel(n).output, n)
                .into_iter()
                .collect();
            json!({ "id": channel_id(n), "name": format!("Call {n}"), "many": false, "outputs": before, "flow": channel_flow(n),
                "active": busy[n as usize - 1], "group": n.to_string() })
        })
        .collect();
    if !s.builtin() {
        l.push(json!({ "id": MATRIX, "name": "Matrice", "many": false, "group": MATRIX }));
    }
    json!({ "channels": l })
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
        *self.listed.lock().unwrap() = listed.clone();
        let s = app.settings();
        let mut want: BTreeMap<String, String> = (1..=CHANNELS as u8)
            .filter_map(|n| Some((held(&listed, &s, n)?, channel_flow(n))))
            .collect();
        if let Some(d) = given(&listed, MATRIX).filter(|_| !s.builtin()) {
            want.insert(d, matrix_flow());
        }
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
    let id = held(&listed, &app.settings(), n)?;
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
    let Some(id) = held(&listed, &app.settings(), n) else {
        return Some("Sortie : aucune".to_string());
    };
    if !listed.iter().any(|d| d["id"] == id.as_str()) {
        return Some(format!("Sortie : destination {id} absente du Core"));
    }
    let e = app.outputs.errors.lock().unwrap().get(&id).cloned()?;
    Some(format!("Sortie : {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_core_gives_the_output_of_a_channel() {
        let mut s = Settings::default();
        s.channels[0].output = "sdi:c0/1".into();
        // Avant les canaux : réservées sans canal, la réglée et « Call 2 ».
        let before = vec![
            json!({ "id": "sdi:c0/1", "name": "SDI 1", "channel": "" }),
            json!({ "id": "ndi:x", "name": "Call 2" }),
        ];
        assert_eq!(held(&before, &s, 1).as_deref(), Some("sdi:c0/1"));
        assert_eq!(held(&before, &s, 2).as_deref(), Some("ndi:x"));
        assert_eq!(held(&before, &s, 3), None);
        // Reprises par le Core, puis la première donnée au canal 3.
        let after = vec![
            json!({ "id": "sdi:c0/1", "name": "SDI 1", "channel": "3" }),
            json!({ "id": "ndi:x", "name": "Call 2", "channel": "2" }),
        ];
        assert_eq!(held(&after, &s, 1), None);
        assert_eq!(held(&after, &s, 2).as_deref(), Some("ndi:x"));
        assert_eq!(held(&after, &s, 3).as_deref(), Some("sdi:c0/1"));
        // La matrice : seulement ce que le Core lui a donné.
        assert_eq!(given(&after, MATRIX), None);
        let mx = vec![json!({ "id": "2110:odin-tx", "name": "Odin", "channel": "mx" })];
        assert_eq!(given(&mx, MATRIX).as_deref(), Some("2110:odin-tx"));
    }
}
