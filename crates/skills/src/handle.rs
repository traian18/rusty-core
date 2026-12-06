//! A catalog that can be replaced while the session lives: the provider and
//! the tools read the current one, and the host swaps in a rediscovered one
//! between runs.

use std::sync::{Arc, PoisonError, RwLock};

use crate::catalog::SkillCatalog;

/// A shared, replaceable [`SkillCatalog`]. Cloning shares the same slot.
#[derive(Debug, Clone, Default)]
pub struct CatalogHandle(Arc<RwLock<Arc<SkillCatalog>>>);

impl CatalogHandle {
    pub fn new(catalog: Arc<SkillCatalog>) -> Self {
        Self(Arc::new(RwLock::new(catalog)))
    }

    /// The catalog as it is now.
    pub fn current(&self) -> Arc<SkillCatalog> {
        self.0
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Swaps in a new catalog for every holder of this handle.
    pub fn replace(&self, catalog: Arc<SkillCatalog>) {
        *self.0.write().unwrap_or_else(PoisonError::into_inner) = catalog;
    }
}

impl From<Arc<SkillCatalog>> for CatalogHandle {
    fn from(catalog: Arc<SkillCatalog>) -> Self {
        Self::new(catalog)
    }
}

impl From<SkillCatalog> for CatalogHandle {
    fn from(catalog: SkillCatalog) -> Self {
        Self::new(Arc::new(catalog))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clones_see_a_replacement() {
        let handle = CatalogHandle::from(SkillCatalog::default());
        let other = handle.clone();
        let replacement = Arc::new(SkillCatalog::default().with_languages(vec!["rust".into()]));
        handle.replace(replacement);
        assert_eq!(other.current().languages(), ["rust".to_string()]);
    }
}
