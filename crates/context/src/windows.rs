//! The context window a request is sized against, per model.
//!
//! One session can send requests on several models (a mid-run switch, a sub-agent), and a
//! catalogue can be wrong or silent about a model. So the window is looked up for each request's
//! own model, and a smaller one a provider reported in a rejection replaces what was declared.

use std::collections::HashMap;
use std::sync::Mutex;

use rusty_protocol::backend::ExecutionRequest;
use rusty_runtime::locks::MutexExt;

/// Declared and learned context windows, shared by a session's backend and its providers.
#[derive(Debug, Default)]
pub struct ModelWindows {
    /// For requests on a model that has no window of its own here.
    default_window: Option<u64>,
    by_model: HashMap<String, u64>,
    /// Windows providers named when they rejected a request. `None` is a request without a model.
    learned: Mutex<HashMap<Option<String>, u64>>,
}

impl ModelWindows {
    /// `default_window` is the session model's window, when known.
    pub fn new(default_window: Option<u64>) -> Self {
        Self {
            default_window: default_window.filter(|window| *window > 0),
            ..Self::default()
        }
    }

    /// Windows of the other models the session may switch to.
    pub fn with_models(mut self, models: impl IntoIterator<Item = (String, u64)>) -> Self {
        self.by_model
            .extend(models.into_iter().filter(|(_, window)| *window > 0));
        self
    }

    /// The window for a request on `model`, or `None` when nobody knows it.
    pub fn window_for(&self, model: Option<&str>) -> Option<u64> {
        let declared = model
            .and_then(|model| self.by_model.get(model).copied())
            .or(self.default_window);
        self.limited(model, declared)
    }

    /// `declared`, or the smaller window a provider reported for `model`.
    pub(crate) fn limited(&self, model: Option<&str>, declared: Option<u64>) -> Option<u64> {
        let learned = self
            .learned
            .lock_or_recover()
            .get(&model.map(str::to_string))
            .copied();
        match (declared, learned) {
            (Some(declared), Some(learned)) => Some(declared.min(learned)),
            (declared, learned) => declared.or(learned),
        }
    }

    pub(crate) fn of(&self, request: &ExecutionRequest) -> Option<u64> {
        self.window_for(request.params.model.as_deref())
    }

    /// Records the window a provider named for `model`; a later, smaller one replaces it.
    pub(crate) fn learn(&self, model: Option<&str>, window: u64) {
        self.learned
            .lock_or_recover()
            .entry(model.map(str::to_string))
            .and_modify(|known| *known = (*known).min(window))
            .or_insert(window);
    }
}

#[cfg(test)]
mod tests;
