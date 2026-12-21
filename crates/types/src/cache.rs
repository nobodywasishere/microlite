//! Persistent indexes store spellings, never arena IDs. Serde's nested
//! visitors share the destination table for the duration of one file.
use super::{Interner, PathId, TypeRef};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::cell::RefCell;

thread_local! {
    static PATHS: RefCell<Option<Interner>> = const { RefCell::new(None) };
}

impl Interner {
    pub fn with_cache_paths<T>(&self, f: impl FnOnce() -> T) -> T {
        struct Restore(Option<Interner>);
        impl Drop for Restore {
            fn drop(&mut self) {
                PATHS.replace(self.0.take());
            }
        }
        let _guard = Restore(PATHS.replace(Some(self.clone())));
        f()
    }

    pub fn decoding() -> Self {
        PATHS.with_borrow(|p| p.as_ref().expect("index codec needs an interner").clone())
    }
}

impl Serialize for PathId {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(Interner::decoding().resolve(*self))
    }
}

impl<'de> Deserialize<'de> for PathId {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Interner::decoding().intern(<&str>::deserialize(d)?))
    }
}

impl Serialize for TypeRef {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for TypeRef {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Ok(Interner::decoding().typed(<&str>::deserialize(d)?))
    }
}
