use std::fmt;
use std::num::NonZeroUsize;

use serde::{Deserialize, Serialize};

use crate::claim::Claim;
use crate::schema::Catalog;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(transparent)]
pub struct VerificationBound(NonZeroUsize);

impl VerificationBound {
    pub const MIN: Self = Self(NonZeroUsize::MIN);

    #[must_use]
    pub const fn new(value: usize) -> Option<Self> {
        match NonZeroUsize::new(value) {
            Some(bound) => Some(Self(bound)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> usize {
        self.0.get()
    }
}

impl From<NonZeroUsize> for VerificationBound {
    fn from(value: NonZeroUsize) -> Self {
        Self(value)
    }
}

impl fmt::Display for VerificationBound {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct VerificationSpec {
    pub catalog: Catalog,
    pub axioms: Vec<Claim>,
    pub laws: Vec<Claim>,
    pub max_bound: VerificationBound,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verification_bound_rejects_zero_and_preserves_nonzero_values() {
        assert_eq!(VerificationBound::new(0), None);
        assert_eq!(VerificationBound::MIN.get(), 1);
        assert_eq!(VerificationBound::MIN.to_string(), "1");

        let three = VerificationBound::new(3).expect("3 is non-zero");
        assert_eq!(three.get(), 3);
        assert_eq!(three.to_string(), "3");
        assert_eq!(VerificationBound::from(NonZeroUsize::new(3).unwrap()), three);
    }
}
