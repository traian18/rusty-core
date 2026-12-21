//! The waits running in this process, so anything can end one early: the
//! runner when the user sends a message, a host's "Check now" button, a
//! background job that finished. Keyed by tool call id, which every host sees
//! in its tool events whether the wait runs in a chat, a sub-agent or a
//! workflow step.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

use tokio::sync::mpsc;

use crate::locks::MutexExt;

/// Why a wait was woken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WakeReason {
    /// Check now: a timed wait ends, a wait with a check runs it at once and
    /// keeps waiting if its condition does not hold yet.
    CheckNow,
    /// Something the model should know about happened (the user sent a
    /// message, a background job finished): the wait ends and says this.
    Event(String),
}

struct Entry {
    owner: String,
    wake: mpsc::UnboundedSender<WakeReason>,
}

fn waits() -> &'static Mutex<HashMap<String, Entry>> {
    static WAITS: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    WAITS.get_or_init(Default::default)
}

/// Wakes the wait running as tool call `call_id`; whether one was running.
pub fn wake(call_id: &str, reason: WakeReason) -> bool {
    waits()
        .lock_or_recover()
        .get(call_id)
        .is_some_and(|entry| entry.wake.send(reason).is_ok())
}

/// Whether tool call `call_id` is a wait that is running now.
pub fn is_waiting(call_id: &str) -> bool {
    waits().lock_or_recover().contains_key(call_id)
}

/// Wakes every wait `owner` (an agent id) is running; how many there were.
pub fn wake_owner(owner: &str, reason: WakeReason) -> usize {
    waits()
        .lock_or_recover()
        .values()
        .filter(|entry| entry.owner == owner)
        .filter(|entry| entry.wake.send(reason.clone()).is_ok())
        .count()
}

/// A running wait's place in the hub; leaving it (drop) takes the wait out.
pub(super) struct Registration {
    call_id: String,
    pub(super) wakes: mpsc::UnboundedReceiver<WakeReason>,
}

pub(super) fn register(call_id: String, owner: String) -> Registration {
    let (wake, wakes) = mpsc::unbounded_channel();
    waits()
        .lock_or_recover()
        .insert(call_id.clone(), Entry { owner, wake });
    Registration { call_id, wakes }
}

impl Drop for Registration {
    fn drop(&mut self) {
        waits().lock_or_recover().remove(&self.call_id);
    }
}
