//! Answers about types that all shares of a program keep.

use crate::BackendResult;
use fol_lower::LoweredTypeId;
use std::sync::atomic::{AtomicU8, Ordering::Relaxed};

const NO: u8 = 1;
const YES: u8 = 2;

/// The answers to one question, by type.
#[derive(Debug)]
pub struct Known(Vec<AtomicU8>);

impl Known {
    pub fn for_types(count: usize) -> Self {
        Self((0..count).map(|_| AtomicU8::new(0)).collect())
    }

    /// The answer for a type, from `find` when it is not known.
    pub fn get(
        &self,
        id: LoweredTypeId,
        find: impl FnOnce() -> BackendResult<bool>,
    ) -> BackendResult<bool> {
        let Some(known) = self.0.get(id.0) else {
            return find();
        };
        match known.load(Relaxed) {
            NO => Ok(false),
            YES => Ok(true),
            _ => {
                let answer = find()?;
                known.store(if answer { YES } else { NO }, Relaxed);
                Ok(answer)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Known;
    use crate::{BackendError, BackendErrorKind};
    use fol_lower::LoweredTypeId;

    #[test]
    fn answers_are_found_once_and_errors_are_not_kept() {
        let known = Known::for_types(2);
        let id = LoweredTypeId(1);
        let failure = || BackendError::new(BackendErrorKind::InvalidInput, "no type");
        assert!(known.get(id, || Err(failure())).is_err());
        assert!(known.get(id, || Ok(true)).unwrap());
        assert!(known.get(id, || unreachable!()).unwrap());
        assert!(!known.get(LoweredTypeId(0), || Ok(false)).unwrap());
        assert!(!known.get(LoweredTypeId(0), || unreachable!()).unwrap());
        assert!(known.get(LoweredTypeId(2), || Ok(true)).unwrap());
        assert!(!known.get(LoweredTypeId(2), || Ok(false)).unwrap());
    }
}
