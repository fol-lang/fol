//! Which bodies the parser leaves out, and what it saw while parsing.

use super::SourceOutline;
use fol_stream::Source;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Which file a source is, and as what it is read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SourceKey {
    pub path: String,
    pub package: String,
    pub namespace: String,
}

impl SourceKey {
    pub fn of(source: &Source) -> Self {
        Self {
            path: source.path.clone(),
            package: source.package.clone(),
            namespace: source.namespace.clone(),
        }
    }
}

/// What the checks of other routines need to know of a body.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BodyFacts {
    /// Whether everything that the body stores in its parameters is known.
    pub plain: bool,
    /// The parameters that keep a loan, each with the one it comes from.
    pub kept: Vec<(String, String)>,
    /// The parameters that get values of the routine itself lent.
    pub lent: Vec<String>,
}

/// The bodies to leave out of one source, by the number of the declaration.
#[derive(Debug, Clone, Default)]
pub struct SourcePlan {
    /// The hash of the text that the plan is for.
    pub text: u64,
    pub left_out: HashMap<usize, BodyFacts>,
}

/// A source that was parsed.
#[derive(Debug, Clone)]
pub struct SeenSource {
    pub key: SourceKey,
    pub text: u64,
    /// Nothing for text that is not well formed.
    pub outline: Option<Arc<SourceOutline>>,
}

/// Tells the parser which bodies to leave out and collects what it parses.
#[derive(Debug, Default)]
pub struct BodyPlan {
    sources: HashMap<SourceKey, SourcePlan>,
    seen: Mutex<Vec<SeenSource>>,
}

impl BodyPlan {
    pub fn new(sources: HashMap<SourceKey, SourcePlan>) -> Self {
        Self {
            sources,
            seen: Mutex::default(),
        }
    }

    pub(crate) fn source(&self, key: &SourceKey, text: u64) -> Option<&SourcePlan> {
        self.sources.get(key).filter(|plan| plan.text == text)
    }

    /// Whether every body is parsed.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    pub(crate) fn note(&self, source: SeenSource) {
        self.seen.lock().expect("the list of sources").push(source);
    }

    /// The sources parsed so far, sorted and each once.
    pub fn seen(&self) -> Vec<SeenSource> {
        let mut seen = self.seen.lock().expect("the list of sources").clone();
        seen.sort_by(|one, two| one.key.cmp(&two.key));
        seen.dedup_by(|one, two| one.key == two.key);
        seen
    }
}
