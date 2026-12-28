//! `soulshale.services`: the host side of [`soulshale_abi::services`]. The providers live in
//! [`crate::services`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::services::*;
#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::{
    Aabb, BlockBox, BlockPos, BlockState, Bool, Bytes, Ctx, DataValue, Each, In, InOut, ItemStack,
    Items, ItemsMut, Key, Location, Opt, Owner, PluginId, Ptr, Str, Text, Uuid, Value, Vec3,
    WorldHandle,
};

soulshale_abi::soulshale_services!(crate::api::generate::host_interface {
    global ServicesGlobal, read ServicesRead, write ServicesWrite, host ServicesHost;
});

use std::sync::Arc;

use soulshale_abi::{ListSink, block_state, size_of, status};

use crate::api::{Error, HostCall, Result};
use crate::services::{Called, check, namespace, text_of, valid_priority};
use crate::{Shared, no_wait};
use soulshale_abi::interop::interop_status;

mod area;
mod payments;

/// The longest text `placeholder_resolve` takes, in bytes.
const MAX_TEXT: usize = 1 << 20;

/// A record of at least the size of `T` (the 1.0 records), or an error.
fn full<T>(size: u32, what: &'static str) -> Result<()> {
    if size < size_of::<T>() {
        return Err(Error::invalid(what));
    }
    Ok(())
}

fn priority(priority: u32) -> Result<()> {
    if valid_priority(priority) {
        Ok(())
    } else {
        Err(Error::invalid(
            "the priority is not one of service_priority",
        ))
    }
}

/// The caller's question as the full record providers get: records of plugins built before 1.3
/// end before `state`, and a block that is not named is `NONE`, also when the caller left 0.
fn full_query(query: &ProtectionQuery) -> Result<ProtectionQuery> {
    let size = query.size as usize;
    if size < std::mem::offset_of!(ProtectionQuery, state) {
        return Err(Error::invalid("the protection query is too small"));
    }
    let (state, entity_type) = if size >= std::mem::size_of::<ProtectionQuery>() {
        (query.state, query.entity_type)
    } else {
        (0, 0)
    };
    Ok(ProtectionQuery {
        size: size_of::<ProtectionQuery>(),
        action: query.action,
        player: query.player,
        world: query.world,
        pos: query.pos,
        target: query.target,
        state: if state == 0 { block_state::NONE } else { state },
        entity_type,
    })
}

fn player_ptr(player: Option<&Uuid>) -> *const Uuid {
    player.map_or(std::ptr::null(), std::ptr::from_ref)
}

/// An amount no provider is asked for.
fn invalid_amount(amount: f64) -> bool {
    !amount.is_finite() || amount < 0.0
}

/// A payment refused before a provider was asked.
fn refused(reason: u32) -> EconomyResult {
    EconomyResult {
        size: size_of::<EconomyResult>(),
        reason,
        balance: f64::NAN,
    }
}

impl HostCall<'_> {
    fn economy(&self) -> Result<Called<EconomySpec>> {
        let found = self.inner.contracts.economy.first(self.inner, None);
        let Called { plugin, spec, user } =
            found.ok_or_else(|| Error::not_found("no plugin provides an economy"))?;
        let spec = spec.spec;
        Ok(Called { plugin, spec, user })
    }

    fn groups(&self) -> Result<Called<GroupsSpec>> {
        self.inner
            .contracts
            .groups
            .first(self.inner, None)
            .ok_or_else(|| Error::not_found("no plugin provides groups"))
    }

    /// The value of one placeholder, `None` when nobody resolves it.
    fn placeholder(&self, namespace: &str, params: &str, player: Option<&Uuid>) -> Option<String> {
        let called = self
            .inner
            .contracts
            .placeholders
            .first(self.inner, Some(namespace))?;
        let (s, value) = text_of(|out| {
            called.call(|spec, user| {
                // SAFETY: the provider's function with its data; the arguments are valid for the
                // call.
                unsafe { (spec.resolve)(user, player_ptr(player), Str::new(params), out) }
            })
        });
        (s == status::OK).then_some(value)
    }

    /// One balance change by the provider, with the result's size and reason checked.
    fn change(
        economy: &Called<EconomySpec>,
        kind: u32,
        account: Uuid,
        other: Uuid,
        currency: &str,
        amount: f64,
    ) -> Result<EconomyResult> {
        let mut result = refused(economy_reason::FAILED);
        let s = economy.call(|spec, user| {
            // SAFETY: the provider's function with its data; the arguments are valid for the
            // call.
            unsafe {
                (spec.change)(
                    user,
                    kind,
                    account,
                    other,
                    Str::new(currency),
                    amount,
                    &raw mut result,
                )
            }
        });
        check(s, "economy")?;
        result.size = size_of::<EconomyResult>();
        if result.reason > economy_reason::FAILED {
            result.reason = economy_reason::FAILED;
        }
        Ok(result)
    }

    /// A transfer as a withdrawal and a deposit, for a provider without its own: the
    /// withdrawal is paid back when the deposit fails, so no money appears or vanishes.
    fn transfer(
        &self,
        economy: &Called<EconomySpec>,
        from: Uuid,
        to: Uuid,
        currency: &str,
        amount: f64,
    ) -> Result<EconomyResult> {
        let zero = Uuid::from_u128(0);
        let withdrawn = Self::change(
            economy,
            economy_change::WITHDRAW,
            from,
            zero,
            currency,
            amount,
        )?;
        if withdrawn.reason != economy_reason::SUCCESS {
            return Ok(withdrawn);
        }
        let deposit = Self::change(economy, economy_change::DEPOSIT, to, zero, currency, amount);
        if let Ok(deposited) = deposit
            && deposited.reason == economy_reason::SUCCESS
        {
            return Ok(withdrawn);
        }
        let refund = Self::change(
            economy,
            economy_change::DEPOSIT,
            from,
            zero,
            currency,
            amount,
        );
        let balance = match refund {
            Ok(r) if r.reason == economy_reason::SUCCESS => {
                if matches!(&deposit, Err(e) if e.code == interop_status::BUSY) {
                    return deposit;
                }
                r.balance
            }
            Err(e) if e.code == interop_status::BUSY => {
                self.refund_later(economy, from, currency, amount);
                f64::NAN
            }
            _ => {
                not_refunded(from, currency, amount);
                f64::NAN
            }
        };
        let reason = match &deposit {
            Ok(r) => r.reason,
            Err(_) => economy_reason::FAILED,
        };
        Ok(EconomyResult {
            size: size_of::<EconomyResult>(),
            reason,
            balance,
        })
    }

    /// Pays back what a transfer took when the provider cannot be asked now: this thread must not
    /// wait for it, or it waits for this thread. A background thread holds nothing anybody waits
    /// for, so its wait for the provider ends.
    fn refund_later(
        &self,
        economy: &Called<EconomySpec>,
        account: Uuid,
        currency: &str,
        amount: f64,
    ) {
        let (plugin, user) = (Arc::clone(&economy.plugin), Arc::clone(&economy.user));
        let (spec, currency) = (Shared(economy.spec), currency.to_owned());
        let refund = move || {
            let spec = spec;
            let economy = Called {
                plugin,
                spec: spec.0,
                user,
            };
            let kind = economy_change::DEPOSIT;
            let zero = Uuid::from_u128(0);
            match Self::change(&economy, kind, account, zero, &currency, amount) {
                Ok(r) if r.reason == economy_reason::SUCCESS => {}
                _ => not_refunded(account, &currency, amount),
            }
        };
        match self.inner.server() {
            Some(server) => server.spawn_background(Box::new(refund)),
            None => refund(),
        }
    }
}

/// Tells the console of money a transfer took and could not pay back.
fn not_refunded(account: Uuid, currency: &str, amount: f64) {
    log::error!(
        "The economy took {amount} {currency} from {} for a transfer whose deposit failed, and \
         refused to pay it back",
        account.to_u128()
    );
}

impl ServicesHost for HostCall<'_> {
    fn placeholder_register(&self, spec: &PlaceholderSpec) -> Result<()> {
        full::<PlaceholderSpec>(spec.size, "the placeholder spec is too small")?;
        priority(spec.priority)?;
        // SAFETY: the plugin's string is valid for the call.
        let name = unsafe { crate::api::generate::str_arg(spec.namespace) }?;
        let name =
            namespace(name).ok_or_else(|| Error::invalid("invalid placeholder namespace"))?;
        self.inner
            .contracts
            .add_placeholders(self.plugin, name, *spec);
        Ok(())
    }

    fn placeholder_unregister(&self, name: &str) -> Result<()> {
        let name =
            namespace(name).ok_or_else(|| Error::invalid("invalid placeholder namespace"))?;
        if self.inner.contracts.remove_placeholders(self.plugin, &name) {
            Ok(())
        } else {
            Err(Error::not_found("the plugin provides no such namespace"))
        }
    }

    fn placeholder_resolve(&self, player: Option<&Uuid>, text: &str, flags: u32) -> Result<String> {
        if text.len() > MAX_TEXT {
            return Err(Error::new(status::LIMIT, "the text is longer than 1 MiB"));
        }
        let (head, tail) = if flags & placeholder_flag::BRACKETS != 0 {
            ('{', '}')
        } else {
            ('%', '%')
        };
        no_wait::unless_refused(|| {
            Ok(crate::services::replace(text, head, tail, |ns, params| {
                self.placeholder(ns, params, player)
            }))
        })
    }

    fn placeholder_value(&self, name: &str, params: &str, player: Option<&Uuid>) -> Result<String> {
        let name =
            namespace(name).ok_or_else(|| Error::invalid("invalid placeholder namespace"))?;
        no_wait::unless_refused(|| {
            self.placeholder(&name, params, player)
                .ok_or_else(|| Error::not_found("nobody resolves the placeholder"))
        })
    }

    fn economy_register(&self, spec: &EconomySpec) -> Result<()> {
        full::<EconomySpec>(spec.size, "the economy spec is too small")?;
        priority(spec.priority)?;
        self.inner.contracts.add_economy(self.plugin, *spec);
        Ok(())
    }

    fn economy_unregister(&self) -> Result<()> {
        if self.inner.contracts.remove(self.plugin, contract::ECONOMY) {
            Ok(())
        } else {
            Err(Error::not_found("the plugin provides no economy"))
        }
    }

    fn economy_has_account(&self, account: Uuid) -> Result<bool> {
        let economy = self.economy()?;
        let mut has = 0;
        let s = economy.call(|spec, user| {
            // SAFETY: the provider's function with its data and an output valid for the call.
            unsafe { (spec.has_account)(user, account, &raw mut has) }
        });
        check(s, "economy")?;
        Ok(has != 0)
    }

    fn economy_create_account(&self, account: Uuid) -> Result<()> {
        let economy = self.economy()?;
        let s = economy.call(|spec, user| {
            // SAFETY: the provider's function with its data.
            unsafe { (spec.create_account)(user, account) }
        });
        check(s, "economy")
    }

    fn economy_balance(&self, account: Uuid, currency: &str) -> Result<f64> {
        let economy = self.economy()?;
        let mut balance = f64::NAN;
        let s = economy.call(|spec, user| {
            // SAFETY: the provider's function with its data; arguments valid for the call.
            unsafe { (spec.balance)(user, account, Str::new(currency), &raw mut balance) }
        });
        check(s, "economy")?;
        Ok(balance)
    }

    fn economy_change(
        &self,
        kind: u32,
        account: Uuid,
        other: Uuid,
        currency: &str,
        amount: f64,
    ) -> Result<EconomyResult> {
        if !(economy_change::DEPOSIT..=economy_change::TRANSFER).contains(&kind) {
            return Err(Error::invalid("the kind is not one of economy_change"));
        }
        let economy = self.economy()?;
        if invalid_amount(amount) {
            return Ok(refused(economy_reason::INVALID_AMOUNT));
        }
        match Self::change(&economy, kind, account, other, currency, amount) {
            Err(e) if kind == economy_change::TRANSFER && e.code == status::UNSUPPORTED => {
                self.transfer(&economy, account, other, currency, amount)
            }
            result => result,
        }
    }

    fn economy_payments_register(&self, spec: &EconomyPaymentsSpec) -> Result<()> {
        self.register_payments(spec)
    }

    fn economy_change_once(
        &self,
        economy: &str,
        payment: &EconomyPayment,
    ) -> Result<EconomyResult> {
        self.pay(economy, payment)
    }

    fn economy_payment(&self, economy: &str, id: Uuid) -> Result<u32> {
        self.payment(economy, id)
    }

    fn economy_text(&self, kind: u32, currency: &str, amount: f64) -> Result<String> {
        if !(economy_text::NAME..=economy_text::FORMAT).contains(&kind) {
            return Err(Error::invalid("the kind is not one of economy_text"));
        }
        let economy = self.economy()?;
        let (s, text) = text_of(|out| {
            economy.call(|spec, user| {
                // SAFETY: the provider's function with its data; arguments valid for the call.
                unsafe { (spec.text)(user, kind, Str::new(currency), amount, out) }
            })
        });
        check(s, "economy")?;
        Ok(text)
    }

    fn economy_digits(&self) -> Result<i32> {
        Ok(self.economy()?.spec.fractional_digits)
    }

    fn groups_register(&self, spec: &GroupsSpec) -> Result<()> {
        full::<GroupsSpec>(spec.size, "the groups spec is too small")?;
        priority(spec.priority)?;
        self.inner.contracts.add_groups(self.plugin, *spec);
        Ok(())
    }

    fn groups_unregister(&self) -> Result<()> {
        if self.inner.contracts.remove(self.plugin, contract::GROUPS) {
            Ok(())
        } else {
            Err(Error::not_found("the plugin provides no groups"))
        }
    }

    fn groups_list(
        &self,
        player: Option<&Uuid>,
        world: &str,
        out: &mut dyn FnMut(&Str),
    ) -> Result<()> {
        let groups = self.groups()?;
        let mut names: Vec<String> = Vec::new();
        let sink = ListSink::<Str> {
            size: size_of::<ListSink<Str>>(),
            state: std::ptr::from_mut(&mut names).cast(),
            push: push_name,
        };
        let s = groups.call(|spec, user| {
            // SAFETY: the provider's function with its data; arguments valid for the call.
            unsafe { (spec.list)(user, player_ptr(player), Str::new(world), &raw const sink) }
        });
        check(s, "groups")?;
        for name in &names {
            out(&Str::new(name));
        }
        Ok(())
    }

    fn groups_value(
        &self,
        player: Option<&Uuid>,
        group: &str,
        world: &str,
        kind: u32,
        key: &str,
    ) -> Result<String> {
        if !(group_value::PRIMARY_GROUP..=group_value::META).contains(&kind) {
            return Err(Error::invalid("the kind is not one of group_value"));
        }
        let groups = self.groups()?;
        let (s, text) = text_of(|out| {
            groups.call(|spec, user| {
                // SAFETY: the provider's function with its data; arguments valid for the call.
                unsafe {
                    (spec.value)(
                        user,
                        player_ptr(player),
                        Str::new(group),
                        Str::new(world),
                        kind,
                        Str::new(key),
                        out,
                    )
                }
            })
        });
        check(s, "groups")?;
        Ok(text)
    }

    fn groups_listen(&self, listener: &GroupsListener) -> Result<()> {
        full::<GroupsListener>(listener.size, "the groups listener is too small")?;
        self.inner.contracts.listen(self.plugin, *listener);
        Ok(())
    }

    fn groups_changed(&self, player: Option<&Uuid>, group: &str) -> Result<()> {
        if !self.inner.contracts.groups.has(self.plugin.local) {
            return Err(Error::new(
                status::DENIED,
                "only a groups provider reports changes",
            ));
        }
        let listeners: Vec<_> = self
            .inner
            .contracts
            .listeners
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter_map(|l| {
                Some((
                    self.inner.plugin(l.plugin)?,
                    l.spec.0,
                    std::sync::Arc::clone(&l.user),
                ))
            })
            .collect();
        for (plugin, spec, user) in listeners {
            plugin.call_provider(|| {
                // SAFETY: the listener's function with its data; arguments valid for the call.
                unsafe { (spec.changed)(user.ptr(), player_ptr(player), Str::new(group)) };
                status::OK
            });
        }
        Ok(())
    }

    fn protection_register(&self, spec: &ProtectionSpec) -> Result<()> {
        full::<ProtectionSpec>(spec.size, "the protection spec is too small")?;
        priority(spec.priority)?;
        self.inner.contracts.add_protection(self.plugin, *spec);
        Ok(())
    }

    fn protection_unregister(&self) -> Result<()> {
        if self
            .inner
            .contracts
            .remove(self.plugin, contract::PROTECTION)
        {
            Ok(())
        } else {
            Err(Error::not_found("the plugin provides no protection"))
        }
    }

    fn may(&self, query: &ProtectionQuery) -> Result<bool> {
        let query = full_query(query)?;
        if !(protection_action::PLACE..=protection_action::ENTER).contains(&query.action) {
            return Err(Error::invalid("the action is not one of protection_action"));
        }
        let providers = &self.inner.contracts.protection;
        no_wait::unless_refused(|| {
            for provider in providers.ordered_with(self.inner, None, |p| p.spec) {
                let mut answer = protection_answer::ABSTAIN;
                let s = provider.call(|spec, user| {
                    // SAFETY: the provider's function with its data; arguments valid for the
                    // call.
                    unsafe { (spec.check)(user, &raw const query, &raw mut answer) }
                });
                match (s, answer) {
                    (status::OK, protection_answer::ABSTAIN) => {}
                    (status::OK, protection_answer::ALLOW) => return Ok(true),
                    _ => return Ok(false),
                }
            }
            Ok(true)
        })
    }

    fn protection_area_register(&self, spec: &ProtectionAreaSpec) -> Result<()> {
        full::<ProtectionAreaSpec>(spec.size, "the protection area spec is too small")?;
        if self.inner.contracts.add_protection_area(self.plugin, *spec) {
            Ok(())
        } else {
            Err(Error::new(
                status::DENIED,
                "only a protection provider answers for areas",
            ))
        }
    }

    fn may_area(&self, query: &ProtectionAreaQuery, denied: &mut [u64]) -> Result<u32> {
        full::<ProtectionAreaQuery>(query.size, "the protection area query is too small")?;
        let providers = self.inner.contracts.protection.ordered(self.inner, None);
        no_wait::unless_refused(|| area::may_area(&providers, query, denied))
    }

    fn providers(&self, which: u32, out: &mut dyn FnMut(&ServiceProvider)) -> Result<()> {
        let services = &self.inner.contracts;
        let entries = match which {
            contract::PLACEHOLDERS => services.placeholders.entries(),
            contract::ECONOMY => services.economy.entries(),
            contract::GROUPS => services.groups.entries(),
            contract::PROTECTION => services.protection.entries(),
            contract::AUDIO => services.audio.entries(),
            _ => return Err(Error::invalid("the contract is not one of contract")),
        };
        for (plugin, priority, name) in entries {
            let Some(plugin) = self.inner.plugin(plugin) else {
                continue;
            };
            out(&ServiceProvider {
                size: size_of::<ServiceProvider>(),
                contract: which,
                priority,
                plugin: Str::new(plugin.id()),
                name: Str::new(&name),
            });
        }
        Ok(())
    }
}

/// Largest number of groups taken from one provider call.
const MAX_GROUPS: usize = 10_000;

unsafe extern "C" fn push_name(state: *mut std::ffi::c_void, name: *const Str) {
    let _ = std::panic::catch_unwind(|| {
        // SAFETY: the host passes its own `Vec<String>` as state for the call.
        let Some(out) = (unsafe { state.cast::<Vec<String>>().as_mut() }) else {
            return;
        };
        // SAFETY: the plugin passes a string record valid for the call, or null; its string
        // is valid for the call.
        if let Some(s) = unsafe { name.as_ref() }.and_then(|n| unsafe { n.to_str() })
            && out.len() < MAX_GROUPS
        {
            out.push(s.to_owned());
        }
    });
}

#[cfg(test)]
mod tests;
