//! La main : quel poste commande chaque canal. Un seul à la fois ; un canal libre est pris par la
//! première commande d'antenne, un autre poste doit « Prendre la main ». En mémoire seulement ;
//! l'automatisation (tally, MOS, invités placés d'office) n'y est pas soumise.
use crate::user::User;
use serde::Serialize;
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Hand {
    /// Le poste ; sur un ordinateur non déclaré, la personne.
    pub id: String,
    pub name: String,
}

impl Hand {
    /// Le poste d'où vient cette personne ; None : Call lancé seul, ou un Core qui n'en dit pas.
    pub fn of(u: &User) -> Option<Hand> {
        let (id, name) = u.station.clone()?;
        Some(if id == "open" {
            Hand {
                id: format!("open:{}", u.id),
                name: if u.display.is_empty() {
                    u.name.clone()
                } else {
                    u.display.clone()
                },
            }
        } else {
            Hand { id, name }
        })
    }
}

#[derive(Default)]
pub struct Hands(Mutex<BTreeMap<u8, Hand>>);

impl Hands {
    /// Une commande d'antenne : le canal est à ce poste, ou le devient s'il est libre. Sinon,
    /// qui le tient.
    pub fn claim(&self, n: u8, who: Option<Hand>) -> Result<(), Hand> {
        let Some(who) = who else { return Ok(()) };
        let mut l = self.0.lock().unwrap();
        match l.get(&n) {
            Some(h) if h.id != who.id => Err(h.clone()),
            _ => {
                l.insert(n, who);
                Ok(())
            }
        }
    }

    /// Prend la main, quel que soit celui qui la tient ; rend celui qui la perd.
    pub fn take(&self, n: u8, who: Hand) -> Option<Hand> {
        let id = who.id.clone();
        self.0.lock().unwrap().insert(n, who).filter(|h| h.id != id)
    }

    /// Le poste qui commande ce canal.
    pub fn on(&self, n: u8) -> Option<Hand> {
        self.0.lock().unwrap().get(&n).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, name: &str, user: &str) -> User {
        User {
            id: user.into(),
            display: user.to_uppercase(),
            station: Some((id.into(), name.into())),
            ..User::default()
        }
    }

    #[test]
    fn one_station_at_a_time() {
        let h = Hands::default();
        let (a, b) = (at("1", "Son", "ann"), at("2", "Plateau", "bob"));
        assert!(h.claim(1, Hand::of(&a)).is_ok() && h.claim(1, Hand::of(&a)).is_ok());
        assert_eq!(h.claim(1, Hand::of(&b)).unwrap_err().name, "Son");
        // Un autre canal est libre ; sans poste (Call seul), rien n'est tenu.
        assert!(h.claim(2, Hand::of(&b)).is_ok() && h.claim(1, None).is_ok());
        let lost = h.take(1, Hand::of(&b).unwrap());
        assert_eq!(lost.map(|x| x.name), Some("Son".into()));
        assert!(h.take(1, Hand::of(&b).unwrap()).is_none());
        assert!(h.claim(1, Hand::of(&a)).is_err());
        // Un ordinateur non déclaré : chaque personne compte pour un poste.
        let (x, y) = (at("open", "", "ann"), at("open", "", "bob"));
        assert!(h.claim(3, Hand::of(&x)).is_ok());
        assert_eq!(h.claim(3, Hand::of(&y)).unwrap_err().name, "ANN");
        assert!(h.on(2).is_some() && h.on(4).is_none());
    }
}
