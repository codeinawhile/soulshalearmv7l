//! Functions plugins offer each other, whatever they are built on: native, WebAssembly or a Paper
//! plugin on the Open Bukkit Layer. The same source works as a native and as a WebAssembly plugin.
//!
//! A plugin **offers** functions under its own id ([`Load::offer`](crate::Load::offer)). Each one is
//! **open** or **restricted**; there is no way to add one without saying which. Others call them
//! through [`PluginApi`], at once or with a later answer, and send [`Data`].
//!
//! ```no_run
//! use soulshale_plugin::calls::PluginApi;
//! use soulshale_plugin::{data, prelude::*};
//!
//! struct Shop {
//!     diamond: f64,
//! }
//!
//! impl Plugin for Shop {
//!     fn load(load: &mut Load<Self>) -> Result<Self> {
//!         load.offer("shop", (1, 0))
//!             // Everyone may know the price.
//!             .open("price", |shop, _ctx, call| {
//!                 let item: String = call.get("item")?;
//!                 Ok(data!({ "price": (item == "diamond").then_some(shop.diamond) }))
//!             })
//!             // This changes the shop: a WebAssembly plugin needs the server owner's approval.
//!             .restricted("set_price", |shop, _ctx, call| {
//!                 shop.diamond = call.get("price")?;
//!                 Ok(data!({}))
//!             })
//!             .register()?;
//!         Ok(Shop { diamond: 12.5 })
//!     }
//! }
//!
//! // In another plugin:
//! fn price(ctx: &Ctx<'_>) -> Result<Option<f64>> {
//!     static SHOP: PluginApi = PluginApi::new("shop", (1, 0));
//!     SHOP.call(ctx, "price", data!({ "item": "diamond" }))?.get("price")
//! }
//! ```
//!
//! # Open or restricted
//!
//! - **Open**: every plugin may call it. For what gives a caller no power: reading what everyone may
//!   know, or doing what the caller could do itself. *Asking for a price.*
//! - **Restricted**: for everything else. *Giving money, changing a price, running a command,
//!   telling where a player lives.* A WebAssembly plugin can call it only after the server's owner
//!   ran `/wasm grant <plugin> plugins.call.<your id>`, or for one API
//!   `plugins.call.<your id>:<name>`. Native and Paper plugins have no sandbox and can always call
//!   it.
//!
//! Not sure? Take restricted: opening a function later breaks nobody.
//!
//! # When a call fails
//!
//! | [`ErrorCode`] | Did the function run? | What to do |
//! |---|---|---|
//! | [`Busy`](ErrorCode::Busy) | No | Use [`PluginApi::call_later`], or try again in a later tick |
//! | [`Denied`](ErrorCode::Denied) | No | The server's owner has to allow it; the console names the command |
//! | [`NotFound`](ErrorCode::NotFound), [`Disabled`](ErrorCode::Disabled) | No | The other plugin is not there |
//! | [`Limit`](ErrorCode::Limit), [`InvalidArgument`](ErrorCode::InvalidArgument), [`WrongPhase`](ErrorCode::WrongPhase) | No | Change the call |
//! | [`Unclear`](ErrorCode::Unclear) | **Maybe** | **Do not call again**: it could happen twice. Ask the other plugin what happened |
//! | [`Other`](ErrorCode::Other) | Yes | The function answered an error; its text says why |
//!
//! `Busy` is also what a WebAssembly plugin answers while it is in a call: when it calls you and you
//! call it back, it is still busy with the first call. That is intended, and no flag of the
//! function changes it. Take [`PluginApi::call_later`] for the way back, or let the caller send
//! along what you need.
//!
//! The SDK and the server never repeat a call. For money, send a number of your own with each
//! order, which the other plugin remembers: then you can ask what became of it.
//!
//! A refusal that belongs to the matter ("not enough money") is no error: put it in the answer.
//!
//! # AI agents
//!
//! [`tools`] offers functions so that an AI agent on the server understands them.

mod cbor;
mod data;
mod offer;
pub mod tools;

use std::borrow::Cow;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, PoisonError};

use soulshale_abi::interop::{
    CallReply, CallRequest, NoWaitCall, ReplySpec, call_flag, function_access, plugin_kind,
};
use soulshale_abi::{self as abi, Bytes, Status, status};

pub use data::{Data, FromData};
pub use offer::{Answer, ApiHandle, ApiOffer, Call};

use crate::ctx::{Ctx, Owner};
use crate::entry::{Handover, Mode, drop_box, guard, is_plugin, report};
use crate::error::{Error, ErrorCode, Result};
use crate::event::Event as _;
use crate::load::{Load, Subscription};
use crate::raw;
use crate::text::str;

/// What kind of plugin another one is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum PluginKind {
    /// A native plugin.
    Native,
    /// A plugin in a sandbox (WebAssembly).
    Sandboxed,
    /// A plugin another plugin hosts, such as a Paper plugin.
    Hosted,
}

impl PluginKind {
    pub(crate) fn from_raw(kind: u32) -> PluginKind {
        match kind {
            plugin_kind::SANDBOXED => PluginKind::Sandboxed,
            plugin_kind::HOSTED => PluginKind::Hosted,
            _ => PluginKind::Native,
        }
    }
}

/// Runs `f` on this thread, and nothing in it waits for a plugin that is at work on another thread:
/// calls of other plugins, published events, permission checks and the
/// [services](crate::services) (economy, groups, placeholders, protection, audio) end with
/// [`ErrorCode::Busy`] instead, and the other plugin did nothing. For a thread that a callback of
/// yours waits for (`join`, a channel), like [`PluginApi::try_call_from_thread`]. Commands `f` runs and
/// handlers of the game's events still wait.
///
/// ```no_run
/// use soulshale_plugin::services::Economy;
/// use soulshale_plugin::{ErrorCode, Result, Uuid, calls};
///
/// fn pay(player: Uuid) -> Result<bool> {
///     match calls::no_wait(|| Economy::withdraw(player, "", 5.0))? {
///         Ok(outcome) => Ok(outcome.refused.is_none()),
///         // Nothing was paid: try again in a later tick.
///         Err(e) if e.code() == ErrorCode::Busy => Ok(false),
///         Err(e) => Err(e),
///     }
/// }
/// ```
///
/// # Errors
/// [`ErrorCode::Unsupported`] on a server before `soulshale.interop` 1.2: `f` did not run.
pub fn no_wait<R>(f: impl FnOnce() -> R) -> Result<R> {
    struct Run<F, R> {
        f: Option<F>,
        result: Option<std::thread::Result<R>>,
    }
    unsafe extern "C" fn run<F: FnOnce() -> R, R>(user: *mut c_void) {
        // SAFETY: the record of the call below, which this call has for itself.
        let call = unsafe { &mut *user.cast::<Run<F, R>>() };
        if let Some(f) = call.f.take() {
            call.result = Some(std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)));
        }
    }
    fn runner<F: FnOnce() -> R, R>(_: &Run<F, R>) -> abi::interop::NoWaitFn {
        run::<F, R>
    }
    let mut call = Run {
        f: Some(f),
        result: None,
    };
    let spec = NoWaitCall {
        size: abi::size_of::<NoWaitCall>(),
        run: runner(&call),
        user: (&raw mut call).cast(),
    };
    // SAFETY: the function matches `user`, which outlives the call.
    unsafe { raw::interop::no_wait(&spec) }?;
    match call.result {
        Some(Ok(result)) => Ok(result),
        Some(Err(panic)) => std::panic::resume_unwind(panic),
        None => Err(Error::msg("the server did not run the call")),
    }
}

/// Whether another thread may be waiting for this one: it is in [`no_wait`] or in a function called
/// with [`PluginApi::try_call_from_thread`]. A provider of a [service](crate::services) that would
/// wait for a task, a world or another thread asks this first, and answers [`ErrorCode::Busy`]
/// before it did anything. `false` on a server before `soulshale.interop` 1.2.
pub fn must_not_wait() -> bool {
    raw::interop::must_not_wait().unwrap_or(false)
}

/// The functions another plugin offers under a name, to call them. Making one asks nothing: the
/// functions are found at their first call, and again when the other plugin was reloaded. Call them
/// from `enable` on.
#[derive(Debug)]
pub struct PluginApi {
    name: Cow<'static, str>,
    version: (u32, u32),
    /// The numbers of the functions found so far.
    found: Mutex<Option<HashMap<String, u64>>>,
}

impl PluginApi {
    /// The functions offered as `name` (`shop`, `shop:orders`), in this major version and at least
    /// this minor one.
    pub const fn new(name: &'static str, version: (u32, u32)) -> PluginApi {
        PluginApi {
            name: Cow::Borrowed(name),
            version,
            found: Mutex::new(None),
        }
    }

    /// [`PluginApi::new`] with a name the plugin learns while it runs, for example from [`apis`]
    /// or [`PluginApiAdded`](crate::event::PluginApiAdded).
    pub fn named(name: impl Into<Cow<'static, str>>, version: (u32, u32)) -> PluginApi {
        PluginApi {
            name: name.into(),
            version,
            found: Mutex::new(None),
        }
    }

    /// Whether the other plugin is there and has the function.
    pub fn has(&self, function: &str) -> bool {
        self.find(function).is_ok()
    }

    /// Calls a function now, on this thread, and gives its answer. It may touch what `ctx` owns: the
    /// world your handler is in.
    ///
    /// # Errors
    /// See [the table](self#when-a-call-fails). Do not call again after
    /// [`ErrorCode::Unclear`].
    pub fn call(&self, ctx: &Ctx<'_>, function: &str, request: impl Into<Data>) -> Result<Data> {
        self.call_with(ctx, function, &request.into(), 0)
    }

    fn call_with(&self, ctx: &Ctx<'_>, function: &str, request: &Data, flags: u32) -> Result<Data> {
        let request = request.encode()?;
        let answer = self.with_number(function, |number| {
            let request = record(number, &request, flags);
            // SAFETY: the bytes of the request outlive the call.
            unsafe { raw::interop::call(ctx, &request) }
        })?;
        read_answer(&answer)
    }

    /// [`PluginApi::call`] outside every callback, on a thread of the plugin's own: the function
    /// may touch no world. A WebAssembly plugin has no such threads.
    ///
    /// # Errors
    /// As [`PluginApi::call`].
    pub fn call_from_thread(&self, function: &str, request: impl Into<Data>) -> Result<Data> {
        self.call(&Ctx::new(std::ptr::null_mut()), function, request)
    }

    /// [`PluginApi::call_from_thread`] that never waits: when a plugin it needs is at work on
    /// another thread, it ends with [`ErrorCode::Busy`] and the function did not run. For a thread
    /// that a callback of yours waits for (`join`, a channel): the callback may be the very work the
    /// function would wait for, and both would wait forever.
    ///
    /// # Errors
    /// As [`PluginApi::call`]; [`ErrorCode::Unsupported`] on a server before `soulshale.interop` 1.1.
    pub fn try_call_from_thread(&self, function: &str, request: impl Into<Data>) -> Result<Data> {
        let ctx = Ctx::new(std::ptr::null_mut());
        self.call_with(&ctx, function, &request.into(), call_flag::NO_WAIT)
    }

    /// Calls a function as a task of its plugin and hands the answer to `reply` on `owner`. Nobody
    /// waits, and the function may take its time (a database). `reply` runs exactly once, after 30
    /// seconds at the latest, unless this plugin goes away. In a WebAssembly plugin with
    /// `threading = "per-owner"`, `owner` must be the one of the running callback, as for every
    /// task.
    ///
    /// # Errors
    /// See [the table](self#when-a-call-fails). After an error here `reply` does not run.
    pub fn call_later(
        &self,
        owner: Owner,
        function: &str,
        request: impl Into<Data>,
        reply: impl FnOnce(&Ctx<'_>, Result<Data>) -> Result<()> + Send + 'static,
    ) -> Result<()> {
        let request = request.into().encode()?;
        let reply: Reply = Mutex::new(Some(Box::new(reply)));
        let user = Handover::new(reply);
        let spec = ReplySpec {
            size: abi::size_of::<ReplySpec>(),
            owner: owner.to_raw(),
            run: run_reply,
            drop: Some(drop_box::<Reply>),
            user: user.user(),
        };
        let called = self.with_number(function, |number| {
            let request = record(number, &request, 0);
            // SAFETY: the bytes of the request outlive the call; the functions match `user`, which
            // stays valid until the host drops it. A refused call keeps neither, so the second try
            // of `with_number` may pass them again.
            unsafe { raw::interop::call_later(&request, &spec) }
        });
        user.settle(called).map(drop)
    }

    /// Runs `call` with the number of a function. A number of an API that went away answers
    /// `NOT_FOUND`: then the function is looked for anew and called if it has another number now.
    /// With the same number the answer came from the function itself, which must not run twice.
    fn with_number<R>(&self, function: &str, call: impl Fn(u64) -> Result<R>) -> Result<R> {
        let number = self.number(function)?;
        match call(number) {
            Err(e) if e.code() == ErrorCode::NotFound => {
                let again = self.find(function)?;
                if again == number { Err(e) } else { call(again) }
            }
            other => other,
        }
    }

    fn number(&self, function: &str) -> Result<u64> {
        let found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let known = found.as_ref().and_then(|f| f.get(function).copied());
        drop(found);
        known.map_or_else(|| self.find(function), Ok)
    }

    fn find(&self, function: &str) -> Result<u64> {
        let (major, minor) = self.version;
        let number = raw::interop::find(&self.name, major, minor, function)?;
        let mut found = self.found.lock().unwrap_or_else(PoisonError::into_inner);
        let found = found.get_or_insert_default();
        found.insert(function.to_owned(), number);
        Ok(number)
    }
}

fn record(function: u64, request: &[u8], flags: u32) -> CallRequest {
    CallRequest {
        size: abi::size_of::<CallRequest>(),
        identity: 0,
        function,
        data: Bytes::new(request),
        flags,
    }
}

/// The answer of a function that ran.
fn read_answer(bytes: &[u8]) -> Result<Data> {
    Data::decode(bytes).map_err(|e| {
        let why = e.message().unwrap_or_default();
        Error::new(
            ErrorCode::Unclear,
            format!("the function ran, but its answer is lost: {why}"),
        )
    })
}

type Reply = Mutex<Option<Box<dyn FnOnce(&Ctx<'_>, Result<Data>) -> Result<()> + Send>>>;

unsafe extern "C" fn run_reply(
    user: *mut c_void,
    ctx: abi::Ctx,
    reply: *const CallReply,
) -> Status {
    guard(|| {
        // SAFETY: `user` is the box of `call_later`, alive until the host drops it; the record is
        // valid for the call.
        let (take, reply) = unsafe { (user.cast::<Reply>().as_ref(), reply.as_ref()) };
        let (Some(take), Some(reply)) = (take, reply) else {
            return status::INVALID_ARGUMENT;
        };
        let answer = if reply.status == status::OK {
            // SAFETY: the record's bytes are valid for the call.
            read_answer(unsafe { reply.data.as_slice() })
        } else {
            // SAFETY: as above.
            let text = unsafe { str(reply.error) };
            Err(Error::new(ErrorCode::from_status(reply.status), text))
        };
        let f = take.lock().unwrap_or_else(PoisonError::into_inner).take();
        let ctx = Ctx::new(ctx);
        report("a reply", f.map(|f| f(&ctx, answer)))
    })
}

/// Functions a plugin offers under a name ([`apis`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ApiInfo {
    /// The name.
    pub name: String,
    /// The major and the minor version.
    pub version: (u32, u32),
    /// The id of the plugin that offers them.
    pub plugin: String,
    /// What kind of plugin that is.
    pub kind: PluginKind,
    /// The functions.
    pub functions: Vec<FunctionInfo>,
}

/// A function of an [`ApiInfo`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FunctionInfo {
    /// Its name.
    pub name: String,
    /// Whether it is open; else restricted.
    pub open: bool,
}

/// What the plugins of this server offer each other now, by name and version. The events
/// [`PluginApiAdded`](crate::event::PluginApiAdded) and
/// [`PluginApiRemoved`](crate::event::PluginApiRemoved) tell of changes.
///
/// # Errors
/// [`ErrorCode::Unsupported`] on a server without `soulshale.interop`.
pub fn apis() -> Result<Vec<ApiInfo>> {
    let mut out = Vec::new();
    raw::interop::apis(&mut |api| {
        // SAFETY: the host's record and its strings are valid during the push.
        let (name, plugin) = unsafe { (str(api.name), str(api.plugin)) };
        // SAFETY: as above.
        let functions = unsafe { raw::records(api.functions) }
            .map(|f| FunctionInfo {
                // SAFETY: as above.
                name: unsafe { str(f.name) }.to_owned(),
                open: f.access == function_access::OPEN,
            })
            .collect();
        out.push(ApiInfo {
            name: name.to_owned(),
            version: (api.major, api.minor),
            plugin: plugin.to_owned(),
            kind: PluginKind::from_raw(api.kind),
            functions,
        });
    })?;
    Ok(out)
}

/// An event another plugin published ([`Ctx::publish`](crate::Ctx::publish)).
#[derive(Debug)]
pub struct PluginEvent<'e, 'a> {
    event: &'e mut crate::event::CustomEvent<'a>,
    data: Data,
}

impl PluginEvent<'_, '_> {
    /// What it says: `event.get::<String>("item")?` ([`Data::get`]).
    ///
    /// # Errors
    /// [`ErrorCode::InvalidArgument`] when the field is missing or has another type.
    pub fn get<T: FromData>(&self, field: &str) -> Result<T> {
        self.data.get(field)
    }

    /// Everything it says.
    pub fn data(&self) -> &Data {
        &self.data
    }

    /// Whether a handler cancelled it.
    pub fn is_cancelled(&self) -> bool {
        self.event.is_cancelled()
    }

    /// Cancels it: the plugin that published it learns that and decides what it means.
    pub fn cancel(&mut self) {
        self.event.cancel();
    }
}

impl Ctx<'_> {
    /// Publishes an event of this plugin to every plugin that listens with
    /// [`Load::on_plugin_event`]: `ctx.publish("shop:sold", data!({ "item": "diamond" }))`. The
    /// name is this plugin's id, `:` and a name of yours. Gives whether a handler cancelled it.
    ///
    /// # Errors
    /// [`ErrorCode::Denied`] for a name that does not begin with the plugin's id,
    /// [`ErrorCode::Limit`] for more than 1 MiB.
    pub fn publish(&self, name: &str, data: impl Into<Data>) -> Result<bool> {
        self.publish_raw(name, &data.into().encode()?)
    }

    /// Listens to an event another plugin publishes while the plugin runs, for one it finds then,
    /// with [`calls::apis`](crate::calls::apis) or
    /// [`PluginApiAdded`](crate::event::PluginApiAdded). The same rules as for
    /// [`Load::on_plugin_event`] hold. Works in every callback of the enabled plugin, also in
    /// `enable` and in the handler of such an event. The types are those of the plugin:
    ///
    /// ```no_run
    /// # use soulshale_plugin::prelude::*;
    /// # use soulshale_plugin::{Serialized, Subscription};
    /// # struct P { sold: u32, heard: Option<Subscription> }
    /// # impl Plugin for P { fn load(_: &mut Load<Self>) -> Result<Self> { Err(Error::msg("")) } }
    /// # impl P { fn listen(&mut self, ctx: &Ctx<'_>) -> Result<()> {
    /// let heard = ctx.on_plugin_event::<Self, Serialized, _>("shop:sold", |me, _ctx, e| {
    ///     me.sold += e.get::<u32>("count")?;
    ///     Ok(())
    /// })?;
    /// self.heard = Some(heard);
    /// # Ok(()) } }
    /// ```
    ///
    /// In a [`ConcurrentPlugin`](crate::ConcurrentPlugin) the second type is
    /// [`Concurrent`](crate::Concurrent).
    ///
    /// The handler stays until [`Subscription::cancel`] or until this plugin is turned off or
    /// reloaded, also when the [`Subscription`] is dropped: keep it to end the handler, and
    /// subscribe once, since every call adds a handler. The other plugin may come, go and be
    /// reloaded meanwhile.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidArgument`] for other types than the plugin's,
    /// [`ErrorCode::WrongPhase`] when the plugin is not enabled, else what the server answers to
    /// the subscription.
    pub fn on_plugin_event<P, M, F>(&self, name: &str, handler: F) -> Result<Subscription>
    where
        P: Send + 'static,
        M: Mode<P>,
        F: Fn(M::This<'_>, &Ctx<'_>, &mut PluginEvent<'_, '_>) -> Result<()>
            + Send
            + Sync
            + 'static,
    {
        if !is_plugin::<P, M>() {
            return Err(Error::new(
                ErrorCode::InvalidArgument,
                "the handler is not one of this plugin's type: `on_plugin_event::<Self, \
                 Serialized, _>(..)`, in a concurrent plugin `<Self, Concurrent, _>`",
            ));
        }
        Load::<P, M>::new().on_plugin_event(name, handler)
    }

    /// [`Ctx::publish`] with bytes in a format of your own. Plugins listen to it with
    /// [`Load::on_custom`] and [`On::genuine`](crate::On::genuine), and nobody else can fire it for
    /// them: `load.on_custom("shop:sold")?.genuine().handle(|me, _ctx, e| me.read(e.data()))`.
    ///
    /// # Errors
    /// As [`Ctx::publish`].
    pub fn publish_raw(&self, name: &str, data: &[u8]) -> Result<bool> {
        let kind = raw::events::kind_of(name)?;
        raw::events::publish(self, 0, kind, data)
    }
}

impl<P: Send + 'static, M: Mode<P>> Load<P, M> {
    /// Listens to an event another plugin publishes ([`Ctx::publish`]):
    /// `load.on_plugin_event("shop:sold", |me, _ctx, e| me.count(e.get("item")?))`. Only events the
    /// plugin named before the `:` really published arrive, and none that a call of this plugin
    /// caused: its handler is still running then, and the answer of the call says what happened.
    /// [`Ctx::on_plugin_event`] does it later, for a plugin that is found while the server runs.
    ///
    /// # Errors
    /// What the server answers to the subscription.
    pub fn on_plugin_event<F>(&mut self, name: &str, handler: F) -> Result<Subscription>
    where
        F: Fn(M::This<'_>, &Ctx<'_>, &mut PluginEvent<'_, '_>) -> Result<()>
            + Send
            + Sync
            + 'static,
    {
        self.on_custom(name)?
            .genuine()
            .handle(move |this, ctx, event| {
                let data = Data::decode(event.data())?;
                handler(this, ctx, &mut PluginEvent { event, data })
            })
    }
}
