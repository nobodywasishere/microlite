//! A query can retain useful information even when an input is unavailable.
//! A complete query may also have an unknown value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Cancelled,
    MissingBody,
    RecursiveExpression,
    ExpressionDepth,
    SummaryBudget,
    TypeLength,
    TupleWidth,
    DispatchWidth,
    UnknownArgument,
    SolverBudget,
    Limit(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[must_use]
pub struct Outcome<T> {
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

/// A dependency can supply a useful answer without proving it complete.
/// Capture the first reason on each query and keep unrelated siblings independent.
pub(crate) struct Dependencies(std::cell::Cell<Outcome<()>>);

impl Default for Dependencies {
    fn default() -> Self {
        Self(std::cell::Cell::new(Outcome::complete(())))
    }
}

pub(super) type Memo<K, V> = std::cell::RefCell<std::collections::HashMap<K, Outcome<V>>>;

impl Dependencies {
    // A cached prefix is useful, but cannot prove that an overload is absent.
    // Release the map borrow while computing nested names or macro expressions.
    pub fn memo<K: Eq + std::hash::Hash, V: Clone>(
        &self,
        cache: &Memo<K, V>,
        key: K,
        compute: impl FnOnce(&K) -> V,
    ) -> V {
        if let Some(saved) = cache.borrow().get(&key) {
            return self.read(saved.clone());
        }
        let result = self.capture(|| compute(&key));
        cache.borrow_mut().insert(key, result.clone());
        self.read(result)
    }

    /// Read a child result, transferring its completeness to the parent.
    pub fn read<T>(&self, child: Outcome<T>) -> T {
        if self.0.get().is_complete()
            && let Some(reason) = child.reason
        {
            self.0.set(Outcome::partial((), reason));
        }
        child.value
    }

    pub fn capture<T>(&self, f: impl FnOnce() -> T) -> Outcome<T> {
        let parent = self.0.replace(Outcome::complete(()));
        let (value, limit) = microlite_types::Limits::capture(f);
        let mut result = self.0.replace(parent).map(|_| value);
        if result.is_complete() {
            result.reason = limit.map(Reason::Limit);
        }
        result
    }

    /// The index pays for a summary once. Only consumers of a truncated
    /// summary inherit the loss of evidence.
    pub fn read_summary(&self, limited: bool) {
        if limited {
            self.read(Outcome::partial((), Reason::SummaryBudget));
        }
    }

    pub fn status(&self) -> Outcome<()> {
        self.0.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lower_layer_limit_preserves_the_value_and_marks_only_its_query() {
        let deps = Dependencies::default();
        let partial = deps.capture(|| {
            microlite_types::Limits::hit("TYPE_BYTES");
            Some(42)
        });
        assert_eq!(
            partial,
            Outcome::partial(Some(42), Reason::Limit("TYPE_BYTES"))
        );
        assert_eq!(deps.capture(|| 7), Outcome::complete(7));
    }

    #[test]
    fn partial_children_keep_their_value_and_do_not_contaminate_siblings() {
        let deps = Dependencies::default();
        let parent = deps.capture(|| {
            let child = deps.capture(|| deps.read(Outcome::partial(42, Reason::SolverBudget)));
            assert_eq!(child.reason, Some(Reason::SolverBudget));
            let value = deps.read(child);
            assert_eq!(deps.capture(|| None::<u8>), Outcome::complete(None));
            deps.read(Outcome::partial((), Reason::SummaryBudget));
            value
        });
        assert_eq!(parent, Outcome::partial(42, Reason::SolverBudget));
        assert!(deps.status().is_complete());
        assert_eq!(deps.read(parent), 42);
        assert!(!deps.status().is_complete());
    }
}
