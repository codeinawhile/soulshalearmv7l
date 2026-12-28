//! The C functions of a [`NumberedEconomyProvider`], as the host calls them.

#![allow(clippy::unwrap_used, reason = "a test: a failed step fails it")]

use std::collections::HashMap;
use std::sync::Mutex;

use soulshale_abi::Str;
use soulshale_abi::services::economy_reason;

use super::*;
use crate::services::Refusal;

const ANNA: Uuid = Uuid::from_u128(1);
const BEN: Uuid = Uuid::from_u128(2);

type Made = (PaymentKind, String, f64);

/// An economy with one step for everything, as the documentation asks for.
#[derive(Default)]
struct Bank {
    /// The balances, and what was paid with which number.
    books: Mutex<(HashMap<Uuid, f64>, HashMap<Uuid, Made>)>,
}

impl EconomyProvider for Bank {
    fn name(&self) -> String {
        "bank".to_owned()
    }
    fn currency_name(&self, _: &str, _: bool) -> String {
        "coin".to_owned()
    }
    fn format(&self, _: &str, amount: f64) -> String {
        amount.to_string()
    }
    fn has_account(&self, account: Uuid) -> bool {
        self.balance(account, "").is_ok()
    }
    fn create_account(&self, account: Uuid) -> Result<()> {
        self.books.lock().unwrap().0.entry(account).or_default();
        Ok(())
    }
    fn balance(&self, account: Uuid, _: &str) -> Result<f64> {
        let found = self.books.lock().unwrap().0.get(&account).copied();
        found.ok_or_else(|| Error::new(ErrorCode::NotFound, "no account"))
    }
    fn deposit(&self, _: Uuid, _: &str, _: f64) -> Result<Outcome> {
        Err(Error::msg("only with a number"))
    }
    fn withdraw(&self, _: Uuid, _: &str, _: f64) -> Result<Outcome> {
        Err(Error::msg("only with a number"))
    }
}

impl NumberedEconomyProvider for Bank {
    fn pay(&self, id: Uuid, payment: &NumberedPayment<'_>) -> Result<Outcome> {
        let mut books = self.books.lock().unwrap();
        let (balances, made) = &mut *books;
        if let Some((kind, currency, amount)) = made.get(&id) {
            let earlier = NumberedPayment {
                kind: *kind,
                currency,
                amount: *amount,
            };
            if earlier != *payment {
                return Err(Error::new(ErrorCode::InvalidArgument, "another payment"));
            }
            return Ok(Outcome::refused(Refusal::AlreadyDone, None));
        }
        let (from, to) = match payment.kind {
            PaymentKind::Deposit(to) => (None, Some(to)),
            PaymentKind::Withdraw(from) => (Some(from), None),
            PaymentKind::Transfer { from, to } => (Some(from), Some(to)),
        };
        // Everything is checked before anything changes.
        if [from, to]
            .iter()
            .flatten()
            .any(|a| !balances.contains_key(a))
        {
            return Ok(Outcome::refused(Refusal::NoAccount, None));
        }
        if from.is_some_and(|from| balances[&from] < payment.amount) {
            return Ok(Outcome::refused(Refusal::InsufficientFunds, None));
        }
        for (account, change) in [(from, -payment.amount), (to, payment.amount)] {
            if let Some(balance) = account.and_then(|a| balances.get_mut(&a)) {
                *balance += change;
            }
        }
        let what = (payment.kind, payment.currency.to_owned(), payment.amount);
        made.insert(id, what);
        Ok(Outcome::done(balances[&from.or(to).unwrap()]))
    }

    fn payment(&self, id: Uuid) -> PaymentState {
        if self.books.lock().unwrap().1.contains_key(&id) {
            PaymentState::Pending
        } else {
            PaymentState::No
        }
    }
}

/// The bank as the host holds it.
struct Held(*mut NumberedBox);

// SAFETY: the pointer is the box of a provider, which any thread may call.
unsafe impl Sync for Held {}

impl Held {
    fn pay(&self, id: u128, kind: u32, currency: &str, amount: f64) -> (Status, u32) {
        let payment = EconomyPayment {
            size: abi::size_of::<EconomyPayment>(),
            kind,
            id: Uuid::from_u128(id),
            account: ANNA,
            other: BEN,
            currency: Str::new(currency),
            amount,
        };
        let mut result = Outcome::refused(Refusal::Failed, None).to_raw();
        // SAFETY: the box of the test and records valid for the call.
        let status = unsafe { pay(self.0.cast(), &raw const payment, &raw mut result) };
        (status, result.reason)
    }

    fn state(&self, id: u128) -> PaymentState {
        let mut out = payment_state::UNKNOWN;
        // SAFETY: the box of the test and an output valid for the call.
        let status = unsafe { state(self.0.cast(), Uuid::from_u128(id), &raw mut out) };
        assert_eq!(status, status::OK);
        PaymentState::from_raw(out)
    }
}

/// Outcomes, refusals and errors reach the host, and a number from two threads at once is paid
/// once.
#[test]
fn a_number_is_paid_once() {
    use economy_change::{DEPOSIT, TRANSFER, WITHDRAW};
    let bank = Arc::new(Bank::default());
    bank.create_account(ANNA).unwrap();
    let mut provider: NumberedBox = Arc::clone(&bank) as NumberedBox;
    let held = Held(&raw mut provider);
    let done = (status::OK, economy_reason::SUCCESS);
    let again = (status::OK, economy_reason::ALREADY_DONE);

    assert_eq!(held.pay(1, DEPOSIT, "", 50.0), done);
    assert_eq!(held.pay(1, DEPOSIT, "", 50.0), again);
    for (kind, currency, amount) in [
        (WITHDRAW, "", 50.0),
        (DEPOSIT, "gems", 50.0),
        (DEPOSIT, "", 49.0),
    ] {
        assert_eq!(
            held.pay(1, kind, currency, amount).0,
            status::INVALID_ARGUMENT
        );
    }
    assert_eq!(held.pay(2, 9, "", 1.0).0, status::UNSUPPORTED);

    // Ben has no account yet: nothing moves, and the number stays free.
    let no_account = (status::OK, economy_reason::NO_ACCOUNT);
    assert_eq!(held.pay(2, TRANSFER, "", 20.0), no_account);
    assert_eq!(held.state(2), PaymentState::No);
    bank.create_account(BEN).unwrap();
    assert_eq!(held.pay(2, TRANSFER, "", 20.0), done);
    assert_eq!(held.state(2), PaymentState::Pending);

    for id in 10..20 {
        let mut both = std::thread::scope(|s| {
            let threads = [(); 2].map(|()| s.spawn(|| held.pay(id, WITHDRAW, "", 1.0)));
            threads.map(|t| t.join().unwrap())
        });
        both.sort_unstable();
        assert_eq!(both, [done, again]);
    }
    let balances = [ANNA, BEN].map(|a| bank.balance(a, "").unwrap());
    assert_eq!(balances.map(f64::to_bits), [20.0, 20.0].map(f64::to_bits));
}

/// Every state survives the way through the interface; one of a later version is unknown.
#[test]
fn states_keep_their_meaning() {
    use PaymentState::{No, Pending, Saved, Unknown};
    for state in [Saved, Pending, No, Unknown] {
        assert_eq!(PaymentState::from_raw(state.raw()), state);
    }
    assert_eq!(PaymentState::from_raw(9), Unknown);
}
