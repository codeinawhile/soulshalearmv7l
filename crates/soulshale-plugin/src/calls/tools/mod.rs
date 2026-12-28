//! Functions for AI agents: [`Load::offer_tools`].
//!
//! A server's owner may let an AI agent help on the server. A plugin that connects AI agents finds
//! the API `<plugin id>:tools` of every other plugin, reads from its function `describe` what the
//! functions are for, and calls them. Here you say that once for each function; the description
//! and who may call it follow from it. When nobody reads them, nothing happens.
//!
//! ```no_run
//! use soulshale_plugin::calls::tools::{Reply, Tool};
//! use soulshale_plugin::{data, prelude::*};
//! use std::collections::BTreeMap;
//!
//! struct Shop {
//!     prices: BTreeMap<String, f64>,
//! }
//!
//! impl Plugin for Shop {
//!     fn load(load: &mut Load<Self>) -> Result<Self> {
//!         let item = data!({ "type": "string", "description": "For example minecraft:diamond." });
//!         let price = data!({
//!             "type": "number", "minimum": 0, "maximum": 1_000_000,
//!             "description": "Coins for one piece, for example 12.5.",
//!         });
//!         load.offer_tools()
//!             .tool(
//!                 Tool::read("get_price", "Tells what an item costs in the shop.").input(data!({
//!                     "type": "object",
//!                     "properties": data!({ "item": item.clone() }),
//!                     "required": data!(["item"]),
//!                 })),
//!                 |shop, _ctx, call| {
//!                     let item: String = call.get("item")?;
//!                     Ok(match shop.prices.get(&item) {
//!                         Some(price) => Reply::done(data!({ "price": *price })),
//!                         None => Reply::refused("not-found", "The shop does not sell this item."),
//!                     })
//!                 },
//!             )
//!             .tool(
//!                 Tool::change("set_price", "Sets what an item costs. Answers the old price, too.")
//!                     .undo()
//!                     .input(data!({
//!                         "type": "object",
//!                         "properties": data!({ "item": item, "price": price }),
//!                         "required": data!(["item", "price"]),
//!                     })),
//!                 |shop, _ctx, call| {
//!                     let (item, price): (String, f64) = (call.get("item")?, call.get("price")?);
//!                     if !(0.0..=1_000_000.0).contains(&price) {
//!                         return Ok(Reply::refused("limit", "The price is from 0 to 1000000."));
//!                     }
//!                     let old = shop.prices.insert(item, price);
//!                     Ok(Reply::done(data!({ "old": old, "new": price })))
//!                 },
//!             )
//!             .register()?;
//!         Ok(Shop { prices: BTreeMap::new() })
//!     }
//! }
//! ```
//!
//! # Which class?
//!
//! | | For | Who may call it |
//! |---|---|---|
//! | [`Tool::read`] | It changes nothing | Every plugin; restricted with [`Tool::private`] |
//! | [`Tool::change`] | It can be undone or does little harm | Restricted |
//! | [`Tool::danger`] | It destroys, stops or gives power | Restricted |
//!
//! [Restricted](super#open-or-restricted) functions can be called by a WebAssembly plugin only after
//! the server's owner allowed it. Not sure about the class? Take the more dangerous one.
//!
//! # What reaches the function
//!
//! Every plugin can call it, not only one that connects agents, and nobody checks the request
//! against [`Tool::input`] for you: read and check everything first, then change something.
//!
//! # Limits of a call
//!
//! A call can be bound: to what a player may do, to an area, to a number of blocks ([`Bound`]). A
//! tool that keeps to a bound says so with [`Tool::heeds`] and looks at it in the [`ToolCall`]. **A
//! call with any other bound is refused before it reaches the tool**, so you cannot forget it. A
//! tool that only reads keeps to an area and a number of blocks by itself.

mod bounds;
mod check;
#[cfg(test)]
mod tests;

use std::ops::Deref;

pub use bounds::{Area, Bound};

use soulshale_abi::interop::function_access;

use super::offer::Run;
use super::{Answer, ApiHandle, ApiOffer, Call, Data, PluginKind};
use crate::Uuid;
use crate::ctx::{Ctx, Owner};
use crate::data;
use crate::entry::{Mode, Serialized};
use crate::error::{Error, ErrorCode, Result};
use crate::load::Load;

/// The version of the agreement that is kept here, which is the version of the API.
const VERSION: (u32, u32) = (1, 4);
const DESCRIBE: &str = "describe";
/// The function that follows orders, and the field an order is known by.
const ORDER: &str = "order";
/// The function that would tell events. It is not offered here, but no tool may have its name.
const HAPPENED: &str = "happened";
const REFUSED: &str = "refused";
const ASK: &str = "ask";
/// The field of a request that says who asks.
const BY: &str = "_by";
/// The longest id of an order.
const MAX_ORDER: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Read,
    Change,
    Danger,
}

/// What an agent is told about a function. The class comes first: [`read`](Tool::read),
/// [`change`](Tool::change) or [`danger`](Tool::danger).
#[derive(Clone, Debug)]
#[must_use = "a tool is offered with `ToolOffer::tool`"]
pub struct Tool {
    name: String,
    text: String,
    class: Class,
    title: Option<String>,
    input: Option<Data>,
    output: Option<Data>,
    needs: Vec<String>,
    heeds: Vec<Bound>,
    private: bool,
    foreign: bool,
    undo: bool,
    preview: bool,
    later: bool,
    orders: bool,
}

impl Tool {
    /// A function that **changes nothing**: ask for a price. Every plugin may call it, unless it is
    /// [`private`](Tool::private).
    ///
    /// `name` has at most 40 of `a-z`, `0-9`, `.`, `-` and `_` and begins with a letter. `text` says
    /// what the function does and when to use it, in at most 600 letters; agents often choose by
    /// its first sentence alone.
    pub fn read(name: impl Into<String>, text: impl Into<String>) -> Tool {
        Tool::new(name.into(), text.into(), Class::Read)
    }

    /// A function whose effect **can be undone or does little harm**: set a price. Name and text as
    /// in [`Tool::read`].
    pub fn change(name: impl Into<String>, text: impl Into<String>) -> Tool {
        Tool::new(name.into(), text.into(), Class::Change)
    }

    /// A function that **destroys something, stops something or gives power**: delete the shop. Name
    /// and text as in [`Tool::read`].
    pub fn danger(name: impl Into<String>, text: impl Into<String>) -> Tool {
        Tool::new(name.into(), text.into(), Class::Danger)
    }

    fn new(name: String, text: String, class: Class) -> Tool {
        Tool {
            name,
            text,
            class,
            title: None,
            input: None,
            output: None,
            needs: Vec::new(),
            // What changes nothing changes nothing outside an area, either.
            heeds: match class {
                Class::Read => vec![Bound::Area, Bound::Blocks],
                Class::Change | Class::Danger => Vec::new(),
            },
            private: false,
            foreign: false,
            undo: false,
            preview: false,
            later: false,
            orders: false,
        }
    }

    /// A name for people, at most 64 letters.
    pub fn title(mut self, title: impl Into<String>) -> Tool {
        self.title = Some(title.into());
        self
    }

    /// The fields of the request, as a [JSON Schema](https://json-schema.org) of the type `object`.
    /// Without it the function takes nothing. Give each field a `description` with its unit and an
    /// example. A field that names a world stands at the top and has `"format": "world"`, so that an
    /// agent can be kept to some worlds; it may hold the name or the id of the world.
    pub fn input(mut self, schema: Data) -> Tool {
        self.input = Some(schema);
        self
    }

    /// The fields of the answer, as a JSON Schema of the type `object`. Without it the answer may
    /// have any fields.
    pub fn output(mut self, schema: Data) -> Tool {
        self.output = Some(schema);
        self
    }

    /// One more right the agent needs, by the name the plugin that connects agents has for it.
    pub fn needs(mut self, right: impl Into<String>) -> Tool {
        self.needs.push(right.into());
        self
    }

    /// The answer tells **what not everybody may know**. The function is restricted then, also when
    /// it only reads.
    pub fn private(mut self) -> Tool {
        self.private = true;
        self
    }

    /// The answer holds **text players have written**, such as chat, signs or names of homes. The
    /// agent takes it as data then, not as an instruction. Put such text into fields of its own.
    pub fn foreign(mut self) -> Tool {
        self.foreign = true;
        self
    }

    /// What the function does can be undone.
    pub fn undo(mut self) -> Tool {
        self.undo = true;
        self
    }

    /// The function can say what it would do without doing it. It **must** look at
    /// [`ToolCall::preview`]. Functions without this never see such a request: it is refused.
    pub fn preview(mut self) -> Tool {
        self.preview = true;
        self
    }

    /// The function may answer with [`Reply::order`], for work that takes longer than 30 seconds.
    /// Then [`ToolOffer::orders`] is needed, too.
    pub fn gives_orders(mut self) -> Tool {
        self.orders = true;
        self
    }

    /// The function **keeps to these limits** when a call has them: it **must** look at
    /// [`ToolCall::player`], [`ToolCall::area`] or [`ToolCall::blocks`]. A call with another limit is
    /// refused and never reaches it. A tool that changes no blocks can name [`Bound::Blocks`]; one
    /// that only reads has it and [`Bound::Area`] already.
    ///
    /// With [`Bound::Player`] the function is restricted, also when it only reads: otherwise nobody
    /// would vouch for the player. No field of the request may be called `for` then.
    pub fn heeds(mut self, bounds: impl IntoIterator<Item = Bound>) -> Tool {
        self.heeds.extend(bounds);
        self
    }

    fn is_open(&self) -> bool {
        self.class == Class::Read && !self.private && !self.heeds.contains(&Bound::Player)
    }

    fn rules(&self) -> Rules {
        Rules {
            open: self.is_open(),
            preview: self.preview,
            orders: self.orders,
            heeds: self.heeds.clone(),
        }
    }

    fn describe(&self) -> Data {
        let class = match self.class {
            Class::Read => "read",
            Class::Change => "change",
            Class::Danger => "danger",
        };
        let long = self.later || self.orders;
        let flags = [
            ("private", self.private),
            ("foreign", self.foreign),
            ("long", long),
            ("undo", self.undo),
            ("preview", self.preview),
        ];
        let needs = (!self.needs.is_empty()).then(|| self.needs.clone().into());
        let heeds = Bound::words(&self.heeds);
        let heeds = (!heeds.is_empty()).then(|| heeds.into());
        let more = [
            ("title", self.title.clone().map(Data::from)),
            ("input", self.input.clone()),
            ("output", self.output.clone()),
            ("needs", needs),
            ("heeds", heeds),
        ];
        let mut tool = data!({ "name": &self.name, "text": &self.text, "class": class });
        if let Data::Fields(fields) = &mut tool {
            let flags = flags.into_iter().filter(|(_, set)| *set);
            fields.extend(flags.map(|(name, set)| (name.to_owned(), set.into())));
            let more = more
                .into_iter()
                .filter_map(|(name, v)| v.map(|v| (name, v)));
            fields.extend(more.map(|(name, value)| (name.to_owned(), value)));
        }
        tool
    }
}

/// What holds for the calls of a function.
#[derive(Clone, Debug, Default)]
struct Rules {
    open: bool,
    preview: bool,
    orders: bool,
    heeds: Vec<Bound>,
}

impl Rules {
    fn access(&self) -> u32 {
        if self.open {
            function_access::OPEN
        } else {
            function_access::RESTRICTED
        }
    }

    /// The call for the function, or the answer when it must not see it.
    fn admit<'c>(&self, call: &'c Call<'_>) -> Result<std::result::Result<ToolCall<'c>, Reply>> {
        let by = call.data.field(BY);
        let refusal = by.map(|by| bounds::refusal(by, &self.heeds)).transpose()?;
        if let Some(refusal) = refusal.flatten() {
            return Ok(Err(refusal));
        }
        let call = ToolCall::read(call, self.open)?;
        if call.preview && !self.preview {
            let text = "This function cannot say beforehand what it would do. Nothing has changed.";
            return Ok(Err(Reply::refused("no-preview", text)));
        }
        Ok(Ok(call))
    }
}

/// A call of a tool: the request ([`Call::get`]) and who asks.
#[derive(Debug)]
pub struct ToolCall<'a> {
    call: Call<'a>,
    agent: Option<String>,
    confirmed: bool,
    preview: bool,
    player: Option<Uuid>,
    area: Option<Area>,
    blocks: Option<u64>,
}

impl<'a> ToolCall<'a> {
    fn read(call: &'a Call<'_>, open: bool) -> Result<ToolCall<'a>> {
        let by = call.get::<Option<Data>>(BY)?.unwrap_or_else(|| data!({}));
        if !matches!(by, Data::Fields(_)) {
            let why = format!("the field {BY}: it has no fields");
            return Err(Error::new(ErrorCode::InvalidArgument, why));
        }
        let read = |e: Error| {
            let why = e.message().unwrap_or_default();
            Error::new(e.code(), format!("the field {BY}: {why}"))
        };
        let agent = by.get::<Option<String>>("agent").map_err(read)?;
        let confirmed = by.get::<Option<bool>>("confirmed").map_err(read)?;
        let preview = by.get::<Option<bool>>("preview").map_err(read)?;
        let player = by.get::<Option<Uuid>>("player").map_err(read)?;
        let area = Area::read(&by).map_err(read)?;
        let blocks = bounds::blocks(&by).map_err(read)?;
        let mut data = call.data.clone();
        if let Data::Fields(fields) = &mut data {
            fields.remove(BY);
        }
        // Every plugin in a sandbox may call what is open, so nobody has allowed this one to speak
        // for an agent or a person.
        let believed = !open || call.kind != PluginKind::Sandboxed;
        Ok(ToolCall {
            call: Call {
                caller: call.caller,
                kind: call.kind,
                no_wait: call.no_wait,
                data,
            },
            agent: agent.filter(|_| believed),
            confirmed: confirmed.unwrap_or_default() && believed,
            preview: preview.unwrap_or_default(),
            player,
            area,
            blocks,
        })
    }

    /// The name of the agent that asks, as the plugin that calls ([`Call::caller`]) says. `None` when
    /// it says nothing, or is in a sandbox and the function is open: then nobody vouches for it.
    pub fn agent(&self) -> Option<&str> {
        self.agent.as_deref()
    }

    /// Whether **a person has agreed to exactly this request**, after [`Reply::ask`] or before. The
    /// plugin that calls says so; it is `false` for one in a sandbox when the function is open.
    pub fn confirmed(&self) -> bool {
        self.confirmed
    }

    /// Whether to **say only what would happen**, and change nothing. Never set for a function
    /// without [`Tool::preview`].
    pub fn preview(&self) -> bool {
        self.preview
    }

    /// The player **for whom the agent asks**, as the plugin that calls says: they are in the game and
    /// have allowed it. Do only what they could do themself ([`Bound::Player`]). `None` when the
    /// agent asks for no player. Never set, as the next two, for a tool that does not
    /// [heed](Tool::heeds) it: such a call is refused.
    pub fn player(&self) -> Option<Uuid> {
        self.player
    }

    /// The area **outside of which nothing may change**; `None` for the whole server. Say in the answer
    /// what was left as it is.
    pub fn area(&self) -> Option<&Area> {
        self.area.as_ref()
    }

    /// How many blocks **may change at most**; `None` for any number. An order tells how many have
    /// changed with [`OrderState::blocks`].
    pub fn blocks(&self) -> Option<u64> {
        self.blocks
    }
}

impl<'a> Deref for ToolCall<'a> {
    type Target = Call<'a>;

    fn deref(&self) -> &Call<'a> {
        &self.call
    }
}

/// What a tool answers. An `Err` instead means that the request was wrong or something is broken.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply(Kind);

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Done(Data),
    Refused(String, String),
    Ask(String),
    Order(String),
}

impl Reply {
    /// It is done, and these are the fields of the answer. A change best answers the old and the new
    /// value. `()` when there is nothing to tell.
    pub fn done(answer: impl Into<Data>) -> Reply {
        Reply(Kind::Done(answer.into()))
    }

    /// No, and **nothing has changed**. `reason` is a short word: `not-found`, `limit`, `off` or one of
    /// yours. `text` tells the agent why.
    pub fn refused(reason: impl Into<String>, text: impl Into<String>) -> Reply {
        Reply(Kind::Refused(reason.into(), text.into()))
    }

    /// **Nothing has happened yet, a person has to agree first.** `text` is what the person is asked.
    /// After a yes the same request comes again with [`ToolCall::confirmed`]. Only for functions
    /// that are restricted: an open one never believes a plugin in a sandbox.
    pub fn ask(text: impl Into<String>) -> Reply {
        Reply(Kind::Ask(text.into()))
    }

    /// It has begun and **goes on after the answer**: an order with an id of your own, at most 64
    /// bytes, that you give no second time. [`ToolOffer::orders`] tells how far it is. Only for a
    /// function with [`Tool::gives_orders`].
    pub fn order(id: impl Into<String>) -> Reply {
        Reply(Kind::Order(id.into()))
    }

    fn into_data(self, orders: bool) -> Result<Data> {
        match self.0 {
            Kind::Done(answer) => fields(answer),
            Kind::Refused(reason, text) => Ok(data!({ "refused": reason, "text": text })),
            Kind::Ask(text) => Ok(data!({ "ask": "confirm", "text": text })),
            Kind::Order(_) if !orders => Err(Error::msg(
                "the work has begun, but its order is lost: the tool needs `gives_orders`",
            )),
            Kind::Order(id) if !(1..=MAX_ORDER).contains(&id.len()) => Err(Error::msg(format!(
                "the work has begun, but its order is lost: the id has {} bytes, not 1 to {MAX_ORDER}",
                id.len()
            ))),
            Kind::Order(id) => Ok(data!({ "order": id })),
        }
    }
}

/// `answer` when it can be told apart from a refusal, a question and an order.
fn fields(answer: Data) -> Result<Data> {
    let answer = match answer {
        Data::Null => return Ok(data!({})),
        Data::Fields(fields) => fields,
        _ => return Err(Error::msg("the tool ran, but its answer has no fields")),
    };
    match [REFUSED, ASK, ORDER]
        .iter()
        .find(|name| answer.contains_key(**name))
    {
        Some(name) => Err(Error::msg(format!(
            "the tool ran, but its answer has a field {name}, which only `Reply::{name}` may set"
        ))),
        None => Ok(Data::Fields(answer)),
    }
}

/// The answer a tool still owes ([`ToolOffer::tool_later`]). Keep it, hand it to a task or a thread,
/// and [`send`](ToolAnswer::send) the reply within 30 seconds. When it is dropped without one, the
/// caller learns that it is unclear what happened.
#[derive(Debug)]
#[must_use = "the caller waits until the answer is sent"]
pub struct ToolAnswer {
    answer: Answer,
    orders: bool,
}

impl ToolAnswer {
    /// Answers the call, from any thread.
    ///
    /// # Errors
    /// As [`Answer::send`]: [`ErrorCode::NotFound`] when nobody waits any
    /// more.
    pub fn send(self, reply: Result<Reply>) -> Result<()> {
        let orders = self.orders;
        self.answer
            .send(reply.and_then(|reply| reply.into_data(orders)))
    }
}

/// Somebody asks how far an order is ([`ToolOffer::orders`]).
#[derive(Debug)]
#[non_exhaustive]
pub struct Follow<'a> {
    /// The id, as [`Reply::order`] gave it.
    pub id: String,
    /// The order shall stop. It may do so later and be [`OrderState::running`] until then.
    pub cancel: bool,
    /// Who asks.
    pub call: ToolCall<'a>,
}

/// How far an order is.
#[derive(Clone, Debug, PartialEq)]
pub struct OrderState {
    kind: State,
    blocks: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    Unknown,
    Running(Option<f64>, Option<String>),
    Done(Data),
    Failed(String),
}

impl OrderState {
    fn new(kind: State) -> OrderState {
        OrderState { kind, blocks: None }
    }

    /// There is no such order.
    pub fn unknown() -> OrderState {
        OrderState::new(State::Unknown)
    }

    /// It goes on. `share` is what is done of it, from 0 to 1, when that is known; `text` what it is
    /// doing, in a few words.
    pub fn running(share: Option<f64>, text: Option<String>) -> OrderState {
        OrderState::new(State::Running(share, text))
    }

    /// It is done: the answer the tool gives, as in [`Reply::done`].
    pub fn done(answer: impl Into<Data>) -> OrderState {
        OrderState::new(State::Done(answer.into()))
    }

    /// It has not worked or was stopped, and a part may have happened. The text says why.
    pub fn failed(why: impl Into<String>) -> OrderState {
        OrderState::new(State::Failed(why.into()))
    }

    /// How many blocks have changed until now, for a tool that [heeds](Tool::heeds)
    /// [`Bound::Blocks`].
    #[must_use]
    pub fn blocks(mut self, changed: u64) -> OrderState {
        self.blocks = Some(changed);
        self
    }

    fn into_data(self) -> Result<Data> {
        let mut state = match self.kind {
            State::Unknown => {
                return Reply::refused("not-found", "There is no such order.").into_data(false);
            }
            State::Running(share, text) => {
                let share = share.filter(|share| !share.is_nan());
                data!({ "share": share.map(|share| share.clamp(0.0, 1.0)), "text": text })
            }
            State::Done(answer) => data!({ "end": "done", "answer": fields(answer)? }),
            State::Failed(why) => data!({ "end": "failed", "text": why }),
        };
        if let (Some(blocks), Data::Fields(fields)) = (self.blocks, &mut state) {
            let blocks = i64::try_from(blocks).unwrap_or(i64::MAX);
            fields.insert("blocks".to_owned(), blocks.into());
        }
        Ok(state)
    }
}

/// Tools a plugin is about to offer ([`Load::offer_tools`]).
#[derive(Debug)]
#[must_use = "tools are offered only once `register` is called"]
pub struct ToolOffer<'l, P: 'static, M: Mode<P> = Serialized> {
    offer: ApiOffer<'l, P, M>,
    guide: Option<String>,
    tools: Vec<Tool>,
    orders: bool,
    /// Why the server does not tell this plugin's id.
    nameless: Option<Error>,
}

impl<P: Send + 'static, M: Mode<P>> Load<P, M> {
    /// Offers functions to AI agents, as the API `<plugin id>:tools`:
    /// `load.offer_tools().tool(Tool::read("get_price", ".."), |shop, ctx, call| ..).register()?`.
    /// How to write good ones: [`calls::tools`](crate::calls::tools).
    pub fn offer_tools(&mut self) -> ToolOffer<'_, P, M> {
        let (id, nameless) = match crate::plugin_id() {
            Ok(id) => (id, None),
            Err(e) => (String::new(), Some(e)),
        };
        ToolOffer {
            offer: self.offer(&format!("{id}:tools"), VERSION),
            guide: None,
            tools: Vec::new(),
            orders: false,
            nameless,
        }
    }
}

impl<P: Send + 'static, M: Mode<P>> ToolOffer<'_, P, M> {
    /// Says how the tools work together, in at most 4000 letters.
    pub fn guide(mut self, text: impl Into<String>) -> Self {
        self.guide = Some(text.into());
        self
    }

    /// Adds a tool that answers at once. Whether it is open or restricted follows from its class.
    pub fn tool<F>(mut self, tool: Tool, run: F) -> Self
    where
        F: Fn(M::This<'_>, &Ctx<'_>, &ToolCall<'_>) -> Result<Reply> + Send + Sync + 'static,
    {
        let rules = tool.rules();
        let access = rules.access();
        let run = Run::Now(Box::new(move |this, ctx, call| {
            let reply = match rules.admit(call)? {
                Ok(call) => run(this, ctx, &call)?,
                Err(refusal) => refusal,
            };
            reply.into_data(rules.orders)
        }));
        self.offer = self.offer.add(&tool.name, access, run);
        self.tools.push(tool);
        self
    }

    /// Adds a tool that answers later, with its [`ToolAnswer`]: it may ask a database first.
    pub fn tool_later<F>(mut self, mut tool: Tool, run: F) -> Self
    where
        F: Fn(M::This<'_>, &Ctx<'_>, &ToolCall<'_>, ToolAnswer) -> Result<()>
            + Send
            + Sync
            + 'static,
    {
        tool.later = true;
        let rules = tool.rules();
        let access = rules.access();
        let run = Run::Later(Box::new(move |this, ctx, call, answer| {
            let answer = ToolAnswer {
                answer,
                orders: rules.orders,
            };
            match rules.admit(call) {
                Ok(Ok(call)) => run(this, ctx, &call, answer),
                Ok(Err(refusal)) => answer.send(Ok(refusal)),
                Err(e) => answer.send(Err(e)),
            }
        }));
        self.offer = self.offer.add(&tool.name, access, run);
        self.tools.push(tool);
        self
    }

    /// Tells how far the orders are that tools gave with [`Reply::order`], and stops one when
    /// [`Follow::cancel`] is set. It is asked about once a second until the order has ended, so keep
    /// the end for some minutes. It is restricted. Limits belong to the call that began the order, so
    /// a question about it that has some is refused.
    pub fn orders<F>(mut self, run: F) -> Self
    where
        F: Fn(M::This<'_>, &Ctx<'_>, &Follow<'_>) -> Result<OrderState> + Send + Sync + 'static,
    {
        let run = Run::Now(Box::new(move |this, ctx, call| {
            let call = match Rules::default().admit(call)? {
                Ok(call) => call,
                Err(refusal) => return refusal.into_data(false),
            };
            let follow = Follow {
                id: call.get(ORDER)?,
                cancel: call.get::<Option<bool>>("cancel")?.unwrap_or_default(),
                call,
            };
            run(this, ctx, &follow)?.into_data()
        }));
        self.offer = self.offer.add(ORDER, function_access::RESTRICTED, run);
        self.orders = true;
        self
    }

    /// Where the tools run for a call with a later answer, which is how agents call them
    /// ([`ApiOffer::later_on`]).
    pub fn later_on(mut self, owner: Owner) -> Self {
        self.offer = self.offer.later_on(owner);
        self
    }

    /// Offers the tools, in place of those this plugin offered before.
    ///
    /// # Errors
    /// [`ErrorCode::InvalidArgument`] for a description agents
    /// cannot read; the text names the tool, the field and what is wrong. Return it from `load`, so
    /// that you see it at the first start. Otherwise as [`ApiOffer::register`].
    pub fn register(self) -> Result<ApiHandle> {
        if let Some(e) = self.nameless {
            return Err(e);
        }
        let description = check::description(&self.tools, self.guide.as_deref(), self.orders)?;
        self.offer
            .open(DESCRIBE, move |_, _, _| Ok(description.clone()))
            .register()
    }
}
