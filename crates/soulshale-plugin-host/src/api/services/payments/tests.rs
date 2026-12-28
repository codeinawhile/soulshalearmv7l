//! Payments with a number, with a bank that keeps them as its contract asks.

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use soulshale_abi::services::economy_change::{DEPOSIT, TRANSFER, WITHDRAW};
use soulshale_abi::services::payment_state::{NO, PENDING, SAVED, UNKNOWN};
use soulshale_abi::services::{EconomySpec, service_priority};
use soulshale_abi::{Bool, ByteSink, Status, Str};

use super::*;
use crate::api::route::tests::plugin_named;
use crate::api::services::ServicesHost as _;
use crate::lockcheck::CheckedMutex;
use crate::{Plugin, PluginHost};

const ANNA: Uuid = Uuid::from_u128(1);
const BEN: Uuid = Uuid::from_u128(2);
/// Has no account.
const CLEO: Uuid = Uuid::from_u128(3);

/// What was paid with a number, and whether it is on disk.
type Made = (u32, Uuid, Uuid, String, u64, bool);
type During = Box<dyn FnOnce() -> Status + Send>;

struct Bank {
    /// The balances and the payments by number: one lock for both.
    books: CheckedMutex<(HashMap<Uuid, f64>, HashMap<Uuid, Made>)>,
    /// Runs once at the end of the next payment, and gives its status.
    during: CheckedMutex<Option<During>>,
    /// The status and answer of `state`, in place of the books'.
    says: CheckedMutex<Option<(Status, u32)>>,
    /// Payments without a number.
    plain: AtomicU32,
    /// How often the host freed the data of the payments.
    freed: AtomicU32,
}

fn bank<'a>(user: *mut c_void) -> &'a Bank {
    // SAFETY: the bank of the test, which outlives its host: each test makes it first, as the
    // host frees the data of the payments when it is dropped.
    unsafe { &*user.cast::<Bank>() }
}

unsafe extern "C" fn pay(
    user: *mut c_void,
    payment: *const EconomyPayment,
    result: *mut EconomyResult,
) -> Status {
    let bank = bank(user);
    // SAFETY: the host's records are valid for the call.
    let (p, result) = unsafe { (&*payment, &mut *result) };
    // SAFETY: the host's string is valid for the call.
    let currency = unsafe { p.currency.to_str() }.unwrap().to_owned();
    let made = (
        p.kind,
        p.account,
        p.other,
        currency,
        p.amount.to_bits(),
        false,
    );
    {
        let mut books = bank.books.lock().unwrap();
        let (balances, numbers) = &mut *books;
        if let Some(earlier) = numbers.get(&p.id) {
            let is_same = (&made.0, &made.1, &made.2, &made.3, &made.4)
                == (&earlier.0, &earlier.1, &earlier.2, &earlier.3, &earlier.4);
            if !is_same {
                return status::INVALID_ARGUMENT;
            }
            result.reason = economy_reason::ALREADY_DONE;
            return status::OK;
        }
        // On a copy, so that a transfer that fails half way leaves nothing behind.
        let mut after = balances.clone();
        let steps = match p.kind {
            DEPOSIT => vec![(p.account, p.amount)],
            WITHDRAW => vec![(p.account, -p.amount)],
            _ => vec![(p.account, -p.amount), (p.other, p.amount)],
        };
        for (account, change) in steps {
            let Some(balance) = after.get_mut(&account) else {
                result.reason = economy_reason::NO_ACCOUNT;
                return status::OK;
            };
            *balance += change;
            if *balance < 0.0 {
                result.reason = economy_reason::INSUFFICIENT_FUNDS;
                return status::OK;
            }
        }
        result.reason = economy_reason::SUCCESS;
        result.balance = after[&p.account];
        *balances = after;
        numbers.insert(p.id, made);
    }
    let during = bank.during.lock().unwrap().take();
    during.map_or(status::OK, |during| during())
}

/// Takes no transfers with a number.
unsafe extern "C" fn pay_no_transfers(
    user: *mut c_void,
    payment: *const EconomyPayment,
    result: *mut EconomyResult,
) -> Status {
    // SAFETY: the host's record; the rest is passed on.
    unsafe {
        if (*payment).kind == TRANSFER {
            return status::UNSUPPORTED;
        }
        pay(user, payment, result)
    }
}

unsafe extern "C" fn state(user: *mut c_void, id: Uuid, out: *mut u32) -> Status {
    let bank = bank(user);
    // SAFETY: the host's output is valid for the call.
    let out = unsafe { &mut *out };
    if let Some((status, says)) = *bank.says.lock().unwrap() {
        *out = says;
        return status;
    }
    *out = match bank.books.lock().unwrap().1.get(&id) {
        None => NO,
        Some(made) if made.5 => SAVED,
        Some(_) => PENDING,
    };
    status::OK
}

unsafe extern "C" fn free(user: *mut c_void) {
    bank(user).freed.fetch_add(1, Ordering::SeqCst);
}

extern "C" fn change(
    user: *mut c_void,
    _: u32,
    _: Uuid,
    _: Uuid,
    _: Str,
    _: f64,
    result: *mut EconomyResult,
) -> Status {
    let bank = bank(user);
    // SAFETY: the host's output is valid for the call.
    let result = unsafe { &mut *result };
    bank.plain.fetch_add(1, Ordering::SeqCst);
    result.reason = economy_reason::SUCCESS;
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

impl Bank {
    /// Anna and Ben have 10 each.
    fn new() -> Bank {
        let balances = HashMap::from([(ANNA, 10.0), (BEN, 10.0)]);
        Bank {
            books: CheckedMutex::new("test.books", (balances, HashMap::new())),
            during: CheckedMutex::new("test.during", None),
            says: CheckedMutex::new("test.says", None),
            plain: AtomicU32::new(0),
            freed: AtomicU32::new(0),
        }
    }

    fn user(&self) -> *mut c_void {
        std::ptr::from_ref(self).cast_mut().cast()
    }

    fn economy(&self, priority: u32) -> EconomySpec {
        EconomySpec {
            size: size_of::<EconomySpec>(),
            priority,
            fractional_digits: 2,
            user: self.user(),
            drop: None,
            has_account: has,
            create_account: create,
            balance,
            change,
            text,
        }
    }

    fn payments(&self) -> EconomyPaymentsSpec {
        EconomyPaymentsSpec {
            size: size_of::<EconomyPaymentsSpec>(),
            user: self.user(),
            drop: Some(free),
            pay,
            state,
        }
    }

    /// Registers the bank with its payments with a number.
    fn open(&self, on: &HostCall<'_>) {
        on.economy_register(&self.economy(service_priority::NORMAL))
            .unwrap();
        on.economy_payments_register(&self.payments()).unwrap();
    }

    fn balances(&self) -> [u64; 2] {
        let books = self.books.lock().unwrap();
        [ANNA, BEN].map(|a| books.0[&a].to_bits())
    }

    /// Everything so far reaches the disk.
    fn save(&self) {
        for made in self.books.lock().unwrap().1.values_mut() {
            made.5 = true;
        }
    }
}

fn on<'a>(host: &'a PluginHost, plugin: &'a Arc<Plugin>) -> HostCall<'a> {
    HostCall {
        inner: &host.inner,
        plugin,
    }
}

fn have(anna: f64, ben: f64) -> [u64; 2] {
    [anna.to_bits(), ben.to_bits()]
}

fn payment(
    id: u128,
    kind: u32,
    accounts: [Uuid; 2],
    currency: &str,
    amount: f64,
) -> EconomyPayment {
    EconomyPayment {
        size: size_of::<EconomyPayment>(),
        kind,
        id: Uuid::from_u128(id),
        account: accounts[0],
        other: accounts[1],
        currency: Str::new(currency),
        amount,
    }
}

/// The reason or the error of a payment by the plugin `bank`.
fn pay_at_bank(on: &HostCall<'_>, payment: &EconomyPayment) -> std::result::Result<u32, Status> {
    on.economy_change_once("bank", payment)
        .map(|r| r.reason)
        .map_err(|e| e.code)
}

/// A payment between Anna and Ben, or of Anna alone.
fn once(on: &HostCall<'_>, id: u128, kind: u32, amount: f64) -> std::result::Result<u32, Status> {
    pay_at_bank(on, &payment(id, kind, [ANNA, BEN], "", amount))
}

fn state_of(on: &HostCall<'_>, id: u128) -> std::result::Result<u32, Status> {
    on.economy_payment("bank", Uuid::from_u128(id))
        .map_err(|e| e.code)
}

/// Each kind is paid once, whatever comes later under its number, and its state follows the
/// provider's disk.
#[test]
fn the_same_number_is_paid_once() {
    let bank = Bank::new();
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "bank", None);
    let on = on(&host, &plugin);
    bank.open(&on);
    for (id, kind, after) in [
        (1, WITHDRAW, have(6.0, 10.0)),
        (2, DEPOSIT, have(10.0, 10.0)),
        (3, TRANSFER, have(6.0, 14.0)),
    ] {
        assert_eq!(state_of(&on, id), Ok(NO));
        assert_eq!(once(&on, id, kind, 4.0), Ok(economy_reason::SUCCESS));
        assert_eq!(state_of(&on, id), Ok(PENDING));
        assert_eq!(once(&on, id, kind, 4.0), Ok(economy_reason::ALREADY_DONE));
        bank.save();
        assert_eq!(state_of(&on, id), Ok(SAVED));
        assert_eq!(once(&on, id, kind, 4.0), Ok(economy_reason::ALREADY_DONE));
        assert_eq!(bank.balances(), after);
    }

    // Another payment under a used number.
    let refused = |kind, account, other, currency: &str, amount| {
        let payment = payment(3, kind, [account, other], currency, amount);
        assert_eq!(pay_at_bank(&on, &payment), Err(status::INVALID_ARGUMENT));
    };
    refused(WITHDRAW, ANNA, BEN, "", 4.0);
    refused(TRANSFER, BEN, BEN, "", 4.0);
    refused(TRANSFER, ANNA, ANNA, "", 4.0);
    refused(TRANSFER, ANNA, BEN, "gems", 4.0);
    refused(TRANSFER, ANNA, BEN, "", 5.0);
    // Nobody receives a withdrawal, so whom the caller names there does not count.
    let named = payment(1, WITHDRAW, [ANNA, CLEO], "", 4.0);
    assert_eq!(pay_at_bank(&on, &named), Ok(economy_reason::ALREADY_DONE));
    assert_eq!(bank.balances(), have(6.0, 14.0));
    assert_eq!(bank.plain.load(Ordering::SeqCst), 0);
}

#[test]
fn a_number_from_two_threads_at_once_is_paid_once() {
    let bank = Bank::new();
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "bank", None);
    bank.open(&on(&host, &plugin));
    let shops = ["shop", "market"].map(|id| plugin_named(&host, id, None));
    let start = std::sync::Barrier::new(2);
    for id in 0..100 {
        let mut both = std::thread::scope(|s| {
            let threads = shops.each_ref().map(|shop| {
                s.spawn(|| {
                    start.wait();
                    once(&on(&host, shop), id, TRANSFER, 0.0625)
                })
            });
            threads.map(|t| t.join().unwrap())
        });
        both.sort_unstable();
        assert_eq!(
            both,
            [
                Ok(economy_reason::SUCCESS),
                Ok(economy_reason::ALREADY_DONE)
            ]
        );
    }
    assert_eq!(bank.balances(), have(3.75, 16.25));
}

/// A refused payment moves nothing, also half way through a transfer, and its number stays free.
#[test]
fn a_refused_payment_leaves_its_number_free() {
    let bank = Bank::new();
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "bank", None);
    let on = on(&host, &plugin);
    bank.open(&on);
    let too_much = Ok(economy_reason::INSUFFICIENT_FUNDS);
    assert_eq!(once(&on, 1, WITHDRAW, 11.0), too_much);
    for amount in [f64::NAN, f64::INFINITY, -1.0] {
        let invalid = Ok(economy_reason::INVALID_AMOUNT);
        assert_eq!(once(&on, 1, WITHDRAW, amount), invalid);
    }
    // Anna's part is possible, but Cleo has no account.
    let half = payment(1, TRANSFER, [ANNA, CLEO], "", 4.0);
    assert_eq!(pay_at_bank(&on, &half), Ok(economy_reason::NO_ACCOUNT));
    assert_eq!(state_of(&on, 1), Ok(NO));
    assert_eq!(bank.balances(), have(10.0, 10.0));
    assert_eq!(once(&on, 1, TRANSFER, 4.0), Ok(economy_reason::SUCCESS));
    assert_eq!(bank.balances(), have(6.0, 14.0));
    for kind in [0, TRANSFER + 1] {
        assert_eq!(once(&on, 2, kind, 4.0), Err(status::INVALID_ARGUMENT));
    }
}

/// Without support for numbers nothing is paid, by no other way and by no other provider.
#[test]
fn an_economy_without_numbers_pays_nothing() {
    let (bank, other) = (Bank::new(), Bank::new());
    let host = PluginHost::empty();
    let (plugin, second) = (
        plugin_named(&host, "bank", None),
        plugin_named(&host, "other", None),
    );
    let (on, second) = (on(&host, &plugin), on(&host, &second));
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN));
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Err(status::NOT_FOUND));
    let denied = on.economy_payments_register(&bank.payments());
    assert_eq!(denied.map_err(|e| e.code), Err(status::DENIED));

    other.open(&second);
    on.economy_register(&bank.economy(service_priority::HIGH))
        .unwrap();
    for kind in [DEPOSIT, WITHDRAW, TRANSFER] {
        assert_eq!(once(&on, 1, kind, 4.0), Err(status::UNSUPPORTED));
    }
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN));

    // One that takes numbers, but no transfers with them.
    let mut short = bank.payments();
    short.size -= 1;
    let small = on.economy_payments_register(&short);
    assert_eq!(small.map_err(|e| e.code), Err(status::INVALID_ARGUMENT));
    let mut payments = bank.payments();
    payments.pay = pay_no_transfers;
    on.economy_payments_register(&payments).unwrap();
    assert_eq!(once(&on, 1, TRANSFER, 4.0), Err(status::UNSUPPORTED));
    assert_eq!(state_of(&on, 1), Ok(NO));

    for bank in [&bank, &other] {
        assert_eq!(bank.balances(), have(10.0, 10.0));
        assert_eq!(bank.plain.load(Ordering::SeqCst), 0);
        assert_eq!(bank.freed.load(Ordering::SeqCst), 0);
    }
}

/// The provider goes away while it pays, or fails after it has: the payer learns it later.
#[test]
fn a_payment_survives_a_provider_that_goes_away() {
    let bank = Arc::new(Bank::new());
    let host = Arc::new(PluginHost::empty());
    let plugin = plugin_named(&host, "bank", None);
    let on = on(&host, &plugin);
    bank.open(&on);
    let gone = {
        let (host, plugin, bank) = (Arc::clone(&host), Arc::clone(&plugin), Arc::clone(&bank));
        move || {
            super::tests::on(&host, &plugin)
                .economy_unregister()
                .unwrap();
            // Its data stays until the call has ended.
            assert_eq!(bank.freed.load(Ordering::SeqCst), 0);
            status::OK
        }
    };
    *bank.during.lock().unwrap() = Some(Box::new(gone));
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Ok(economy_reason::SUCCESS));
    assert_eq!(bank.freed.load(Ordering::SeqCst), 1);
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Err(status::NOT_FOUND));
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN), "never a certain no");

    // Back, first without numbers.
    on.economy_register(&bank.economy(service_priority::NORMAL))
        .unwrap();
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN));
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Err(status::UNSUPPORTED));
    on.economy_payments_register(&bank.payments()).unwrap();
    assert_eq!(state_of(&on, 1), Ok(PENDING));
    let again = Ok(economy_reason::ALREADY_DONE);
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), again);

    // It fails after the payment, also with a status that would mean "nothing paid" from the host.
    for (id, failure) in [
        (2, status::PANICKED),
        (3, status::NOT_FOUND),
        (4, status::DISABLED),
    ] {
        *bank.during.lock().unwrap() = Some(Box::new(move || failure));
        assert_eq!(once(&on, id, WITHDRAW, 1.0), Err(interop_status::UNCLEAR));
        assert_eq!(state_of(&on, id), Ok(PENDING));
        assert_eq!(once(&on, id, WITHDRAW, 1.0), again);
    }
    assert_eq!(bank.balances(), have(3.0, 10.0));

    // A new registration of the economy takes the payments of the old one with it.
    on.economy_register(&bank.economy(service_priority::NORMAL))
        .unwrap();
    assert_eq!(bank.freed.load(Ordering::SeqCst), 2);
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN));
}

/// Another economy, whether it answers first or alone, neither pays nor denies what was paid in the
/// one the payer named.
#[test]
fn another_economy_never_answers_for_the_named_one() {
    let (bank, other) = (Bank::new(), Bank::new());
    let host = PluginHost::empty();
    let (plugin, second) = (
        plugin_named(&host, "bank", None),
        plugin_named(&host, "other", None),
    );
    let (on, second) = (on(&host, &plugin), on(&host, &second));
    bank.open(&on);
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Ok(economy_reason::SUCCESS));

    second
        .economy_register(&other.economy(service_priority::HIGHEST))
        .unwrap();
    second.economy_payments_register(&other.payments()).unwrap();
    assert_eq!(state_of(&on, 1), Ok(PENDING));
    assert_eq!(
        once(&on, 1, WITHDRAW, 4.0),
        Ok(economy_reason::ALREADY_DONE)
    );

    on.economy_unregister().unwrap();
    assert_eq!(state_of(&on, 1), Ok(UNKNOWN));
    assert_eq!(once(&on, 1, WITHDRAW, 4.0), Err(status::NOT_FOUND));
    assert_eq!(bank.balances(), have(6.0, 10.0));
    assert_eq!(other.balances(), have(10.0, 10.0));
}

/// Only a sure answer of the provider counts.
#[test]
fn a_provider_that_cannot_say_leaves_a_payment_unknown() {
    let bank = Bank::new();
    let host = PluginHost::empty();
    let plugin = plugin_named(&host, "bank", None);
    let on = on(&host, &plugin);
    bank.open(&on);
    for (says, answer) in [
        ((status::OK, UNKNOWN), Ok(UNKNOWN)),
        ((status::OK, SAVED + 1), Ok(UNKNOWN)),
        ((status::ERROR, NO), Ok(UNKNOWN)),
        ((status::NOT_FOUND, NO), Ok(UNKNOWN)),
        ((interop_status::BUSY, NO), Err(interop_status::BUSY)),
    ] {
        *bank.says.lock().unwrap() = Some(says);
        assert_eq!(state_of(&on, 1), answer, "{says:?}");
    }
}
