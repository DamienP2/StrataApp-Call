//! Le tally des canaux (ANTENNE, PRÉVISU). Le Core n'en a pas encore : Call écoute le protocole
//! des mélangeurs, TSL UMD 3.1 et 5.0 en UDP (port réglé), chaque canal sur son index ; et une
//! API locale (`POST /api/tally`, depuis la machine) pour un automate ou une autre appli.
use std::sync::Arc;

use crate::{
    model::{Tally, CHANNELS},
    App,
};

/// Ce qu'un paquet TSL dit : (index, tally).
pub fn parse(p: &[u8]) -> Vec<(u32, Tally)> {
    let mut out = Vec::new();
    // TSL 3.1 : 18 octets, adresse + 0x80, contrôle (bit 0 : tally 1 = rouge, bit 1 : tally 2 = vert).
    if p.len() == 18 && p[0] >= 0x80 {
        let c = p[1];
        let t = if c & 0x01 != 0 {
            Tally::Pgm
        } else if c & 0x02 != 0 {
            Tally::Pvw
        } else {
            Tally::Off
        };
        out.push(((p[0] - 0x80) as u32, t));
        return out;
    }
    // TSL 5.0 : PBC (2), VER, FLAGS, SCREEN (2), puis des messages INDEX (2), CONTROL (2), LENGTH (2), TEXT.
    if p.len() < 6 {
        return out;
    }
    let mut i = 6;
    while i + 6 <= p.len() {
        let index = u16::from_le_bytes([p[i], p[i + 1]]) as u32;
        let control = u16::from_le_bytes([p[i + 2], p[i + 3]]);
        let len = u16::from_le_bytes([p[i + 4], p[i + 5]]) as usize;
        // Tally de droite (bits 0-1), du texte (2-3), de gauche (4-5) : 1 rouge, 2 vert, 3 ambre.
        let lamps = [control & 3, (control >> 2) & 3, (control >> 4) & 3];
        let t = if lamps.contains(&1) || lamps.contains(&3) {
            Tally::Pgm
        } else if lamps.contains(&2) {
            Tally::Pvw
        } else {
            Tally::Off
        };
        out.push((index, t));
        i += 6 + len;
    }
    out
}

/// Pose le tally des canaux dont l'index correspond ; vrai si quelque chose a changé.
pub fn apply(app: &App, list: &[(u32, Tally)]) -> bool {
    let s = app.settings();
    let mut b = app.hub.board.lock().unwrap();
    let mut changed = false;
    for (index, t) in list {
        for n in 1..=CHANNELS as u8 {
            let c = s.channel(n);
            if c.tsl != 0 && c.tsl == *index && b.channels[n as usize - 1].tally != *t {
                b.channels[n as usize - 1].tally = *t;
                changed = true;
            }
        }
    }
    changed
}

/// Écoute le port TSL réglé (rouvert quand le réglage change).
pub async fn run(app: Arc<App>) {
    let mut port = 0u16;
    let mut sock: Option<tokio::net::UdpSocket> = None;
    let mut buf = vec![0u8; 2048];
    loop {
        let want = app.settings().tsl_port;
        if want != port {
            port = want;
            sock = None;
            if port != 0 {
                match tokio::net::UdpSocket::bind(("0.0.0.0", port)).await {
                    Ok(s) => {
                        tracing::info!("TSL tally on UDP {port}");
                        sock = Some(s);
                    }
                    Err(e) => tracing::warn!("WARN TSL tally on UDP {port}: {e}"),
                }
            }
        }
        let Some(s) = &sock else {
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
            continue;
        };
        if let Ok(Ok((n, _))) =
            tokio::time::timeout(std::time::Duration::from_secs(2), s.recv_from(&mut buf)).await
        {
            if apply(&app, &parse(&buf[..n])) {
                app.changed();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tsl_packets() {
        let mut v31 = vec![0x80 + 3, 0x01];
        v31.extend([b' '; 16]);
        assert_eq!(parse(&v31), [(3, Tally::Pgm)]);
        v31[1] = 0x02;
        assert_eq!(parse(&v31), [(3, Tally::Pvw)]);
        v31[1] = 0;
        assert_eq!(parse(&v31), [(3, Tally::Off)]);
        // TSL 5.0 : deux messages, index 2 rouge (gauche), index 7 vert (droite).
        let mut v5 = vec![0, 0, 0, 0, 0, 0];
        v5.extend([2, 0, 0x10, 0, 3, 0, b'C', b'A', b'M']);
        v5.extend([7, 0, 0x02, 0, 0, 0]);
        assert_eq!(parse(&v5), [(2, Tally::Pgm), (7, Tally::Pvw)]);
        assert!(parse(&[1, 2]).is_empty());
    }
}
