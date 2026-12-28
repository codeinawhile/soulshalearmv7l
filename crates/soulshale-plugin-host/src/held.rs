//! State the host lends to plugins behind a raw pointer while it keeps the owner itself. A `Box`
//! cannot be that owner: moving one claims sole access to its value, which ends every pointer
//! taken from it before.

use std::ops::{Deref, DerefMut};
use std::ptr::NonNull;

/// A value with a fixed address that plugins may hold: moving the owner leaves the pointers of
/// [`Held::as_ptr`] valid, and dropping it frees the value.
pub(crate) struct Held<T>(NonNull<T>);

impl<T> Held<T> {
    pub(crate) fn new(value: T) -> Self {
        Held(NonNull::from(Box::leak(Box::new(value))))
    }

    /// The pointer to hand out; valid until the owner is dropped. Nothing may use it while a
    /// reference to the value taken from the owner is in use.
    pub(crate) fn as_ptr(&self) -> *mut T {
        self.0.as_ptr()
    }

    pub(crate) fn into_inner(self) -> T {
        let owner = std::mem::ManuallyDrop::new(self);
        // SAFETY: the pointer came from a `Box`, and `owner` never frees it again.
        *unsafe { Box::from_raw(owner.0.as_ptr()) }
    }
}

impl<T> Deref for Held<T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: the value lives as long as its owner; see `as_ptr` for the pointers handed out.
        unsafe { self.0.as_ref() }
    }
}

impl<T> DerefMut for Held<T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as in `deref`, and the owner is borrowed mutably.
        unsafe { self.0.as_mut() }
    }
}

impl<T> Drop for Held<T> {
    fn drop(&mut self) {
        // SAFETY: the pointer came from a `Box`; `into_inner`, which frees it too, skips this.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::Held;

    /// Under Miri this also checks that the pointer stays valid and the value is freed once.
    #[test]
    fn a_pointer_outlives_the_moves_of_its_owner() {
        let value = Rc::new(());
        let owner = Held::new((0, Rc::clone(&value)));
        let lent = owner.as_ptr();
        let mut moved = Box::new(owner);
        // SAFETY: the owner lives and nothing else uses the value.
        unsafe { (*lent).0 += 1 };
        assert_eq!((**moved).0, 1);
        (**moved).0 += 1;
        // SAFETY: as above.
        unsafe { (*lent).0 += 1 };
        let inner = moved.into_inner();
        assert_eq!((inner.0, Rc::strong_count(&value)), (3, 2));
        drop(Held::new(inner));
        assert_eq!(Rc::strong_count(&value), 1);
    }
}
