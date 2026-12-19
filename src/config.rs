//! Les réglages de Call, réglés dans le Core (Réglages › Call) et gardés ici (`settings.json`,
//! droits 0600 : il porte le mot de passe SMTP). Rien de ce qui est réglage n'est dans
//! l'interface du plugin.
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::model::CHANNELS;

/// Le réglage d'un canal.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ChannelCfg {
    /// La destination du Core où partait le canal avant que le Core la donne (son canal « Call
    /// n ») ; vide : celle qui s'appelle « Call <n> ». Dite au Core, qui la reprend.
    pub output: String,
    /// La source du Core montrée à l'invité (clé de `/api/sources`).
    pub ret_video: String,
    /// Le son du retour : vide = intégré (le son de la source vidéo, N-1 déjà dedans), sinon le
    /// nom MXL d'un son (`2110/<flux>`, un son d'une source).
    pub ret_audio: String,
    /// Le flux son de la matrice d'avant l'entrée « Matrice » (lu une fois, repris par
    /// `Settings::matrix_in`).
    #[serde(skip_serializing)]
    pub mx_rx: String,
    /// Matrice → invité : la voie (1…) de l'entrée « Matrice » que l'invité entend.
    pub mx_rx_ch: u32,
    /// Invité → matrice : la voie (1…) de la sortie « Matrice » où part son micro.
    pub mx_tx_ch: u32,
    /// L'index TSL du canal (0 : aucun).
    pub tsl: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub channels: Vec<ChannelCfg>,
    /// « matrix » (les ports vers la matrice d'ordres) ou « builtin » (Parler / Écouter dans Call).
    pub intercom: String,
    /// Le seuil au-dessus duquel la matrice « parle » à l'invité (dBFS).
    pub talk_threshold: f32,
    /// La source de l'entrée « Matrice » (clé de `/api/sources`, routée dans le Core), ou le nom
    /// MXL d'un son gardé d'avant (`2110/<flux>`).
    pub matrix_in: String,
    /// L'adresse publique des liens (https://call.exemple.fr) : son nom sert aussi au
    /// certificat (Let's Encrypt) et au relais ; vide : l'adresse IP publique.
    pub public_url: String,
    /// La durée d'un lien sans heure d'antenne, en heures.
    pub link_hours: u32,
    /// L'ouverture du lien par défaut : « now », « 60 » ou « 30 » (minutes avant l'antenne).
    pub open_default: String,
    /// Sa fermeture par défaut : « 60 », « 120 », « 240 » (minutes après) ou « eod ».
    pub close_default: String,
    /// L'adresse IP publique du serveur (NAT 1:1), annoncée aux invités.
    pub public_ip: String,
    /// L'adresse locale de l'interface publique (la DMZ) ; vide : celle de la route par défaut.
    pub public_bind: String,
    /// Le port HTTPS public (page invité, signalisation, relais TURN/TLS).
    pub https_port: u16,
    /// Le port de repli quand `https_port` est pris ou interdit (0 : aucun).
    pub https_fallback: u16,
    /// Le certificat : « acme » (Let's Encrypt, nom de `public_url`), « files », « self ».
    pub tls_mode: String,
    pub tls_cert: String,
    pub tls_key: String,
    pub acme_email: String,
    /// Les ports du média (UDP, et TCP pour ICE-TCP).
    pub udp_min: u16,
    pub udp_max: u16,
    pub ice_tcp: bool,
    /// Le relais TURN intégré (UDP et TCP sur `turn_port`, TLS sur `https_port`).
    pub relay: bool,
    pub turn_port: u16,
    /// Les plugins qui peuvent appeler l'API interne des invitations (ids séparés par des
    /// virgules).
    pub api_apps: String,
    /// La qualité la plus haute demandée aux invités : « 720p » ou « 1080p ».
    pub max_quality: String,
    /// Le débit du retour vers l'invité (kb/s) et sa hauteur d'image.
    pub return_kbps: u32,
    pub return_height: u32,
    /// La cadence des sorties : « 25 », « 50 », « 29.97 », « 59.94 ».
    pub rate: String,
    /// Le port UDP où écouter le tally TSL (UMD 3.1 et 5.0) ; 0 : aucun.
    pub tsl_port: u16,
    pub smtp_host: String,
    pub smtp_port: u16,
    /// « starttls », « tls » ou « none ».
    pub smtp_security: String,
    pub smtp_user: String,
    pub smtp_pass: String,
    pub smtp_from: String,
    /// Le serveur de stockage où envoyer les enregistrements (id du Core).
    pub send_server: String,
    pub send_dir: String,
    /// Les enregistrements gardés (jours ; 0 : toujours).
    pub keep_days: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            channels: vec![ChannelCfg::default(); CHANNELS],
            intercom: "matrix".into(),
            talk_threshold: -45.0,
            matrix_in: String::new(),
            public_url: String::new(),
            link_hours: 24,
            open_default: "60".into(),
            close_default: "120".into(),
            public_ip: String::new(),
            public_bind: String::new(),
            https_port: 443,
            https_fallback: 8443,
            tls_mode: "acme".into(),
            tls_cert: String::new(),
            tls_key: String::new(),
            acme_email: String::new(),
            udp_min: 40000,
            udp_max: 40099,
            ice_tcp: true,
            relay: true,
            turn_port: 3478,
            api_apps: "newsroom".into(),
            max_quality: "1080p".into(),
            return_kbps: 1500,
            return_height: 720,
            rate: "25".into(),
            tsl_port: 0,
            smtp_host: String::new(),
            smtp_port: 587,
            smtp_security: "starttls".into(),
            smtp_user: String::new(),
            smtp_pass: String::new(),
            smtp_from: String::new(),
            send_server: String::new(),
            send_dir: "call".into(),
            keep_days: 30,
        }
    }
}

const FILE: &str = "settings.json";

impl Settings {
    pub fn load(dir: &Path) -> Settings {
        let mut s: Settings = std::fs::read(dir.join(FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        s.clamp();
        s
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let path = dir.join(FILE);
        let tmp = dir.join(format!("{FILE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(tmp, path)
    }

    /// Des valeurs sensées : quatre canaux, des bornes.
    pub fn clamp(&mut self) {
        self.channels.resize(CHANNELS, ChannelCfg::default());
        // Le flux de la matrice d'avant, réglé par canal : le premier devient l'entrée « Matrice ».
        for c in &mut self.channels {
            let old = std::mem::take(&mut c.mx_rx);
            if self.matrix_in.is_empty() {
                self.matrix_in = old;
            }
        }
        for c in &mut self.channels {
            c.mx_rx_ch = c.mx_rx_ch.clamp(1, 64);
            c.mx_tx_ch = c.mx_tx_ch.clamp(1, 64);
            c.tsl = c.tsl.min(65535);
        }
        if self.intercom != "builtin" {
            self.intercom = "matrix".into();
        }
        self.talk_threshold = self.talk_threshold.clamp(-70.0, -10.0);
        self.link_hours = self.link_hours.clamp(1, 24 * 30);
        if self.udp_min < 1024 {
            self.udp_min = 40000;
        }
        if self.udp_max < self.udp_min {
            self.udp_max = self.udp_min.saturating_add(99);
        }
        if !["now", "60", "30"].contains(&self.open_default.as_str()) {
            self.open_default = "60".into();
        }
        if !["60", "120", "240", "eod"].contains(&self.close_default.as_str()) {
            self.close_default = "120".into();
        }
        if !["acme", "files", "self"].contains(&self.tls_mode.as_str()) {
            self.tls_mode = "acme".into();
        }
        if self.https_port == 0 {
            self.https_port = 443;
        }
        if self.turn_port == 0 {
            self.turn_port = 3478;
        }
        self.public_bind = self.public_bind.trim().to_string();
        if self.max_quality != "720p" {
            self.max_quality = "1080p".into();
        }
        self.return_kbps = self.return_kbps.clamp(300, 8000);
        if ![360, 540, 720, 1080].contains(&self.return_height) {
            self.return_height = 720;
        }
        if !["25", "50", "29.97", "59.94"].contains(&self.rate.as_str()) {
            self.rate = "25".into();
        }
        if !["starttls", "tls", "none"].contains(&self.smtp_security.as_str()) {
            self.smtp_security = "starttls".into();
        }
        if self.smtp_port == 0 {
            self.smtp_port = 587;
        }
        self.public_url = self.public_url.trim().trim_end_matches('/').to_string();
        self.public_ip = self.public_ip.trim().to_string();
    }

    pub fn builtin(&self) -> bool {
        self.intercom == "builtin"
    }

    /// La cadence des sorties (numérateur, dénominateur).
    pub fn rate(&self) -> (u32, u32) {
        match self.rate.as_str() {
            "50" => (50, 1),
            "29.97" => (30000, 1001),
            "59.94" => (60000, 1001),
            _ => (25, 1),
        }
    }

    pub fn channel(&self, n: u8) -> ChannelCfg {
        self.channels
            .get((n as usize).wrapping_sub(1))
            .cloned()
            .unwrap_or_default()
    }

    /// Le nom (ou l'adresse) public du serveur : celui des liens, sinon l'IP publique.
    pub fn public_host(&self) -> Option<String> {
        let u = self.public_url.trim();
        let rest = u.split_once("://").map(|x| x.1).unwrap_or(u);
        let host = rest.split(['/', '?']).next().unwrap_or_default();
        let host = if let Some(v6) = host.strip_prefix('[') {
            v6.split(']').next().unwrap_or_default()
        } else {
            host.split(':').next().unwrap_or_default()
        };
        if !host.is_empty() {
            return Some(host.to_string());
        }
        (!self.public_ip.is_empty()).then(|| self.public_ip.clone())
    }

    /// Les serveurs ICE donnés au navigateur d'un invité : le relais intégré (STUN, TURN en UDP,
    /// en TCP et en TLS sur le port HTTPS), avec ses identifiants temporaires.
    /// Les serveurs ICE donnés à l'invité ; `turns` : le port HTTPS public s'il tourne.
    pub fn ice_servers(
        &self,
        host: &str,
        user: &str,
        pass: &str,
        turns: Option<u16>,
    ) -> serde_json::Value {
        if !self.relay || host.is_empty() {
            return serde_json::json!([]);
        }
        let h = if host.contains(':') {
            format!("[{host}]")
        } else {
            host.to_string()
        };
        let p = self.turn_port;
        let mut urls = vec![
            format!("turn:{h}:{p}?transport=udp"),
            format!("turn:{h}:{p}?transport=tcp"),
        ];
        if let Some(t) = turns {
            urls.push(format!("turns:{h}:{t}?transport=tcp"));
        }
        serde_json::json!([
            { "urls": [format!("stun:{h}:{p}")] },
            { "urls": urls, "username": user, "credential": pass },
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamped() {
        let mut s = Settings {
            channels: vec![],
            intercom: "x".into(),
            udp_min: 10,
            udp_max: 5,
            rate: "7".into(),
            ..Settings::default()
        };
        s.clamp();
        assert_eq!(s.channels.len(), CHANNELS);
        assert_eq!(s.intercom, "matrix");
        assert_eq!((s.udp_min, s.udp_max), (40000, 40099));
        assert_eq!(s.rate(), (25, 1));
        assert_eq!(s.channel(2).mx_rx_ch, 1);
        // Le flux de la matrice d'avant devient la source de l'entrée « Matrice ».
        let mut old: Settings = serde_json::from_value(serde_json::json!({
            "channels": [{ "mxRx": "" }, { "mxRx": "2110/odin-rx", "mxTx": "2110/odin-tx", "mxRxCh": 3 }],
        }))
        .unwrap();
        old.clamp();
        assert_eq!(
            (old.matrix_in.as_str(), old.channel(2).mx_rx_ch),
            ("2110/odin-rx", 3)
        );
        assert!(!serde_json::to_string(&old).unwrap().contains("odin-tx"));
        assert!(!serde_json::to_string(&old).unwrap().contains("mxRx\""));
        assert_eq!(s.channel(9), ChannelCfg::default());
        assert_eq!(s.public_host(), None);
        s.public_ip = "203.0.113.7".into();
        assert_eq!(s.public_host().as_deref(), Some("203.0.113.7"));
        s.public_url = "https://call.exemple.fr:8443/x".into();
        assert_eq!(s.public_host().as_deref(), Some("call.exemple.fr"));
        s.public_url = "https://call.exemple.fr".into();
        assert_eq!(s.public_host().as_deref(), Some("call.exemple.fr"));
        let ice = s.ice_servers("call.exemple.fr", "u", "p", Some(443));
        assert_eq!(ice[1]["urls"][2], "turns:call.exemple.fr:443?transport=tcp");
        let ice = s.ice_servers("call.exemple.fr", "u", "p", None);
        assert_eq!(ice[1]["urls"].as_array().unwrap().len(), 2);
        s.relay = false;
        assert_eq!(
            s.ice_servers("call.exemple.fr", "u", "p", Some(443)),
            serde_json::json!([])
        );
    }

    #[test]
    fn saved_and_loaded() {
        let dir = std::env::temp_dir().join(format!("call-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Settings {
            intercom: "builtin".into(),
            ..Settings::default()
        };
        s.save(&dir).unwrap();
        assert!(Settings::load(&dir).builtin());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
