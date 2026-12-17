//! A query can retain useful information even when an input is unavailable.
//! A complete query may also have an unknown value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reason {
    MissingBody,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub(crate) struct Outcome<T> {
    pub value: T,
    pub reason: Option<Reason>,
}

impl<T> Outcome<T> {
    pub fn complete(value: T) -> Self {
        Self {
            value,
            reason: None,
        }
    }

    pub fn partial(value: T, reason: Reason) -> Self {
        Self {
            value,
            reason: Some(reason),
        }
    }

    pub fn is_complete(&self) -> bool {
        self.reason.is_none()
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Outcome<U> {
        Outcome {
            value: f(self.value),
            reason: self.reason,
        }
    }
}
