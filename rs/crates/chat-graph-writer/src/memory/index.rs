use std::collections::BTreeMap;
use std::sync::Arc;

/// Turns text into a vector. The model is injected: the view layer never names one.
pub trait Embedder: Send + Sync {
    /// The identity of the model and its settings; a slot is only searched with the embedder of this id.
    fn id(&self) -> &str;
    fn embed(&self, text: &str) -> Vec<f32>;
}

/// Cosine similarity; 0 for a zero vector or a length mismatch.
pub fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    let (mut dot, mut na, mut nb) = (0f64, 0f64, 0f64);
    for (x, y) in a.iter().zip(b) {
        let (x, y) = (f64::from(*x), f64::from(*y));
        dot += x * y;
        na += x * x;
        nb += y * y;
    }
    if na == 0.0 || nb == 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

/// The vectors of one embedding model for one account.
#[derive(Clone)]
pub(crate) struct Slot {
    pub embedder: Arc<dyn Embedder>,
    pub vectors: BTreeMap<String, Vec<f32>>,
}

/// One account's index: the active slot and the one it replaced, kept for rollback.
#[derive(Clone, Default)]
pub(crate) struct Index {
    pub active: Option<Slot>,
    pub previous: Option<Slot>,
}

impl Index {
    /// Remove an item's vector from every slot (the active one and the preserved one).
    pub fn purge(&mut self, id: &str) -> usize {
        let mut n = 0;
        for slot in [self.active.as_mut(), self.previous.as_mut()]
            .into_iter()
            .flatten()
        {
            if slot.vectors.remove(id).is_some() {
                n += 1;
            }
        }
        n
    }
}
