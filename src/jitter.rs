//! Les réserves de gigue d'un invité : son image et son son arrivent du réseau par à-coups, à la
//! cadence de son appareil ; la sortie, elle, tourne sur la grille de MXL.
//!
//! - [`Frames`] : deux images d'avance au plus. Chaque top de la sortie prend la plus ancienne ;
//!   sans image nouvelle, la sortie répète la précédente (jamais un grain vide) ; une source plus
//!   rapide que la sortie perd ses images les plus vieilles, une à la fois.
//! - [`Sound`] : 60 ms de réserve visés. La dérive de l'horloge de l'invité se rattrape un
//!   échantillon par bloc (inaudible) ; une coupure du réseau finit en fondu, une rafale est
//!   raccourcie en fondu enchaîné : pas de clic.
use std::collections::VecDeque;

/// Images gardées au plus quand un top en prend une : au-delà, les plus vieilles partent.
const KEEP: usize = 2;
/// Images gardées au plus entre deux tops (la sortie arrêtée : la mémoire reste bornée).
const CAP: usize = 4;

/// La réserve d'images d'un invité.
#[derive(Debug)]
pub struct Frames<T> {
    queue: VecDeque<T>,
    skipped: u64,
}

impl<T> Default for Frames<T> {
    fn default() -> Self {
        Frames {
            queue: VecDeque::new(),
            skipped: 0,
        }
    }
}

impl<T> Frames<T> {
    /// Une image décodée.
    pub fn push(&mut self, frame: T) {
        if self.queue.len() >= CAP {
            self.queue.pop_front();
            self.skipped += 1;
        }
        self.queue.push_back(frame);
    }

    /// L'image de ce top : la plus ancienne en réserve ; None : rien de neuf (répéter).
    pub fn take(&mut self) -> Option<T> {
        while self.queue.len() > KEEP {
            self.queue.pop_front();
            self.skipped += 1;
        }
        self.queue.pop_front()
    }

    /// Images jetées sans être montrées (la source va plus vite que la sortie, ou une rafale).
    pub fn skipped(&self) -> u64 {
        self.skipped
    }
}

/// La réserve visée, en échantillons par canal (60 ms).
pub const TARGET: usize = 2_880;
/// Au-delà (200 ms), la réserve est ramenée à [`TARGET`].
const MAX: usize = 9_600;
/// Autour de [`TARGET`], on ne corrige pas (10 ms).
const BAND: f32 = 480.0;
/// Le fondu de fin quand il ne reste presque rien (1 ms).
const TAIL: usize = 48;

/// La réserve de son d'un invité (stéréo entrelacé, 48 kHz).
#[derive(Debug, Default)]
pub struct Sound {
    ring: VecDeque<f32>,
    /// La réserve est pleine : on lit. Faux : on attend qu'elle se remplisse (silence).
    primed: bool,
    /// Le prochain bloc commence en fondu.
    fade_in: bool,
    /// Le remplissage lissé (échantillons par canal).
    fill: f32,
    /// Le dernier échantillon sorti, par canal.
    last: [f32; 2],
    underruns: u64,
    skipped: u64,
}

impl Sound {
    /// Du son décodé (stéréo entrelacé).
    pub fn push(&mut self, pcm: impl IntoIterator<Item = f32>) {
        self.ring.extend(pcm);
        // Personne ne lit (le moteur arrêté) : une seconde au plus.
        let frames = self.ring.len() / 2;
        if frames > 48_000 {
            self.ring.drain(..(frames - MAX) * 2);
        }
    }

    /// Fois où la réserve s'est vidée (une coupure du réseau, un micro coupé).
    pub fn underruns(&self) -> u64 {
        self.underruns
    }

    /// Échantillons retirés d'une réserve trop pleine (une rafale après une coupure).
    #[cfg(test)]
    pub fn skipped(&self) -> u64 {
        self.skipped
    }

    /// Les échantillons en réserve, par canal.
    pub fn len(&self) -> usize {
        self.ring.len() / 2
    }

    fn frame(&self, i: usize) -> [f32; 2] {
        [self.ring[2 * i], self.ring[2 * i + 1]]
    }

    /// `n` échantillons stéréo (2 × n valeurs) dans `out`.
    pub fn pull(&mut self, n: usize, out: &mut Vec<f32>) {
        out.clear();
        out.resize(2 * n, 0.0);
        if n == 0 {
            return;
        }
        let have = self.len();
        if !self.primed {
            if have < TARGET.max(n) {
                return;
            }
            self.primed = true;
            self.fade_in = true;
            self.fill = have as f32;
        }
        if have > MAX {
            // Trop de réserve (une rafale) : on saute à la réserve visée, en fondu enchaîné.
            let cut = have - TARGET.max(n);
            for i in 0..n {
                let (a, b) = (self.frame(i), self.frame(cut + i));
                let w = i as f32 / n as f32;
                out[2 * i] = a[0] * (1.0 - w) + b[0] * w;
                out[2 * i + 1] = a[1] * (1.0 - w) + b[1] * w;
            }
            self.ring.drain(..2 * (cut + n));
            self.skipped += cut as u64;
            self.fill = self.len() as f32;
            return self.finish(n, out);
        }
        // La dérive : un échantillon de plus ou de moins par bloc tant que la réserve lissée
        // s'écarte de la visée.
        self.fill += (have as f32 - self.fill) * 0.02;
        let take = if self.fill > TARGET as f32 + BAND {
            n + 1
        } else if self.fill < TARGET as f32 - BAND && n > 1 {
            n - 1
        } else {
            n
        };
        if have < take {
            // Plus assez : ce qui reste en fondu (ou le dernier échantillon ramené à zéro), puis
            // du silence jusqu'à ce que la réserve soit de nouveau pleine.
            if have >= TAIL {
                for i in 0..have {
                    let (f, w) = (self.frame(i), 1.0 - i as f32 / have as f32);
                    out[2 * i] = f[0] * w;
                    out[2 * i + 1] = f[1] * w;
                }
            } else {
                for i in 0..TAIL.min(n) {
                    let w = 1.0 - (i + 1) as f32 / TAIL as f32;
                    out[2 * i] = self.last[0] * w;
                    out[2 * i + 1] = self.last[1] * w;
                }
            }
            self.ring.clear();
            self.primed = false;
            self.underruns += 1;
            self.last = [0.0; 2];
            return;
        }
        if take == n {
            for (o, x) in out.iter_mut().zip(self.ring.drain(..2 * n)) {
                *o = x;
            }
        } else {
            // `take` échantillons étirés ou serrés sur `n` (interpolation linéaire).
            let step = take as f32 / n as f32;
            for i in 0..n {
                let p = i as f32 * step;
                let (k, w) = (p as usize, p.fract());
                let a = self.frame(k.min(have - 1));
                let b = self.frame((k + 1).min(have - 1));
                out[2 * i] = a[0] * (1.0 - w) + b[0] * w;
                out[2 * i + 1] = a[1] * (1.0 - w) + b[1] * w;
            }
            self.ring.drain(..2 * take);
        }
        self.finish(n, out)
    }

    fn finish(&mut self, n: usize, out: &mut [f32]) {
        if self.fade_in {
            self.fade_in = false;
            for i in 0..n {
                let w = i as f32 / n as f32;
                out[2 * i] *= w;
                out[2 * i + 1] *= w;
            }
        }
        self.last = [out[2 * n - 2], out[2 * n - 1]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pace::tests::Rng;

    /// La sortie à `out_fps`, une source à `in_fps` dont chaque image arrive à ± `jitter_ms` :
    /// `(répétées, jetées, plus longue suite de répétitions)` sur `secs` secondes, une fois la
    /// première image arrivée.
    fn convert(in_fps: f64, out_fps: f64, jitter_ms: f64, secs: f64) -> (u64, u64, u64) {
        let mut rng = Rng(0xD1B5_4A32_D192_ED03);
        let mut q: Frames<u64> = Frames::default();
        let mut arrivals: Vec<f64> = (0..(secs * in_fps) as u64)
            .map(|k| 0.0123 + k as f64 / in_fps + rng.around(jitter_ms / 1000.0))
            .collect();
        arrivals.sort_by(f64::total_cmp);
        let (mut next_in, mut shown, mut last) = (0usize, None::<u64>, None::<u64>);
        let (mut repeated, mut run, mut longest) = (0u64, 0u64, 0u64);
        for tick in 0..(secs * out_fps) as u64 {
            let t = tick as f64 / out_fps;
            while next_in < arrivals.len() && arrivals[next_in] <= t {
                q.push(next_in as u64);
                next_in += 1;
            }
            match q.take() {
                Some(f) => {
                    // Jamais en arrière, jamais deux fois la même.
                    assert!(last.is_none_or(|l| f > l));
                    last = Some(f);
                    shown = Some(f);
                    run = 0;
                }
                None if shown.is_some() => {
                    repeated += 1;
                    run += 1;
                    longest = longest.max(run);
                }
                None => {}
            }
        }
        (repeated, q.skipped(), longest)
    }

    #[test]
    fn a_source_at_the_output_rate_is_shown_frame_for_frame_despite_jitter() {
        // 25 → 25, chaque image à ± 15 ms : la réserve absorbe ; une poignée de glissements.
        let (repeated, skipped, longest) = convert(25.0, 25.0, 15.0, 600.0);
        assert!(
            repeated <= 3 && skipped <= 3 && longest <= 1,
            "{repeated} {skipped} {longest}"
        );
        // Sans réserve (une seule case, « la dernière image ») : des centaines.
        let mut rng = Rng(7);
        let (mut slips, mut slot, mut next_in) = (0u64, None::<u64>, 0u64);
        for tick in 0..15_000u64 {
            let t = tick as f64 / 25.0;
            let mut got = 0;
            while 0.0123 + next_in as f64 / 25.0 + rng.around(0.015) <= t {
                slot = Some(next_in);
                next_in += 1;
                got += 1;
            }
            slips += (got != 1 && slot.is_some()) as u64;
        }
        assert!(slips > 300, "{slips}");
    }

    #[test]
    fn a_faster_source_drops_one_frame_at_a_time_and_a_slower_one_repeats() {
        // 30 → 25 : une image sur six jetée, aucune répétée.
        let (repeated, skipped, _) = convert(30.0, 25.0, 3.0, 600.0);
        assert_eq!(repeated, 0);
        assert!((2_990..=3_010).contains(&skipped), "{skipped}");
        // Avec une forte gigue (± 8 ms sur 33) : de rares répétitions, jamais deux de suite.
        let (repeated, skipped, longest) = convert(30.0, 25.0, 8.0, 600.0);
        assert!(repeated <= 60 && longest <= 1, "{repeated} {longest}");
        assert!((2_990..=3_070).contains(&skipped), "{skipped}");
        // 15 → 25 : deux tops sur cinq répètent, jamais plus d'un de suite ; rien de jeté.
        let (repeated, skipped, longest) = convert(15.0, 25.0, 5.0, 600.0);
        assert!((5_990..=6_010).contains(&repeated), "{repeated}");
        assert_eq!((skipped, longest), (0, 1));
        // 30 → 50 : chaque image une ou deux fois ; 30 → 59,94 : deux ou trois fois.
        let (_, skipped, longest) = convert(30.0, 50.0, 3.0, 600.0);
        assert_eq!((skipped, longest), (0, 1));
        let (_, skipped, longest) = convert(30.0, 60_000.0 / 1001.0, 3.0, 600.0);
        assert_eq!((skipped, longest), (0, 2));
    }

    #[test]
    fn the_reserve_is_bounded_when_nothing_takes() {
        let mut q: Frames<u32> = Frames::default();
        for k in 0..10 {
            q.push(k);
        }
        assert_eq!(q.skipped(), 6);
        // Le top suivant prend la plus ancienne des deux dernières gardées.
        assert_eq!(q.take(), Some(8));
        assert_eq!(q.take(), Some(9));
        assert_eq!(q.take(), None);
        assert_eq!(q.skipped(), 8);
    }

    /// Un sinus à 440 Hz (0,5) : sa plus grande pente entre deux échantillons est 0,029.
    struct Tone(u64);
    impl Tone {
        fn block(&mut self, n: usize) -> Vec<f32> {
            (0..n)
                .flat_map(|_| {
                    self.0 += 1;
                    let phase = self.0 as f64 * 440.0 * std::f64::consts::TAU / 48_000.0;
                    let v = 0.5 * phase.sin() as f32;
                    [v, v]
                })
                .collect()
        }
    }

    /// Joue `secs` secondes : des paquets de 20 ms d'une source dont l'horloge va `ppm` plus
    /// vite, arrivés à ± `jitter_ms`, sans rien pendant `cut` (début, durée en ms) puis tout
    /// d'un coup ; un bloc de 10 ms tiré toutes les 10 ms. Rend la plus grande pente entendue.
    fn listen(s: &mut Sound, secs: u64, ppm: f64, jitter_ms: f64, cut: Option<(u64, u64)>) -> f32 {
        let mut rng = Rng(0x2545_F491_4F6C_DD1D);
        let mut tone = Tone(0);
        let period = 0.02 / (1.0 + ppm * 1e-6);
        let mut sent = 0u64;
        let (mut prev, mut slope) = (0f32, 0f32);
        let mut out = Vec::new();
        for tick in 0..secs * 100 {
            let t = tick as f64 * 0.01;
            let held = cut
                .is_some_and(|(at, ms)| t >= at as f64 / 1000.0 && t < (at + ms) as f64 / 1000.0);
            while !held && sent as f64 * period + rng.around(jitter_ms / 1000.0) <= t {
                s.push(tone.block(960));
                sent += 1;
            }
            s.pull(480, &mut out);
            assert_eq!(out.len(), 960);
            for k in 0..480 {
                slope = slope.max((out[2 * k] - prev).abs());
                prev = out[2 * k];
                assert_eq!(out[2 * k], out[2 * k + 1]);
            }
        }
        slope
    }

    #[test]
    fn steady_sound_with_jitter_is_continuous() {
        let mut s = Sound::default();
        let slope = listen(&mut s, 600, 0.0, 25.0, None);
        assert_eq!((s.underruns(), s.skipped()), (0, 0));
        assert!(slope < 0.04, "{slope}");
        assert!((480..=5_760).contains(&s.len()), "{}", s.len());
    }

    #[test]
    fn a_drifting_guest_clock_is_followed_without_a_cut() {
        for ppm in [200.0, -200.0, 1_000.0, -1_000.0] {
            let mut s = Sound::default();
            let slope = listen(&mut s, 600, ppm, 10.0, None);
            assert_eq!((s.underruns(), s.skipped()), (0, 0), "{ppm} ppm");
            assert!(slope < 0.04, "{ppm} ppm: {slope}");
            assert!((480..=5_760).contains(&s.len()), "{ppm} ppm: {}", s.len());
        }
    }

    #[test]
    fn a_network_cut_then_a_burst_make_no_click() {
        let mut s = Sound::default();
        // 400 ms sans rien, puis les 20 paquets d'un coup.
        let slope = listen(&mut s, 30, 0.0, 5.0, Some((10_000, 400)));
        assert_eq!(s.underruns(), 1);
        assert!(s.skipped() > 0);
        assert!(slope < 0.07, "{slope}");
        assert!((480..=5_760).contains(&s.len()), "{}", s.len());
    }

    #[test]
    fn nothing_is_read_before_the_reserve_is_full() {
        let mut s = Sound::default();
        let mut out = Vec::new();
        s.push(vec![0.5f32; 2 * 960]);
        s.pull(480, &mut out);
        assert!(out.iter().all(|x| *x == 0.0));
        assert_eq!((s.len(), s.underruns()), (960, 0));
        s.push(vec![0.5f32; 2 * 1_920]);
        s.pull(480, &mut out);
        // Le premier bloc entre en fondu.
        assert!(out[0] == 0.0 && out[958] > 0.49);
        // Personne ne lit : la mémoire reste bornée.
        s.push(vec![0.0f32; 2 * 60_000]);
        assert!(s.len() <= 48_000);
    }
}
