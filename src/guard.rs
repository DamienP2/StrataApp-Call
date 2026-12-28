//! La garde du côté public : un nombre de requêtes par adresse IP, le blocage d'une adresse qui
//! essaie trop de jetons faux, et le journal des connexions (acceptée, refusée, expirée…), gardé
//! dans `connections.jsonl` et montré dans la régie.
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    io::Write,
    net::IpAddr,
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

use crate::model::now_ms;

/// Requêtes par minute et par adresse (page, fichiers, signalisation).
const PER_MINUTE: f64 = 120.0;
/// Jetons faux avant blocage, sur 10 min ; puis 15 min de blocage.
const FAILS: u32 = 10;
const FAIL_WINDOW: Duration = Duration::from_secs(600);
const BLOCK: Duration = Duration::from_secs(900);
const KEEP: usize = 500;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Entry {
    pub at: u64,
    pub ip: String,
    /// L'invitation (id), s'il y en a une.
    pub invite: String,
    pub name: String,
    /// accepted, refused, expired, early, revoked, taken, limited, blocked, relay, relay-refused…
    pub result: String,
}

struct Fails {
    n: u32,
    since: Instant,
    blocked: Option<Instant>,
}

pub struct Guard {
    buckets: Mutex<HashMap<IpAddr, (f64, Instant)>>,
    fails: Mutex<HashMap<IpAddr, Fails>>,
    log: Mutex<VecDeque<Entry>>,
    file: Option<PathBuf>,
}

impl Guard {
    pub fn new(file: Option<PathBuf>) -> Guard {
        let mut log = VecDeque::new();
        if let Some(f) = &file {
            if let Ok(t) = std::fs::read_to_string(f) {
                for l in t.lines().rev().take(KEEP) {
                    if let Ok(v) = serde_json::from_str::<serde_json::Value>(l) {
                        log.push_front(Entry {
                            at: v["at"].as_u64().unwrap_or(0),
                            ip: v["ip"].as_str().unwrap_or_default().into(),
                            invite: v["invite"].as_str().unwrap_or_default().into(),
                            name: v["name"].as_str().unwrap_or_default().into(),
                            result: v["result"].as_str().unwrap_or_default().into(),
                        });
                    }
                }
            }
        }
        Guard {
            buckets: Mutex::new(HashMap::new()),
            fails: Mutex::new(HashMap::new()),
            log: Mutex::new(log),
            file,
        }
    }

    /// Une requête de plus de cette adresse : passe-t-elle ?
    pub fn allow(&self, ip: IpAddr) -> bool {
        if self.blocked(ip) {
            return false;
        }
        let mut b = self.buckets.lock().unwrap();
        if b.len() > 10_000 {
            b.retain(|_, (_, t)| t.elapsed() < Duration::from_secs(120));
        }
        let now = Instant::now();
        let (tokens, last) = b.entry(ip).or_insert((PER_MINUTE, now));
        *tokens = (*tokens + last.elapsed().as_secs_f64() * PER_MINUTE / 60.0).min(PER_MINUTE);
        *last = now;
        if *tokens >= 1.0 {
            *tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// Bloquée (trop de jetons faux) ?
    pub fn blocked(&self, ip: IpAddr) -> bool {
        let mut f = self.fails.lock().unwrap();
        match f.get(&ip) {
            Some(Fails {
                blocked: Some(t), ..
            }) if t.elapsed() < BLOCK => true,
            Some(Fails {
                blocked: Some(_), ..
            }) => {
                f.remove(&ip);
                false
            }
            _ => false,
        }
    }

    /// Un jeton faux de cette adresse ; vrai si elle est maintenant bloquée.
    pub fn fail(&self, ip: IpAddr) -> bool {
        let mut f = self.fails.lock().unwrap();
        if f.len() > 10_000 {
            f.retain(|_, x| x.since.elapsed() < FAIL_WINDOW || x.blocked.is_some());
        }
        let e = f.entry(ip).or_insert(Fails {
            n: 0,
            since: Instant::now(),
            blocked: None,
        });
        if e.since.elapsed() > FAIL_WINDOW {
            *e = Fails {
                n: 0,
                since: Instant::now(),
                blocked: None,
            };
        }
        e.n += 1;
        if e.n >= FAILS && e.blocked.is_none() {
            e.blocked = Some(Instant::now());
            return true;
        }
        false
    }

    /// Une ligne de plus pour cette invitation, à l'adresse de sa dernière connexion.
    pub fn again(&self, invite: &str, result: &str) {
        let last = self
            .log
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|e| e.invite == invite)
            .map(|e| (e.ip.clone(), e.name.clone()));
        if let Some((ip, name)) = last.and_then(|(ip, n)| Some((ip.parse().ok()?, n))) {
            self.record(ip, invite, &name, result);
        }
    }

    /// Une ligne au journal.
    pub fn record(&self, ip: IpAddr, invite: &str, name: &str, result: &str) {
        let e = Entry {
            at: now_ms(),
            ip: ip.to_string(),
            invite: invite.into(),
            name: name.into(),
            result: result.into(),
        };
        tracing::info!("guest connection {ip} {invite} {result}");
        if let Some(f) = &self.file {
            if let Ok(mut fh) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(f)
            {
                let _ = writeln!(fh, "{}", serde_json::to_string(&e).unwrap_or_default());
            }
            // Le fichier ne grossit pas sans fin : on le réécrit avec les dernières lignes.
            if std::fs::metadata(f).is_ok_and(|m| m.len() > 4 << 20) {
                let keep: Vec<String> = self
                    .log
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|x| serde_json::to_string(x).unwrap_or_default())
                    .collect();
                let _ = std::fs::write(f, keep.join("\n") + "\n");
            }
        }
        let mut l = self.log.lock().unwrap();
        l.push_back(e);
        while l.len() > KEEP {
            l.pop_front();
        }
    }

    pub fn entries(&self) -> Vec<Entry> {
        self.log.lock().unwrap().iter().rev().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_and_blocks() {
        let g = Guard::new(None);
        let ip: IpAddr = "198.51.100.1".parse().unwrap();
        let n = (0..200).filter(|_| g.allow(ip)).count();
        assert!((120..=121).contains(&n), "{n}");
        let other: IpAddr = "198.51.100.2".parse().unwrap();
        assert!(g.allow(other));
        for i in 1..FAILS {
            assert!(!g.fail(other), "{i}");
        }
        assert!(g.fail(other));
        assert!(g.blocked(other) && !g.allow(other));
        g.record(other, "abc", "Ada", "blocked");
        assert_eq!(g.entries()[0].result, "blocked");
    }

    #[test]
    fn journal_on_disk() {
        let f = std::env::temp_dir().join(format!("call-guard-{}.jsonl", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let g = Guard::new(Some(f.clone()));
        g.record("198.51.100.3".parse().unwrap(), "i1", "Ada", "accepted");
        g.record("198.51.100.3".parse().unwrap(), "i1", "Ada", "expired");
        let back = Guard::new(Some(f.clone()));
        assert_eq!(back.entries().len(), 2);
        assert_eq!(back.entries()[0].result, "expired");
        std::fs::remove_file(f).unwrap();
    }
}
