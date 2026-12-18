//! La cadence du son écrit dans MXL : des blocs à la suite, chacun à son instant sur l'heure de
//! MXL (l'index de l'échantillon de maintenant), jamais « écrire puis dormir ».
//!
//! - Chaque bloc est écrit quand son instant arrive (moins `lead`), à l'index qui suit le bloc
//!   d'avant : la suite n'a ni trou ni recouvrement, quelle que soit la gigue du réveil.
//! - Un retard se rattrape d'un coup (les blocs manqués sont écrits à la suite, sans dormir),
//!   jusqu'à [`CATCH_UP`] : l'écriture ne prend pas de retard définitif sur l'heure.
//! - Au-delà, elle repart de maintenant et le trou est écrit en silence : un index sauté sans
//!   être écrit garde ce que l'anneau de MXL portait un tour plus tôt (du vieux son).
//!
//! L'image, elle, suit `strata_mxl::Pacer` (la grille des grains) : voir `engine::run_video`.
use std::time::Duration;

/// Le son des flux : 48 kHz.
pub const RATE: u64 = 48_000;
/// Jusqu'où un retard se rattrape bloc par bloc (200 ms) ; au-delà, on repart de maintenant.
pub const CATCH_UP: u64 = RATE / 5;
/// Le silence écrit dans un trou : ce que MXL garde lisible derrière la tête (500 ms).
pub const FILL: u64 = RATE / 2;

/// Ce qu'il y a à faire à ce tour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Turn {
    /// Rien avant tant de temps.
    Wait(Duration),
    /// Écrire le bloc qui commence à l'index `start` ; d'abord `silence` échantillons de silence
    /// juste avant lui (un trou à boucher).
    Write { start: u64, silence: u64 },
}

/// La cadence d'un écrivain de son.
#[derive(Debug, Clone)]
pub struct AudioPace {
    block: u64,
    lead: u64,
    next: Option<u64>,
    late: u64,
    holes: u64,
}

impl AudioPace {
    /// Des blocs de `block` échantillons, écrits `lead` échantillons avant leur instant.
    pub fn new(block: u64, lead: u64) -> AudioPace {
        AudioPace {
            block: block.max(1),
            lead,
            next: None,
            late: 0,
            holes: 0,
        }
    }

    /// Oublie la suite (l'horloge a changé) : le prochain bloc part de maintenant, sans compter
    /// de trou.
    pub fn reset(&mut self) {
        self.next = None;
    }

    /// Blocs écrits plus d'un bloc après leur échéance (rattrapés à la suite).
    pub fn late(&self) -> u64 {
        self.late
    }

    /// Fois où l'écriture est repartie de maintenant (trop de retard, ou l'heure a sauté).
    pub fn holes(&self) -> u64 {
        self.holes
    }

    /// Ce qu'il y a à faire quand l'échantillon de maintenant est `now`.
    pub fn turn(&mut self, now: u64) -> Turn {
        let due = now + self.lead;
        let Some(next) = self.next else {
            self.next = Some(due + self.block);
            return Turn::Write {
                start: due,
                silence: 0,
            };
        };
        if next > due + RATE {
            // L'heure est revenue en arrière : on repart d'elle.
            self.holes += 1;
            self.next = Some(due + self.block);
            return Turn::Write {
                start: due,
                silence: 0,
            };
        }
        if next > due {
            return Turn::Wait(Duration::from_nanos((next - due) * 1_000_000_000 / RATE));
        }
        let (start, silence) = if due - next > CATCH_UP {
            self.holes += 1;
            (due, (due - next).min(FILL))
        } else {
            if due > next + self.block {
                self.late += 1;
            }
            (next, 0)
        };
        self.next = Some(start + self.block);
        Turn::Write { start, silence }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Un générateur pseudo-aléatoire reproductible (xorshift).
    pub struct Rng(pub u64);
    impl Rng {
        pub fn unit(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        /// Entre −`span` et +`span`.
        pub fn around(&mut self, span: f64) -> f64 {
            (self.unit() - 0.5) * 2.0 * span
        }
    }

    /// Une horloge simulée, en ns.
    fn samples(ns: u64) -> u64 {
        (ns as u128 * RATE as u128 / 1_000_000_000) as u64
    }

    /// Joue `secs` secondes : un réveil à ± `jitter_ms` de chaque échéance, plus des arrêts du
    /// fil (`stalls` : à la seconde s, pendant d ms). Rend les blocs écrits `(start, silence)`.
    fn play(
        pace: &mut AudioPace,
        secs: u64,
        jitter_ms: f64,
        stalls: &[(u64, u64)],
    ) -> Vec<(u64, u64, u64)> {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        let mut t: u64 = 1_700_000_000_000_000_000;
        let end = t + secs * 1_000_000_000;
        let t0 = t;
        let mut stalls = stalls.to_vec();
        let mut out = Vec::new();
        while t < end {
            if let Some(i) = stalls.iter().position(|(s, _)| t >= t0 + s * 1_000_000_000) {
                t += stalls.remove(i).1 * 1_000_000;
            }
            match pace.turn(samples(t)) {
                Turn::Wait(d) => {
                    // Le réveil : avant ou après l'échéance.
                    let j = rng.around(jitter_ms * 1e6);
                    t = (t as i64 + d.as_nanos() as i64 + j as i64).max(t as i64 + 1) as u64;
                }
                Turn::Write { start, silence } => {
                    out.push((start, silence, samples(t)));
                    // Le travail du tour.
                    t += 200_000 + (rng.unit() * 300_000.0) as u64;
                }
            }
        }
        out
    }

    /// Dix minutes de blocs de 10 ms, le réveil à ± 2 ms : la suite est continue (ni trou ni
    /// recouvrement), aucun bloc en retard, et l'écriture ne s'écarte pas de l'heure.
    #[test]
    fn ten_minutes_of_blocks_are_contiguous_whatever_the_wake_up_jitter() {
        for (block, lead) in [(480u64, 0u64), (480, 960), (960, 0)] {
            let mut pace = AudioPace::new(block, lead);
            let out = play(&mut pace, 600, 2.0, &[]);
            assert!(out.len() as u64 >= 600 * RATE / block - 2, "{}", out.len());
            for w in out.windows(2) {
                assert_eq!(w[1].0, w[0].0 + block, "block {block} lead {lead}");
                assert_eq!(w[1].1, 0);
            }
            // Écrit à son instant (moins l'avance), à la gigue près : jamais en avance de plus,
            // jamais plus de 3 ms après.
            for (start, _, now) in &out[1..] {
                let off = *now as i64 + lead as i64 - *start as i64;
                assert!((0..=144).contains(&off), "block {block} lead {lead}: {off}");
            }
            assert_eq!((pace.late(), pace.holes()), (0, 0));
        }
    }

    /// Un arrêt du fil de 120 ms : les blocs manqués sont écrits à la suite, d'un coup, et
    /// l'écriture est de nouveau à l'heure (pas de retard qui reste).
    #[test]
    fn a_short_stall_is_caught_up_without_a_hole() {
        let mut pace = AudioPace::new(480, 0);
        let out = play(&mut pace, 20, 2.0, &[(5, 120), (12, 190)]);
        for w in out.windows(2) {
            assert_eq!((w[1].0, w[1].1), (w[0].0 + 480, 0));
        }
        assert_eq!(pace.holes(), 0);
        assert!(pace.late() >= 20 && pace.late() <= 40, "{}", pace.late());
        let (start, _, now) = out[out.len() - 1];
        assert!(now.abs_diff(start) <= 144, "{start} {now}");
    }

    /// L'ancienne boucle (`next = now` au-delà de 50 ms de retard, puis `write_interleaved` à la
    /// suite) : chaque arrêt laissait l'écriture en retard d'autant sur l'heure, pour de bon.
    #[test]
    fn the_old_loop_kept_every_stall_as_a_lag() {
        let (mut written, mut t, mut next) = (0u64, 0u64, 0u64);
        let mut stalls = vec![(5_000u64, 120u64), (12_000, 190)];
        while t < 20_000 {
            next += 10;
            if let Some(i) = stalls.iter().position(|(s, _)| t >= *s) {
                t += stalls.remove(i).1;
            }
            if t > next + 50 {
                next = t;
            } else if next > t {
                t = next;
            }
            written += 480;
        }
        let lag = samples(t * 1_000_000) as i64 - written as i64;
        assert!(lag >= 12_000, "{lag}");
    }

    /// Un long arrêt (700 ms) : on repart de maintenant, le trou écrit en silence sur ce que MXL
    /// garde lisible ; l'heure revenue en arrière : on repart d'elle.
    #[test]
    fn a_long_stall_restarts_from_now_and_fills_the_gap_with_silence() {
        let mut pace = AudioPace::new(480, 0);
        let out = play(&mut pace, 10, 0.5, &[(4, 700)]);
        let jumps: Vec<_> = out.windows(2).filter(|w| w[1].0 != w[0].0 + 480).collect();
        assert_eq!(jumps.len(), 1);
        let (before, after) = (jumps[0][0], jumps[0][1]);
        assert_eq!(after.1, FILL);
        assert!(after.0 - before.0 > 700 * 48 && after.0 == after.2);
        assert_eq!((pace.holes(), pace.late()), (1, 0));
        // Un trou plus court que ce que MXL garde : écrit en entier.
        let mut pace = AudioPace::new(480, 0);
        assert_eq!(
            pace.turn(1_000_000),
            Turn::Write {
                start: 1_000_000,
                silence: 0
            }
        );
        assert_eq!(
            pace.turn(1_014_880),
            Turn::Write {
                start: 1_014_880,
                silence: 14_400
            }
        );
        // L'heure revenue 5 s en arrière.
        assert_eq!(
            pace.turn(774_880),
            Turn::Write {
                start: 774_880,
                silence: 0
            }
        );
        assert_eq!(pace.holes(), 2);
        // Une autre horloge : sans compter de trou.
        pace.reset();
        assert_eq!(
            pace.turn(10),
            Turn::Write {
                start: 10,
                silence: 0
            }
        );
        assert_eq!(pace.turn(10), Turn::Wait(Duration::from_millis(10)));
        assert_eq!(pace.holes(), 2);
    }
}
