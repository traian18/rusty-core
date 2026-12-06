//! One program runs under a tracer at a time.
//!
//! Tools that run the target and watch it (a debugger, a function tracer)
//! share one [`LiveTarget`]: two of them on the same program would fight
//! over its process, ports and files, and over what the output means. A
//! holder stays only while its probe says the program is still live, so a
//! run that ended frees the lock without anyone releasing it.

use std::sync::{Arc, Mutex};

type Probe = Box<dyn Fn() -> bool + Send + Sync>;

struct Holder {
    what: String,
    live: Probe,
}

#[derive(Clone, Default)]
pub struct LiveTarget {
    holder: Arc<Mutex<Option<Holder>>>,
}

impl LiveTarget {
    pub fn new() -> Self {
        Self::default()
    }

    /// What holds the target now (`debugging ./server`), if it is still live.
    pub fn holder(&self) -> Option<String> {
        let mut holder = self.holder.lock().expect("live target lock");
        match holder.as_ref() {
            Some(current) if (current.live)() => Some(current.what.clone()),
            Some(_) => {
                *holder = None;
                None
            }
            None => None,
        }
    }

    /// Takes the target for `what` while `live` returns true. Refused, with
    /// the current holder, when another live run holds it.
    pub fn claim(
        &self,
        what: impl Into<String>,
        live: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Result<(), String> {
        let mut holder = self.holder.lock().expect("live target lock");
        if let Some(current) = holder.as_ref() {
            if (current.live)() {
                return Err(current.what.clone());
            }
        }
        *holder = Some(Holder {
            what: what.into(),
            live: Box::new(live),
        });
        Ok(())
    }

    pub fn release(&self) {
        *self.holder.lock().expect("live target lock") = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[test]
    fn a_live_holder_keeps_it_and_an_ended_one_frees_it() {
        let target = LiveTarget::new();
        let running = Arc::new(AtomicBool::new(true));
        let probe = running.clone();
        target
            .claim("debugging ./server", move || probe.load(Ordering::SeqCst))
            .unwrap();
        assert_eq!(
            target.claim("tracing ./server", || true).unwrap_err(),
            "debugging ./server"
        );
        assert_eq!(target.holder().as_deref(), Some("debugging ./server"));
        running.store(false, Ordering::SeqCst);
        assert_eq!(target.holder(), None);
        target.claim("tracing ./server", || true).unwrap();
        target.release();
        assert_eq!(target.holder(), None);
    }
}
