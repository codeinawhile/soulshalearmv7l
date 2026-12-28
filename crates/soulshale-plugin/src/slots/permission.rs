//! The permission provider and its answers.

use std::ffi::c_void;

use soulshale_abi::{self as abi, Location, Status, Uuid, status};

use crate::entry::guard;
use crate::error::Result;
use crate::raw;
use crate::text::str;

/// A permission provider's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Permission {
    /// Granted.
    Allow,
    /// Refused.
    Deny,
    /// Nobody set it: the node's default decides.
    Undefined,
    /// The provider cannot tell whether somebody set it, for example because the data of an offline
    /// player is not loaded. The default decides as for `Undefined`; only
    /// [`Player::permission_states`](crate::Player::permission_states) with
    /// [`KNOWN`](abi::commands::permission_flag::KNOWN) shows the difference. A server before
    /// commands 1.19 gets `Undefined` instead.
    Unknown,
}

/// The minor version of the server's `soulshale.commands`; 0 before `load`.
pub(crate) fn commands_minor() -> u16 {
    raw::host().map_or(0, |host| host.tables.commands.minor)
}

impl Permission {
    /// The minor version of `soulshale.commands` that `Unknown` and the flag `KNOWN` came with.
    const UNKNOWN_SINCE: u16 = 19;

    /// The answer for the server.
    pub(crate) fn raw(self) -> u32 {
        self.raw_for(commands_minor())
    }

    /// The answer for a server with this minor version of `soulshale.commands`.
    fn raw_for(self, minor: u16) -> u32 {
        match self {
            Permission::Allow => abi::commands::permission::ALLOW,
            Permission::Deny => abi::commands::permission::DENY,
            Permission::Undefined => abi::commands::permission::UNDEFINED,
            Permission::Unknown if minor >= Self::UNKNOWN_SINCE => {
                abi::commands::permission::UNKNOWN
            }
            // An older server takes `UNKNOWN` as a failed check, which denies.
            Permission::Unknown => abi::commands::permission::UNDEFINED,
        }
    }

    /// `flags` of `permission_states` without `KNOWN` where the server would refuse it.
    pub(crate) fn flags_for(minor: u16, flags: u32) -> u32 {
        if minor >= Self::UNKNOWN_SINCE {
            flags
        } else {
            flags & !abi::commands::permission_flag::KNOWN
        }
    }

    /// What `permission_state` and `permission_states` answer.
    pub(crate) fn from_state(state: u32) -> Self {
        match state {
            abi::commands::permission::ALLOW => Permission::Allow,
            abi::commands::permission::DENY => Permission::Deny,
            abi::commands::permission::UNKNOWN => Permission::Unknown,
            _ => Permission::Undefined,
        }
    }
}

type Provider = dyn Fn(Uuid, &str) -> Permission + Send + Sync;

/// Becomes the server's permission provider.
pub fn permission_provider(
    f: impl Fn(Uuid, &str) -> Permission + Send + Sync + 'static,
) -> Result<()> {
    unsafe extern "C" fn provide(
        user: *mut c_void,
        player: Uuid,
        node: abi::Str,
        out: *mut u32,
    ) -> Status {
        guard(|| {
            // SAFETY: `user` is the provider; the node and `out` are valid for the call.
            let (f, node, out) =
                unsafe { (&*user.cast::<Box<Provider>>(), str(node), out.as_mut()) };
            let Some(out) = out else {
                return status::INVALID_ARGUMENT;
            };
            *out = f(player, node).raw();
            status::OK
        })
    }
    let user: *mut Box<Provider> = Box::into_raw(Box::new(Box::new(f)));
    // SAFETY: the provider box is never freed: providers live as long as the process.
    let user = unsafe { raw::RawPtr::new(user.cast_const().cast()) };
    // SAFETY: the functions match `user`, which is never freed.
    unsafe { raw::slots::permissions(provide, user) }
}

type LocatedProvider = dyn Fn(Uuid, &str, Option<&Location>) -> Permission + Send + Sync;

/// [`permission_provider`] that also gets where the player runs the checked command, for
/// permissions that depend on the world or place; `None` for other checks.
pub fn permission_provider_at(
    f: impl Fn(Uuid, &str, Option<&Location>) -> Permission + Send + Sync + 'static,
) -> Result<()> {
    unsafe extern "C" fn provide(
        user: *mut c_void,
        player: Uuid,
        node: abi::Str,
        location: *const Location,
        out: *mut u32,
    ) -> Status {
        guard(|| {
            // SAFETY: `user` is the provider; the node, the location (or null) and `out` are
            // valid for the call.
            let (f, node, location, out) = unsafe {
                (
                    &*user.cast::<Box<LocatedProvider>>(),
                    str(node),
                    location.as_ref(),
                    out.as_mut(),
                )
            };
            let Some(out) = out else {
                return status::INVALID_ARGUMENT;
            };
            *out = f(player, node, location).raw();
            status::OK
        })
    }
    let user: *mut Box<LocatedProvider> = Box::into_raw(Box::new(Box::new(f)));
    // SAFETY: the provider box is never freed: providers live as long as the process.
    let user = unsafe { raw::RawPtr::new(user.cast_const().cast()) };
    // SAFETY: the functions match `user`, which is never freed.
    unsafe { raw::slots::permissions_with_location(provide, user) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_server_never_sees_unknown_or_its_flag() {
        use abi::commands::permission::{DENY, UNDEFINED, UNKNOWN};
        use abi::commands::permission_flag::{KNOWN, WITHOUT_OWN_GRANTS};
        assert_eq!(Permission::Unknown.raw_for(19), UNKNOWN);
        assert_eq!(Permission::Unknown.raw_for(18), UNDEFINED);
        assert_eq!(Permission::Deny.raw_for(18), DENY);
        let flags = KNOWN | WITHOUT_OWN_GRANTS;
        assert_eq!(Permission::flags_for(19, flags), flags);
        assert_eq!(Permission::flags_for(18, flags), WITHOUT_OWN_GRANTS);
        assert_eq!(Permission::from_state(UNKNOWN), Permission::Unknown);
    }
}
