//! Remembered automatic matches: which product a component was matched to on a platform.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use wmpcw_model::{Component, Country, MatchedProduct, ProductRef};

/// What a saved match is valid for. The component name is part of the key so that a different
/// part showing up under the same id (e.g. `gpu-0` after a graphics card swap) is matched anew.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct MatchKey {
    pub component: String,
    pub name: String,
    pub provider: String,
    pub country: Country,
}

impl MatchKey {
    pub fn new(component: &Component, provider: &str, country: Country) -> Self {
        MatchKey {
            component: component.id.0.clone(),
            name: component.name.clone(),
            provider: provider.to_string(),
            country,
        }
    }
}

/// One saved match as written to `state.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct SavedMatch {
    pub component: String,
    pub name: String,
    pub country: Country,
    pub product: ProductRef,
    pub title: String,
    #[serde(default)]
    pub image_url: Option<String>,
    #[serde(default)]
    pub score: u8,
}

#[derive(Default)]
struct Inner {
    map: HashMap<MatchKey, MatchedProduct>,
    /// Bumped on every change; compared with the last saved value.
    version: u64,
}

/// Shared, thread-safe store of automatic matches. Cheap to clone.
#[derive(Clone, Default)]
pub(crate) struct MatchStore {
    inner: Arc<Mutex<Inner>>,
}

impl MatchStore {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn get(&self, key: &MatchKey) -> Option<MatchedProduct> {
        self.lock().map.get(key).cloned()
    }

    pub fn insert(&self, key: MatchKey, product: MatchedProduct) {
        let mut inner = self.lock();
        if inner.map.get(&key) != Some(&product) {
            inner.map.insert(key, product);
            inner.version += 1;
        }
    }

    pub fn remove(&self, key: &MatchKey) {
        let mut inner = self.lock();
        if inner.map.remove(key).is_some() {
            inner.version += 1;
        }
    }

    /// Forgets every match of a component (all platforms and countries).
    pub fn remove_component(&self, component: &str) {
        let mut inner = self.lock();
        let before = inner.map.len();
        inner.map.retain(|k, _| k.component != component);
        if inner.map.len() != before {
            inner.version += 1;
        }
    }

    pub fn version(&self) -> u64 {
        self.lock().version
    }

    /// Replaces the content with saved matches (does not count as a change).
    pub fn load(&self, saved: Vec<SavedMatch>) {
        let mut inner = self.lock();
        inner.map = saved
            .into_iter()
            .map(|s| {
                let key = MatchKey {
                    component: s.component,
                    name: s.name,
                    provider: s.product.provider.clone(),
                    country: s.country,
                };
                let product = MatchedProduct {
                    product: s.product,
                    title: s.title,
                    image_url: s.image_url,
                    score: s.score,
                    pinned: false,
                };
                (key, product)
            })
            .collect();
    }

    /// All matches in a stable order, for saving.
    pub fn snapshot(&self) -> Vec<SavedMatch> {
        let inner = self.lock();
        let mut out: Vec<SavedMatch> = inner
            .map
            .iter()
            .map(|(k, m)| SavedMatch {
                component: k.component.clone(),
                name: k.name.clone(),
                country: k.country,
                product: m.product.clone(),
                title: m.title.clone(),
                image_url: m.image_url.clone(),
                score: m.score,
            })
            .collect();
        out.sort_by(|a, b| {
            (a.component.as_str(), a.product.provider.as_str(), a.country.code()).cmp(&(
                b.component.as_str(),
                b.product.provider.as_str(),
                b.country.code(),
            ))
        });
        out
    }
}
