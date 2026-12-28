//! Payments with a number (`services.economy_change_once`): passed to the economy the payer
//! names, which keeps the numbers. The host never pays another way instead.

use soulshale_abi::interop::interop_status;
use soulshale_abi::services::{
    EconomyPayment, EconomyPaymentsSpec, EconomyResult, economy_change, economy_reason,
    payment_state,
};
use soulshale_abi::{Uuid, size_of, status};

use super::{full, invalid_amount, refused};
use crate::api::generate::str_arg;
use crate::api::{Error, HostCall, Result};
use crate::services::{Called, check};

impl HostCall<'_> {
    pub(super) fn register_payments(&self, spec: &EconomyPaymentsSpec) -> Result<()> {
        full::<EconomyPaymentsSpec>(spec.size, "the economy payments spec is too small")?;
        if self
            .inner
            .contracts
            .add_economy_payments(self.plugin, *spec)
        {
            Ok(())
        } else {
            Err(Error::new(
                status::DENIED,
                "only an economy provider takes payments with a number",
            ))
        }
    }

    /// The payments with a number of the economy of this plugin; `None` when it has none.
    fn payments(&self, economy: &str) -> Result<Option<Called<EconomyPaymentsSpec>>> {
        let found = self.inner.contracts.economy.of_plugin(self.inner, economy);
        let found = found.ok_or_else(|| Error::not_found("the plugin provides no economy"))?;
        Ok(found.spec.payments.map(|payments| Called {
            plugin: found.plugin,
            spec: payments.spec,
            user: payments.user,
        }))
    }

    pub(super) fn pay(&self, economy: &str, payment: &EconomyPayment) -> Result<EconomyResult> {
        full::<EconomyPayment>(payment.size, "the economy payment is too small")?;
        if !(economy_change::DEPOSIT..=economy_change::TRANSFER).contains(&payment.kind) {
            return Err(Error::invalid("the kind is not one of economy_change"));
        }
        // SAFETY: the plugin's string is valid for the call.
        unsafe { str_arg(payment.currency) }?;
        let payments = self.payments(economy)?.ok_or_else(|| {
            Error::new(
                status::UNSUPPORTED,
                "the economy takes no payments with a number",
            )
        })?;
        if invalid_amount(payment.amount) {
            return Ok(refused(economy_reason::INVALID_AMOUNT));
        }
        let mut payment = EconomyPayment {
            size: size_of::<EconomyPayment>(),
            ..*payment
        };
        if payment.kind != economy_change::TRANSFER {
            payment.other = Uuid::from_u128(0);
        }
        let mut result = refused(economy_reason::FAILED);
        let mut asked = false;
        let s = payments.call(|spec, user| {
            asked = true;
            // SAFETY: the provider's function with its data; the arguments are valid for the
            // call.
            unsafe { (spec.pay)(user, &raw const payment, &raw mut result) }
        });
        match s {
            status::UNSUPPORTED => {
                return Err(Error::new(
                    s,
                    "the economy cannot make this kind of payment with a number",
                ));
            }
            status::INVALID_ARGUMENT => {
                return Err(Error::invalid(
                    "another payment with this number is made already",
                ));
            }
            // What failed inside the provider says nothing about the payment, and its status must
            // not read as one of the host's, which say that nothing was paid.
            s if asked && s != status::OK && s != interop_status::BUSY => {
                return Err(Error::new(
                    interop_status::UNCLEAR,
                    format!("the economy answered {s}: the payment may be made"),
                ));
            }
            s => check(s, "economy")?,
        }
        result.size = size_of::<EconomyResult>();
        if result.reason > economy_reason::ALREADY_DONE {
            result.reason = economy_reason::FAILED;
        }
        Ok(result)
    }

    /// What became of a payment; without a certain answer [`payment_state::UNKNOWN`].
    pub(super) fn payment(&self, economy: &str, id: Uuid) -> Result<u32> {
        let Ok(Some(payments)) = self.payments(economy) else {
            return Ok(payment_state::UNKNOWN);
        };
        let mut state = payment_state::UNKNOWN;
        let s = payments.call(|spec, user| {
            // SAFETY: the provider's function with its data and an output valid for the call.
            unsafe { (spec.state)(user, id, &raw mut state) }
        });
        // It did not answer yet: the caller can ask again where it may wait.
        if s == interop_status::BUSY {
            check(s, "economy")?;
        }
        if s != status::OK || state > payment_state::SAVED {
            state = payment_state::UNKNOWN;
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests;
