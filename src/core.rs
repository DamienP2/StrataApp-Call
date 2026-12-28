//! Ce que Call demande au Core, sur la machine (`STRATA_CORE_URL`) : le matériel partagé (les flux
//! son ST 2110 : leurs noms, leurs voies ; le domaine MXL), les sources (les retours, la matrice),
//! ses destinations (les sorties des canaux et de la matrice), ce que le Core règle pour lui
//! (dossiers, envois) et les envois de fichiers.
//! Les réponses sont gardées un instant.
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Une source du serveur (`GET /api/sources`).
#[derive(Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Source {
    pub key: String,
    pub label: String,
    pub kind: String,
    pub way: String,
    pub video: Option<String>,
    pub audio: Vec<String>,
}

/// Un flux son ST 2110 du serveur.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioFlow {
    /// Son nom MXL (`2110/<flux>`).
    pub name: String,
    pub label: String,
    pub input: bool,
    pub channels: u32,
}

type Cached = Option<(Instant, Arc<Value>)>;

#[derive(Default)]
struct Cache {
    shared: Cached,
    sources: Cached,
    runtime: Cached,
    dests: Cached,
}

/// La dernière liste lue sans erreur : gardée quand le Core ne répond plus (les retours en cours
/// ne s'arrêtent pas pour un appel manqué), avec l'erreur pour la montrer.
#[derive(Default)]
struct Last {
    sources: Vec<Source>,
    dests: Vec<Value>,
}

const APP_HEADER: &str = "X-Strata-App";

pub fn app_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| std::env::var("STRATA_APP_ID").unwrap_or_else(|_| "call".into()))
}

pub struct Core {
    base: String,
    agent: ureq::Agent,
    cache: Mutex<Cache>,
    last: Mutex<Last>,
}

impl Core {
    pub fn new(base: &str) -> Core {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(4)))
            .http_status_as_error(false)
            .build()
            .into();
        Core {
            base: base.trim_end_matches('/').to_string(),
            agent,
            cache: Mutex::new(Cache::default()),
            last: Mutex::new(Last::default()),
        }
    }

    pub fn get(&self, path: &str) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let mut res = self
            .agent
            .get(&url)
            .header(APP_HEADER, app_id())
            .call()
            .map_err(|e| format!("Core {path}: {e}"))?;
        if !res.status().is_success() {
            let why = res.body_mut().read_json::<Value>().ok().and_then(|v| {
                v["error"]
                    .as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_str().map(str::to_string))
            });
            return Err(match why {
                Some(w) => format!("Core {path}: {} ({w})", res.status()),
                None => format!("Core {path}: {}", res.status()),
            });
        }
        res.body_mut()
            .with_config()
            .limit(16 << 20)
            .read_json::<Value>()
            .map_err(|e| format!("Core {path}: {e}"))
    }

    /// Une attente longue (`secs` au plus).
    pub fn long_get(&self, path: &str, secs: u64) -> Result<Value, String> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(secs)))
            .http_status_as_error(false)
            .build()
            .into();
        let mut res = agent
            .get(&format!("{}{path}", self.base))
            .header(APP_HEADER, app_id())
            .call()
            .map_err(|e| format!("Core {path}: {e}"))?;
        if !res.status().is_success() {
            return Err(format!("Core {path}: {}", res.status()));
        }
        res.body_mut()
            .with_config()
            .limit(64 << 20)
            .read_json::<Value>()
            .map_err(|e| format!("Core {path}: {e}"))
    }

    pub fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let url = format!("{}{path}", self.base);
        let res = match (method, body) {
            ("POST", Some(b)) => self
                .agent
                .post(&url)
                .header(APP_HEADER, app_id())
                .send_json(b),
            ("POST", None) => self
                .agent
                .post(&url)
                .header(APP_HEADER, app_id())
                .send_empty(),
            ("PUT", Some(b)) => self
                .agent
                .put(&url)
                .header(APP_HEADER, app_id())
                .send_json(b),
            ("DELETE", _) => self.agent.delete(&url).header(APP_HEADER, app_id()).call(),
            _ => return Err(format!("unsupported method {method}")),
        };
        let mut res = res.map_err(|e| format!("Core {path}: {e}"))?;
        let ok = res.status().is_success();
        let status = res.status();
        let v = res.body_mut().read_json::<Value>().unwrap_or(Value::Null);
        if !ok {
            let why = v["error"]
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| status.to_string());
            return Err(format!("Core {path}: {why}"));
        }
        Ok(v)
    }

    fn cached(
        &self,
        pick: fn(&mut Cache) -> &mut Cached,
        path: &str,
        keep: Duration,
    ) -> Result<Arc<Value>, String> {
        if let Some((t, v)) = pick(&mut self.cache.lock().unwrap()) {
            if t.elapsed() < keep {
                return Ok(v.clone());
            }
        }
        let v = Arc::new(self.get(path)?);
        *pick(&mut self.cache.lock().unwrap()) = Some((Instant::now(), v.clone()));
        Ok(v)
    }

    /// Oublie ce qui est gardé (le Core a changé ses réglages pour Call).
    pub fn forget(&self) {
        *self.cache.lock().unwrap() = Cache::default();
    }

    pub fn shared(&self) -> Result<Arc<Value>, String> {
        self.cached(
            |c| &mut c.shared,
            "/api/hardware/shared",
            Duration::from_secs(5),
        )
    }

    pub fn mxl_domain(&self) -> Option<String> {
        self.shared().ok()?["mxl"]["domain"]
            .as_str()
            .map(str::to_string)
    }

    pub fn audio_flows(&self) -> Vec<AudioFlow> {
        self.shared().map(|v| audio_flows(&v)).unwrap_or_default()
    }

    /// Les sources du serveur, sans ce que Call écrit lui-même.
    pub fn sources(&self) -> Vec<Source> {
        self.sources_checked().0
    }

    /// Les sources, et l'erreur s'il n'a pas pu les lire (la dernière liste lue reste alors).
    pub fn sources_checked(&self) -> (Vec<Source>, Option<String>) {
        let read = self
            .cached(|c| &mut c.sources, "/api/sources", Duration::from_secs(3))
            .and_then(|v| {
                serde_json::from_value::<Vec<Source>>(v["sources"].clone())
                    .map_err(|e| format!("Core /api/sources: {e}"))
            });
        let mut last = self.last.lock().unwrap();
        match read {
            Ok(list) => {
                last.sources = list.into_iter().filter(|s| !own(s)).collect();
                (last.sources.clone(), None)
            }
            Err(e) => (last.sources.clone(), Some(e)),
        }
    }

    /// Ce que les entrées de Call peuvent prendre, comme dans le Routage du Core (ni ce que Call
    /// écrit, ni ce qui ferait une boucle).
    pub fn choices(&self) -> Result<Choices, String> {
        let v = self.get(&format!("/api/apps/{}/inputs", app_id()))?;
        Ok(choices(&v["sources"]))
    }

    /// Relie `source` à l'entrée `input` de Call (vide : aucune), le même lien que dans le Routage :
    /// le Core vérifie, puis le dit à Call (`PUT /strata/inputs/<id>`).
    pub fn link_input(&self, input: &str, source: &str) -> Result<(), String> {
        let path = format!("/api/apps/{}/inputs/{}", app_id(), segment(input));
        self.send(
            "PUT",
            &path,
            Some(&json!({ "source": source, "force": true })),
        )
        .map(|_| ())
    }

    pub fn runtime(&self) -> Result<Arc<Value>, String> {
        let path = format!("/api/apps/{}/runtime", app_id());
        self.cached(|c| &mut c.runtime, &path, Duration::from_secs(10))
    }

    /// Les destinations que Call peut utiliser.
    pub fn destinations(&self) -> Vec<Value> {
        self.destinations_checked().0
    }

    /// Les destinations, et l'erreur s'il n'a pas pu les lire.
    pub fn destinations_checked(&self) -> (Vec<Value>, Option<String>) {
        let path = format!("/api/apps/{}/destinations", app_id());
        let read = self.cached(|c| &mut c.dests, &path, Duration::from_secs(2));
        let mut last = self.last.lock().unwrap();
        match read {
            Ok(v) => {
                last.dests = v["destinations"].as_array().cloned().unwrap_or_default();
                (last.dests.clone(), None)
            }
            Err(e) => (last.dests.clone(), Some(e)),
        }
    }

    pub fn start_destination(&self, dest: &str, flow: &str) -> Result<(), String> {
        let path = format!(
            "/api/apps/{}/destinations/{}/start",
            app_id(),
            segment(dest)
        );
        self.send("POST", &path, Some(&json!({ "source": flow })))
            .map(|_| ())?;
        self.cache.lock().unwrap().dests = None;
        Ok(())
    }

    pub fn stop_destination(&self, dest: &str) -> Result<(), String> {
        let path = format!("/api/apps/{}/destinations/{}/stop", app_id(), segment(dest));
        self.send("POST", &path, None).map(|_| ())?;
        self.cache.lock().unwrap().dests = None;
        Ok(())
    }

    /// Un fichier envoyé vers un serveur de stockage permis.
    pub fn send_file(
        &self,
        server: &str,
        file: &str,
        dir: &str,
        name: &str,
    ) -> Result<String, String> {
        let path = format!("/api/apps/{}/sends", app_id());
        let v = self.send(
            "POST",
            &path,
            Some(&json!({ "server": server, "file": file, "dir": dir, "name": name })),
        )?;
        Ok(v["id"].as_str().unwrap_or_default().to_string())
    }

    pub fn send_state(&self, id: &str) -> Result<Value, String> {
        self.get(&format!("/api/apps/{}/sends/{}", app_id(), segment(id)))
    }
}

/// Une source à choisir.
#[derive(serde::Serialize, Clone, Debug, PartialEq)]
pub struct Choice {
    pub key: String,
    pub label: String,
}

/// Les sources à choisir pour une image, et pour un son.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Default)]
pub struct Choices {
    pub picture: Vec<Choice>,
    pub sound: Vec<Choice>,
}

/// Les sources de `GET /api/apps/call/inputs`, selon ce qu'elles portent.
fn choices(sources: &Value) -> Choices {
    let mut c = Choices::default();
    for x in sources.as_array().into_iter().flatten() {
        let Some(key) = x["key"].as_str().filter(|k| !k.is_empty()) else {
            continue;
        };
        let label = x["label"].as_str().filter(|l| !l.is_empty()).unwrap_or(key);
        let one = Choice {
            key: key.into(),
            label: label.into(),
        };
        if x["video"] == true {
            c.picture.push(one.clone());
        }
        if x["audio"] == true {
            c.sound.push(one);
        }
    }
    c
}

/// Une source faite des flux de Call lui-même (ses canaux) : jamais un retour.
fn own(s: &Source) -> bool {
    let ours = format!("{}/", app_id());
    let mine: Vec<String> = (1..=crate::model::CHANNELS as u8)
        .flat_map(|n| {
            let v = crate::engine::channel_flow(n);
            let a = format!("{v}/audio");
            [
                strata_mxl::flow_id(&v).to_string(),
                strata_mxl::flow_id(&a).to_string(),
            ]
        })
        .collect();
    let is_mine = |name: &str| {
        name.starts_with(&ours)
            || name
                .strip_prefix("uuid:")
                .is_some_and(|u| mine.iter().any(|m| m.eq_ignore_ascii_case(u)))
    };
    s.way == "out" || s.video.as_deref().is_some_and(is_mine) || s.audio.iter().any(|a| is_mine(a))
}

/// Les flux son de `/api/hardware/shared`.
pub fn audio_flows(shared: &Value) -> Vec<AudioFlow> {
    shared["flows"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|f| f["essence"] == "audio")
                .filter_map(|f| {
                    let id = f["id"].as_str()?;
                    let name = f["name"].as_str().unwrap_or(id);
                    Some(AudioFlow {
                        name: format!("2110/{id}"),
                        label: name.to_string(),
                        input: f["direction"] != "output",
                        channels: f["channels"].as_u64().unwrap_or(2).max(1) as u32,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// La destination d'un canal : celle réglée, sinon celle qui s'appelle « Call <n> ».
pub fn destination_for(dests: &[Value], set: &str, n: u8) -> Option<String> {
    if !set.is_empty() {
        return Some(set.to_string());
    }
    let want = format!("call {n}");
    dests
        .iter()
        .find(|d| {
            d["name"]
                .as_str()
                .is_some_and(|x| x.trim().to_lowercase() == want)
        })
        .and_then(|d| d["id"].as_str().map(str::to_string))
}

pub fn segment(s: &str) -> String {
    encode(s).replace('/', "%2F")
}

pub fn encode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choices_by_what_a_source_carries() {
        let c = choices(&json!([
            {"key": "2110in/pgm", "label": "PGM", "video": true, "audio": true},
            {"key": "2110in/n1", "label": "", "video": false, "audio": true},
            {"key": "", "label": "?", "video": true, "audio": true},
        ]));
        let names = |l: &[Choice]| l.iter().map(|x| x.label.clone()).collect::<Vec<_>>();
        assert_eq!(names(&c.picture), ["PGM"]);
        assert_eq!(names(&c.sound), ["PGM", "2110in/n1"]);
        assert_eq!(choices(&Value::Null), Choices::default());
    }

    #[test]
    fn flows_and_destinations() {
        let shared = json!({ "flows": [
            { "id": "odin-rx", "name": "ODIN → Strata", "direction": "input", "essence": "audio", "channels": 8 },
            { "id": "cam1", "name": "CAM 1", "essence": "video" },
        ]});
        let f = audio_flows(&shared);
        assert_eq!(f.len(), 1);
        assert_eq!(
            (f[0].name.as_str(), f[0].channels, f[0].input),
            ("2110/odin-rx", 8, true)
        );
        let d = vec![
            json!({"id": "2110:c1", "name": "Call 1"}),
            json!({"id": "2110:c2", "name": " call 2 "}),
        ];
        assert_eq!(destination_for(&d, "", 2).as_deref(), Some("2110:c2"));
        assert_eq!(destination_for(&d, "ndi:x", 2).as_deref(), Some("ndi:x"));
        assert_eq!(destination_for(&d, "", 3), None);
        assert_eq!(segment("2110:a/b"), "2110%3Aa%2Fb");
    }

    #[test]
    fn own_flows_are_not_returns() {
        let src = |video: Option<String>, audio: Vec<String>, way: &str| Source {
            key: "k".into(),
            way: way.into(),
            video,
            audio,
            ..Source::default()
        };
        let v3 = format!("uuid:{}", strata_mxl::flow_id("call/3"));
        let a1 = format!(
            "uuid:{}",
            strata_mxl::flow_id("call/1/audio")
                .to_string()
                .to_uppercase()
        );
        assert!(own(&src(Some(v3), vec![a1.clone()], "app")));
        assert!(own(&src(None, vec![a1], "app")));
        assert!(own(&src(Some("call/2".into()), vec![], "app")));
        assert!(own(&src(Some("2110/pgm".into()), vec![], "out")));
        assert!(!own(&src(
            Some("pattern/mire1".into()),
            vec!["pattern/mire1/audio".into()],
            "in"
        )));
        let other = format!("uuid:{}", strata_mxl::flow_id("graphics/pgm"));
        assert!(!own(&src(Some(other), vec![], "app")));
    }
}
