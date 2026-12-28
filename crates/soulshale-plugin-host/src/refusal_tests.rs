//! Calls of providers in circles: a thread the holder of a lock waits for asks a provider that
//! needs this lock. With `interop.no_wait` it is refused and the provider did nothing, without it
//! the call waits. No thread waits for a chunk populator's lock at all.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, mpsc};

use soulshale_abi::commands::permission;
use soulshale_abi::interop::{NoWaitCall, interop_status};
use soulshale_abi::services::{
    EconomyResult, EconomySpec, ProtectionQuery, ProtectionSpec, economy_change, economy_reason,
    protection_action, service_priority,
};
use soulshale_abi::slots::{GenChunk, GenWorld, PopulatorSpec, gen_stage};
use soulshale_abi::{
    BlockPos, Bool, ByteSink, Items, Status, Str, Uuid, WorldHandle, block_state, size_of, status,
};
use soulshale_platform::time::Duration;

use crate::api::interop::InteropHost as _;
use crate::api::route::tests::plugin_named;
use crate::api::services::ServicesHost as _;
use crate::api::{HostCall, Result};
use crate::generator::GeneratorWorld;
use crate::lockcheck::CheckedMutex;
use crate::permissions::{permission_state, permission_states, unless_busy};
use crate::serial_lock::{Lock, SerialLock};
use crate::{Nodes, PermissionCheck, PermissionProvider, Plugin, PluginHost, Shared};

const PLAYER: Uuid = Uuid::from_u128(1);
const OTHER: Uuid = Uuid::from_u128(2);

/// Runs `f` in `interop.no_wait` as a plugin does.
fn no_wait<R>(host: &PluginHost, plugin: &Arc<Plugin>, mut f: impl FnMut() -> R) -> R {
    extern "C" fn run(user: *mut c_void) {
        // SAFETY: the closure below, which lives during the call.
        unsafe { (*user.cast::<&mut dyn FnMut()>())() };
    }
    let mut result = None;
    let mut call = || result = Some(f());
    let mut call: &mut dyn FnMut() = &mut call;
    let spec = NoWaitCall {
        size: size_of::<NoWaitCall>(),
        run,
        user: (&raw mut call).cast(),
    };
    let on = on(host, plugin);
    on.no_wait(&spec).expect("a full record");
    assert!(!on.must_not_wait().expect("an answer"), "only inside");
    result.expect("it ran")
}

fn on<'a>(host: &'a PluginHost, plugin: &'a Arc<Plugin>) -> HostCall<'a> {
    HostCall {
        inner: &host.inner,
        plugin,
    }
}

fn code<T>(result: Result<T>) -> std::result::Result<T, Status> {
    result.map_err(|e| e.code)
}

/// While `held` runs `inside`, a thread it waits for makes `ask`: refused at once when it must not
/// wait, else answered once `held` has returned.
fn in_a_circle<R: Send + PartialEq + std::fmt::Debug>(
    held: impl FnOnce(&mut dyn FnMut()),
    refused: Option<&R>,
    answered: &R,
    ask: impl FnOnce() -> R + Send,
) {
    let (send, answers) = mpsc::channel();
    std::thread::scope(|scope| {
        let mut ask = Some(ask);
        held(&mut || {
            let ask = ask.take().expect("once");
            let send = send.clone();
            scope.spawn(move || send.send(ask()).expect("it is awaited"));
            if let Some(refused) = refused {
                assert_eq!(answers.recv().as_ref(), Ok(refused));
            } else {
                let early = answers.recv_timeout(Duration::from_millis(50));
                assert!(early.is_err(), "it waits: {early:?}");
            }
        });
        if refused.is_none() {
            assert_eq!(answers.recv().as_ref(), Ok(answered));
        }
    });
}

extern "C" fn allow(user: *mut c_void, _: Uuid, _: Str, out: *mut u32) -> Status {
    // SAFETY: the counter of the test and the host's output.
    unsafe {
        (*user.cast::<AtomicU32>()).fetch_add(1, Ordering::Relaxed);
        *out = permission::ALLOW;
    }
    status::OK
}

#[test]
fn a_permission_check_is_refused_when_it_must_not_wait() {
    for refuses in [true, false] {
        let host = PluginHost::empty();
        let perms = plugin_named(&host, "perms", Some(SerialLock::default()));
        let shop = plugin_named(&host, "shop", None);
        let asked = AtomicU32::new(0);
        *host.inner.permission.write().expect("the slot") = Some(PermissionProvider {
            plugin: perms.local,
            check: PermissionCheck::Plain(allow),
            user: Shared(std::ptr::from_ref(&asked).cast_mut().cast()),
        });
        let check = || {
            let (inner, player) = (&host.inner, PLAYER.to_u128());
            code(unless_busy(inner, player, "shop.buy", || {
                permission_state(inner, player, "shop.buy")
            }))
        };
        in_a_circle(
            |inside| {
                perms.call("a command", || {
                    inside();
                    assert_eq!(asked.load(Ordering::Relaxed), 0);
                    // A nested check of the thread that holds the lock needs no wait.
                    assert_eq!(no_wait(&host, &shop, check), Ok(permission::ALLOW));
                    asked.store(0, Ordering::Relaxed);
                    status::OK
                });
            },
            refuses.then_some(&Err(interop_status::BUSY)),
            &Ok(permission::ALLOW),
            || {
                if refuses {
                    no_wait(&host, &shop, check)
                } else {
                    check()
                }
            },
        );
        // Free again: nobody is refused.
        assert_eq!(no_wait(&host, &shop, check), Ok(permission::ALLOW));
    }
}

/// The caller's own grants spare a check the provider's lock, unless they are left out.
#[test]
fn a_check_without_own_grants_is_refused_when_it_must_not_wait() {
    let host = PluginHost::empty();
    let perms = plugin_named(&host, "perms", Some(SerialLock::default()));
    let shop = plugin_named(&host, "shop", None);
    let asked = AtomicU32::new(0);
    *host.inner.permission.write().expect("the slot") = Some(PermissionProvider {
        plugin: perms.local,
        check: PermissionCheck::Plain(allow),
        user: Shared(std::ptr::from_ref(&asked).cast_mut().cast()),
    });
    let (inner, player) = (&host.inner, PLAYER.to_u128());
    let list = ["shop.buy", "shop.sell"];
    let nodes = |list: &[&str]| Nodes::new(list).expect("valid nodes");
    inner
        .grants
        .add("other", player, nodes(&list[..1]), false, None);
    inner.grants.add("shop", player, nodes(&list), true, None);
    let ask = |list: &[&str], without| {
        no_wait(&host, &shop, || {
            code(permission_states(inner, player, list, without, false))
        })
    };
    in_a_circle(
        |inside| {
            perms.call("a command", || {
                inside();
                assert_eq!(asked.load(Ordering::Relaxed), 0);
                status::OK
            });
        },
        Some(&(
            Ok(vec![permission::ALLOW; 2]),
            Err(interop_status::BUSY),
            Ok(vec![permission::DENY]),
        )),
        &(Ok(Vec::new()), Ok(Vec::new()), Ok(Vec::new())),
        || {
            (
                ask(&list, None),
                ask(&list, Some("shop")),
                ask(&list[..1], Some("shop")),
            )
        },
    );
    // Free again: nobody is refused.
    let free = [permission::DENY, permission::ALLOW];
    assert_eq!(ask(&list, Some("shop")), Ok(free.to_vec()));
}

/// An economy with a lock of its own.
struct Bank {
    door: SerialLock,
    /// What `PLAYER` and `OTHER` have.
    accounts: CheckedMutex<[f64; 2]>,
    /// The next changes that are refused (`true`) whether they may wait or not.
    refuses: CheckedMutex<VecDeque<bool>>,
}

extern "C" fn change(
    user: *mut c_void,
    kind: u32,
    account: Uuid,
    _: Uuid,
    _: Str,
    amount: f64,
    result: *mut EconomyResult,
) -> Status {
    // SAFETY: the bank of the test and the host's output.
    let (bank, result) = unsafe { (&*user.cast::<Bank>(), &mut *result) };
    if kind == economy_change::TRANSFER {
        return status::UNSUPPORTED;
    }
    let refuses = bank.refuses.lock().expect("a script").pop_front();
    if refuses == Some(true) {
        return interop_status::BUSY;
    }
    let door = match bank.door.lock_now() {
        None if crate::no_wait::active() => return interop_status::BUSY,
        None => match bank.door.lock(&mut ()) {
            Lock::Held(door) => Some(door),
            Lock::Help(_) | Lock::GivenUp => return status::ERROR,
        },
        door => door,
    };
    let mut accounts = bank.accounts.lock().expect("the accounts");
    let balance = &mut accounts[usize::from(account != PLAYER)];
    *balance += if kind == economy_change::DEPOSIT {
        amount
    } else {
        -amount
    };
    result.reason = economy_reason::SUCCESS;
    result.balance = *balance;
    drop(accounts);
    drop(door);
    status::OK
}

extern "C" fn has(_: *mut c_void, _: Uuid, _: *mut Bool) -> Status {
    status::OK
}

extern "C" fn create(_: *mut c_void, _: Uuid) -> Status {
    status::OK
}

extern "C" fn balance(_: *mut c_void, _: Uuid, _: Str, _: *mut f64) -> Status {
    status::OK
}

extern "C" fn text(_: *mut c_void, _: u32, _: Str, _: f64, _: *const ByteSink) -> Status {
    status::OK
}

fn bank(host: &PluginHost, refuses: &[bool]) -> Arc<Bank> {
    let bank = Arc::new(Bank {
        door: SerialLock::default(),
        accounts: CheckedMutex::new("test.accounts", [10.0, 0.0]),
        refuses: CheckedMutex::new("test.refuses", refuses.iter().copied().collect()),
    });
    let plugin = plugin_named(host, "bank", None);
    let spec = EconomySpec {
        size: size_of::<EconomySpec>(),
        priority: service_priority::NORMAL,
        fractional_digits: 2,
        user: Arc::as_ptr(&bank).cast_mut().cast(),
        drop: None,
        has_account: has,
        create_account: create,
        balance,
        change,
        text,
    };
    on(host, &plugin).economy_register(&spec).expect("a spec");
    bank
}

/// The economy's plugin holds its lock and waits for the thread that pays.
#[test]
fn a_payment_is_refused_without_being_made_when_it_must_not_wait() {
    for refuses in [true, false] {
        let host = PluginHost::empty();
        let bank = bank(&host, &[]);
        let shop = plugin_named(&host, "shop", None);
        let pay = || {
            let on = on(&host, &shop);
            code(on.economy_change(economy_change::WITHDRAW, PLAYER, OTHER, "", 4.0))
                .map(|r| (r.reason, r.balance.to_bits()))
        };
        in_a_circle(
            |inside| {
                let door = bank.door.lock_now();
                assert!(door.is_some(), "it is free");
                inside();
                assert_eq!(
                    bank.accounts.lock().expect("the accounts")[0].to_bits(),
                    10f64.to_bits(),
                    "nothing was paid"
                );
            },
            refuses.then_some(&Err(interop_status::BUSY)),
            &Ok((economy_reason::SUCCESS, 6f64.to_bits())),
            || {
                if refuses {
                    no_wait(&host, &shop, pay)
                } else {
                    pay()
                }
            },
        );
    }
}

/// A transfer in two steps, each of which may be refused: the money is all there afterwards, on
/// one side or the other.
#[test]
fn a_refused_transfer_moves_nothing() {
    let moved = (Ok(economy_reason::SUCCESS), [6.0, 4.0]);
    let refused = (Err(interop_status::BUSY), [10.0, 0.0]);
    // It could not be paid back at once, but was afterwards.
    let later = (Ok(economy_reason::FAILED), [10.0, 0.0]);
    for (refuses, (answer, after)) in [
        (&[][..], moved),
        (&[true], refused),
        (&[false, true], refused),
        (&[false, true, true], later),
    ] {
        let host = PluginHost::empty();
        let bank = bank(&host, refuses);
        let shop = plugin_named(&host, "shop", None);
        let on = on(&host, &shop);
        let ended = on.economy_change(economy_change::TRANSFER, PLAYER, OTHER, "", 4.0);
        assert_eq!(code(ended).map(|r| r.reason), answer, "{refuses:?}");
        let accounts = bank.accounts.lock().expect("the accounts");
        assert_eq!(
            accounts.map(f64::to_bits),
            after.map(f64::to_bits),
            "{refuses:?}"
        );
    }
}

extern "C" fn at_work(_: *mut c_void, _: *const ProtectionQuery, _: *mut u32) -> Status {
    interop_status::BUSY
}

/// A question to all providers has no answer when one is refused; a provider that fails where the
/// caller may wait still denies.
#[test]
fn a_protection_that_is_refused_is_no_answer() {
    let host = PluginHost::empty();
    let guard = plugin_named(&host, "guard", None);
    let spec = ProtectionSpec {
        size: size_of::<ProtectionSpec>(),
        priority: service_priority::NORMAL,
        user: std::ptr::null_mut(),
        drop: None,
        check: at_work,
    };
    on(&host, &guard)
        .protection_register(&spec)
        .expect("a spec");
    let query = ProtectionQuery {
        size: size_of::<ProtectionQuery>(),
        action: protection_action::BREAK,
        player: PLAYER,
        world: WorldHandle::NONE,
        pos: BlockPos { x: 0, y: 0, z: 0 },
        target: Uuid::from_u128(0),
        state: block_state::NONE,
        entity_type: 0,
    };
    let may = || code(on(&host, &guard).may(&query));
    assert_eq!(may(), Ok(false));
    assert_eq!(no_wait(&host, &guard, may), Err(interop_status::BUSY));
    assert_eq!(may(), Ok(false));
}

extern "C" fn populate(user: *mut c_void, _: *const GenWorld, chunks: Items<GenChunk>) -> Status {
    // SAFETY: the counter of the test and the host's records.
    unsafe {
        let chunks = u32::try_from(chunks.as_slice().len()).expect("few");
        (*user.cast::<AtomicU32>()).fetch_add(chunks, Ordering::Relaxed);
    }
    status::OK
}

/// A handler of a serialized plugin loads a chunk its own populator works on, on another thread or
/// on the handler's own.
#[test]
fn a_populator_runs_while_its_plugin_waits_for_the_chunk() {
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "trees", Some(SerialLock::default()));
    let populated = AtomicU32::new(0);
    let spec = PopulatorSpec {
        size: size_of::<PopulatorSpec>(),
        stage: gen_stage::AFTER_FEATURES,
        user: std::ptr::from_ref(&populated).cast_mut().cast(),
        populate,
        applies: None,
    };
    let list = &host.inner.populators;
    list.lock()
        .expect("the list")
        .push((plugin.local, Shared(spec)));
    let populators = host.chunk_populators();
    let world = GeneratorWorld {
        dimension: "minecraft:overworld",
        min_y: 0,
        height: 16,
        seed: 0,
        biomes: &[],
        name: "",
        uid: 0,
        id: "",
    };
    let run = || populators[0].populate(&world, &mut [([0, 0], Vec::new())], false);
    plugin.call("a handler", || {
        assert!(std::thread::scope(|s| s.spawn(run).join()).expect("no panic"));
        assert!(run());
        status::OK
    });
    assert_eq!(populated.load(Ordering::Relaxed), 2);
}
