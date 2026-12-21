//! Opt-in phase timing. With MICROLITE_PROFILE set, each message logs one
//! line to stderr with the time spent in each phase. Phases don't overlap,
//! and whatever no span covers is reported as `other`.
use std::cell::RefCell;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

thread_local! {
    static PHASES: RefCell<Vec<(&'static str, Duration)>> = const { RefCell::new(Vec::new()) };
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var_os("MICROLITE_PROFILE").is_some())
}

pub(super) struct Span(&'static str, Instant);

/// Time a phase until the returned guard is dropped.
pub(super) fn span(name: &'static str) -> Option<Span> {
    enabled().then(|| Span(name, Instant::now()))
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.1.elapsed();
        PHASES.with_borrow_mut(|phases| {
            if let Some((_, total)) = phases.iter_mut().find(|(name, _)| *name == self.0) {
                *total += elapsed;
            } else {
                phases.push((self.0, elapsed));
            }
        });
    }
}

/// Run one message and log its phases.
pub(super) fn message<T>(method: &str, run: impl FnOnce() -> T) -> T {
    if !enabled() {
        return run();
    }
    PHASES.with_borrow_mut(Vec::clear);
    let start = Instant::now();
    let result = run();
    let total = start.elapsed();
    let phases = PHASES.with_borrow_mut(std::mem::take);
    let covered: Duration = phases.iter().map(|(_, d)| *d).sum();
    let ms = |d: Duration| d.as_secs_f64() * 1000.0;
    let mut line = format!("PROFILE {method} total={:.3}", ms(total));
    for (name, d) in &phases {
        line.push_str(&format!(" {name}={:.3}", ms(*d)));
    }
    line.push_str(&format!(" other={:.3}", ms(total.saturating_sub(covered))));
    eprintln!("{line}");
    result
}

/// Log individual expansion decisions, including those on reference workers.
pub(super) fn expansion(event: &str, root: &str) {
    if enabled() {
        eprintln!("EXPANSION {event} {root}");
    }
}

pub(super) fn dependency(uri: &str, hit: Option<(&str, crate::analysis::inference::Dependency)>) {
    if enabled() {
        match hit {
            Some((name, why)) => eprintln!("TYPES evict {uri} {why:?} {name}"),
            None => eprintln!("TYPES retain {uri} disjoint"),
        }
    }
}
