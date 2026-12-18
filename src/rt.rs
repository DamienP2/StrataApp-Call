//! Le temps réel des fils de cadence (`docs/APPLIS.md` du Core, « La priorité des applis ») :
//! `SCHED_FIFO` à la priorité que le Core permet (`STRATA_RT_PRIORITY`), et des sommeils à
//! échéance absolue.
//!
//! Seulement pour un fil qui attend entre deux images ou deux blocs de son et fait peu
//! entre-temps. Sans la variable (lancé à la main) ou sans le droit (`EPERM`) : le fil reste tel
//! quel, dit une fois.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// La priorité permise par le Core ; None : pas donnée, ou coupée (`STRATA_NO_REALTIME`).
pub fn priority() -> Option<i32> {
    if std::env::var("STRATA_NO_REALTIME").is_ok_and(|v| !v.is_empty() && v != "0") {
        return None;
    }
    parse(&std::env::var("STRATA_RT_PRIORITY").ok()?)
}

fn parse(v: &str) -> Option<i32> {
    v.trim()
        .parse::<i32>()
        .ok()
        .filter(|p| (1..=99).contains(p))
}

/// Passe le fil appelant en `SCHED_FIFO` ; vrai s'il y est. Les fils et les programmes qu'il
/// lance ensuite n'en héritent pas (`SCHED_RESET_ON_FORK`).
pub fn realtime(what: &str) -> bool {
    static SAID: AtomicBool = AtomicBool::new(false);
    let Some(p) = priority() else { return false };
    let param = libc::sched_param { sched_priority: p };
    // SAFETY : appel système sur le fil appelant (0 : lui-même), argument initialisé.
    let ok = unsafe {
        libc::sched_setscheduler(0, libc::SCHED_FIFO | libc::SCHED_RESET_ON_FORK, &param)
    } == 0;
    if ok {
        tracing::debug!("{what}: real-time priority {p}");
    } else if !SAID.swap(true, Ordering::Relaxed) {
        tracing::info!(
            "real-time priority {p} not permitted ({}): the pacing threads keep the normal priority",
            std::io::Error::last_os_error()
        );
    }
    ok
}

/// L'horloge monotone du système, en ns (celle des échéances de [`sleep_until_ns`]).
pub fn mono_ns() -> u64 {
    let mut ts = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY : `ts` est rempli par clock_gettime.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

/// Dort jusqu'à l'instant `deadline` de l'horloge monotone : une échéance absolue, pas une
/// durée (un fil suspendu juste avant de dormir ne dort pas plus longtemps pour autant).
pub fn sleep_until_ns(deadline: u64) {
    let ts = libc::timespec {
        tv_sec: (deadline / 1_000_000_000) as libc::time_t,
        tv_nsec: (deadline % 1_000_000_000) as libc::c_long,
    };
    // SAFETY : `ts` est initialisé ; repris après un signal (EINTR) jusqu'à l'échéance.
    unsafe {
        while libc::clock_nanosleep(
            libc::CLOCK_MONOTONIC,
            libc::TIMER_ABSTIME,
            &ts,
            std::ptr::null_mut(),
        ) == libc::EINTR
        {}
    }
}

/// Dort `d` à partir de maintenant, à échéance absolue.
pub fn sleep(d: Duration) {
    sleep_until_ns(mono_ns() + d.as_nanos() as u64);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_priority_is_the_one_the_core_gives() {
        assert_eq!(parse("5"), Some(5));
        assert_eq!(parse(" 10\n"), Some(10));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("100"), None);
        assert_eq!(parse("high"), None);
    }

    #[test]
    fn an_absolute_sleep_ends_at_its_deadline() {
        let start = mono_ns();
        sleep_until_ns(start + 10_000_000);
        assert!(mono_ns() >= start + 10_000_000);
        // Une échéance passée : tout de suite.
        let t = std::time::Instant::now();
        sleep_until_ns(start);
        assert!(t.elapsed() < Duration::from_millis(50));
        sleep(Duration::from_millis(5));
        assert!(t.elapsed() >= Duration::from_millis(5));
    }
}
