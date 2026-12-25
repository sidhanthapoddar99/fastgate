//! A part that every document has from one read, until the next read.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::ops::{Deref, DerefMut};
use std::sync::Arc;

/// One read of a part that can be large. A copy costs nothing and stands for the same read. A
/// change goes to a copy of its own, so no other holder sees it.
#[derive(Debug, PartialEq)]
pub struct Shared<T>(Arc<T>);

impl<T> Shared<T> {
    /// Whether both are the same read, unchanged, so what was worked out from one holds for the
    /// other.
    pub fn same(one: &Self, other: &Self) -> bool {
        Arc::ptr_eq(&one.0, &other.0)
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> From<T> for Shared<T> {
    fn from(read: T) -> Self {
        Self(Arc::new(read))
    }
}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.0
    }
}

impl<T: Clone> DerefMut for Shared<T> {
    fn deref_mut(&mut self) -> &mut T {
        Arc::make_mut(&mut self.0)
    }
}

impl<T: Serialize> Serialize for Shared<T> {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        T::serialize(self, to)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Shared<T> {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        T::deserialize(from).map(Self::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_is_the_same_read_until_one_of_them_changes() {
        let read = Shared::from(vec![1, 2]);
        let mut held = read.clone();
        assert!(Shared::same(&read, &held));
        held.push(3);
        assert!(!Shared::same(&read, &held));
        assert_eq!((read.len(), held.len()), (2, 3), "only its own copy");
        let equal = Shared::from(vec![1, 2]);
        assert!(!Shared::same(&read, &equal), "another read, though equal");
        assert_eq!(read, equal);
    }
}
