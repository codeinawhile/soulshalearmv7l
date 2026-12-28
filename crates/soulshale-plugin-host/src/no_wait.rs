//! Calls between plugins that refuse instead of waiting ([`call_flag::NO_WAIT`],
//! `interop.no_wait`). The host sees
//! whom a thread waits for only when it waits in the host. A thread that waits inside a plugin
//! (a join, a future) for one that calls another plugin closes a cycle nobody sees, so the
//! caller says that its call must not wait.
//!
//! [`call_flag::NO_WAIT`]: soulshale_abi::interop::call_flag::NO_WAIT

use std::cell::Cell;

use soulshale_abi::Status;
use soulshale_abi::interop::interop_status;

use crate::api::{Error, Result};

thread_local! {
    /// Whether this thread is in such a call.
    static NO_WAIT: Cell<bool> = const { Cell::new(false) };
    /// Whether a provider this thread asked refused because of that ([`provider`]).
    static REFUSED: Cell<bool> = const { Cell::new(false) };
}

/// Whether a call this thread makes must not wait for a plugin's lock.
pub(crate) fn active() -> bool {
    NO_WAIT.get()
}

/// Sets [`active`] for this thread until dropped.
pub(crate) struct Set(bool);

/// Every call this thread makes until the result is dropped refuses instead of waiting (`true`),
/// or may wait again (`false`).
pub(crate) fn set(on: bool) -> Set {
    Set(NO_WAIT.replace(on))
}

/// Runs `ask`, a call of a provider, and notes for [`unless_refused`] that it was refused.
pub(crate) fn provider(ask: impl FnOnce() -> Status) -> Status {
    // What the provider was refused itself is its own matter.
    let before = REFUSED.replace(false);
    let answer = ask();
    REFUSED.set(before || active() && answer == interop_status::BUSY);
    answer
}

/// Runs `ask`, which makes one answer of those of several providers; `BUSY` when one of them was
/// refused, as a part of the answer would be missing then.
pub(crate) fn unless_refused<T>(ask: impl FnOnce() -> Result<T>) -> Result<T> {
    let before = REFUSED.replace(false);
    let answer = ask();
    if REFUSED.replace(before) {
        return Err(Error::new(
            interop_status::BUSY,
            "a provider is at work and this call must not wait",
        ));
    }
    answer
}

impl Drop for Set {
    fn drop(&mut self) {
        NO_WAIT.set(self.0);
    }
}
