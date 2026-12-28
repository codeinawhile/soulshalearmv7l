use soulshale_abi::BlockPos;

use super::*;
use crate::error::ErrorCode;

struct Shop;

fn schema(properties: Data) -> Data {
    data!({ "type": "object", "properties": properties })
}

/// The mistake of a description with one tool.
fn mistake(tool: Tool) -> String {
    let e = check::description(&[tool], None, false).expect_err("it is broken");
    assert_eq!(e.code(), ErrorCode::InvalidArgument);
    e.message().unwrap_or_default().to_owned()
}

fn call(kind: PluginKind, data: Data) -> Call<'static> {
    Call {
        caller: "reader",
        kind,
        no_wait: false,
        data,
    }
}

#[test]
fn only_reading_what_is_not_private_is_open() {
    let mut load = Load::<Shop>::new();
    let done = |_: &mut Shop, _: &Ctx<'_>, _: &ToolCall<'_>| Ok(Reply::done(()));
    let offer = load
        .offer_tools()
        .tool(Tool::read("read", "Reads."), done)
        .tool(Tool::read("secret", "Reads.").private(), done)
        .tool(Tool::read("mine", "Reads.").heeds([Bound::Player]), done)
        .tool(Tool::change("change", "Changes."), done)
        .tool(Tool::danger("danger", "Destroys."), done)
        .tool_later(Tool::read("read_later", "Reads."), |_, _, _, answer| {
            answer.send(Ok(Reply::done(())))
        })
        .tool_later(
            Tool::change("change_later", "Changes."),
            |_, _, _, answer| answer.send(Ok(Reply::done(()))),
        )
        .orders(|_, _, _| Ok(OrderState::unknown()));
    let open = offer.offer.functions.iter();
    let open = open.filter(|f| f.access == function_access::OPEN);
    assert_eq!(
        open.map(|f| f.name.as_str()).collect::<Vec<_>>(),
        ["read", "read_later"]
    );
    assert_eq!(offer.offer.functions.len(), 8);
}

#[test]
fn a_tool_is_described_as_it_was_written() {
    let input = schema(data!({ "item": data!({ "type": "string" }) }));
    let mut later = Tool::read("history", "The last prices.").foreign();
    later.later = true;
    let tools = [
        Tool::change("set_price", "Sets a price.")
            .undo()
            .heeds([Bound::Blocks, Bound::Player, Bound::Blocks])
            .input(input.clone()),
        later,
    ];
    assert_eq!(
        check::description(&tools, Some("Ask for the price first."), false),
        Ok(data!({
            "guide": "Ask for the price first.",
            "tools": data!([
                data!({
                    "name": "set_price", "text": "Sets a price.", "class": "change",
                    "undo": true, "input": input, "heeds": data!(["player", "blocks"]),
                }),
                data!({
                    "name": "history", "text": "The last prices.", "class": "read",
                    "foreign": true, "long": true, "heeds": data!(["area", "blocks"]),
                }),
            ]),
        }))
    );
}

#[test]
fn a_broken_description_names_the_tool_the_field_and_the_reason() {
    let tool = || Tool::read("price", "A price.");
    let property = |one: Data| tool().input(schema(data!({ "coins": one })));
    let world = || data!({ "type": "string", "format": "world" });
    assert!(check::description(&[property(world())], None, false).is_ok());
    let too_deep = (0..MAX_ORDER).fold(
        data!({ "type": "string" }),
        |inner, _| data!({ "type": "array", "items": inner }),
    );
    for (tool, wanted) in [
        (
            Tool::read("Price", "A price."),
            "the tool \"Price\", name: it has at most 40",
        ),
        (
            Tool::read("order", "An order."),
            "name: `describe`, `order` and `happened` are taken",
        ),
        (
            tool()
                .heeds([Bound::Player])
                .input(schema(data!({ "for": data!({}) }))),
            "input.properties.for: `for` and other names",
        ),
        (
            property(data!({ "type": "array", "items": world() })),
            "input.properties.coins: a world is a text at the top",
        ),
        (
            Tool::read("price", " "),
            "the tool \"price\", text: it is empty",
        ),
        (
            Tool::read("price", "a".repeat(601)),
            "text: it has 601 letters, at most 600",
        ),
        (
            tool().title("a".repeat(65)),
            "title: it has 65 letters, at most 64",
        ),
        (
            tool().gives_orders(),
            "gives_orders: `ToolOffer::orders` is missing",
        ),
        (
            tool().input(data!({})),
            "input.type: it has to be \"object\"",
        ),
        (
            property(data!({ "type": "decimal" })),
            "input.properties.coins.type: there is no such type",
        ),
        (
            property(data!({ "type": "number", "minimum": "0" })),
            "input.properties.coins.minimum: it has to be a number",
        ),
        (
            property(data!({ "anyOf": data!([1]) })),
            "input.properties.coins.anyOf: some agents cannot read this word",
        ),
        (property(too_deep), "it lies deeper than 16 levels"),
        (
            tool().input(data!({ "type": "object", "required": data!(["coins"]) })),
            "input.required: it has to be a list of names from `properties`",
        ),
        (
            tool().input(schema(data!({ "_by": data!({}) }))),
            "input.properties._by: names with `_` in front are taken",
        ),
        (
            tool().output(schema(data!({ "ask": data!({}) }))),
            "output.properties.ask: `refused`, `ask` and `order` are taken",
        ),
    ] {
        let found = mistake(tool);
        assert!(found.contains(wanted), "{found} is not {wanted}");
    }
    let twice = [Tool::read("a.b", "One."), Tool::read("a_b", "Two.")];
    let e = check::description(&twice, None, false).expect_err("one name twice");
    assert!(
        e.message()
            .is_some_and(|m| m.starts_with("the tool \"a_b\", name: another tool"))
    );
}

#[test]
fn a_sandbox_speaks_for_an_agent_only_where_the_owner_allowed_it() {
    let by = data!({ "agent": "Claude", "confirmed": true });
    let request = data!({ "item": "diamond", "_by": by });
    for (kind, open, believed) in [
        (PluginKind::Sandboxed, true, false),
        (PluginKind::Sandboxed, false, true),
        (PluginKind::Native, true, true),
        (PluginKind::Hosted, true, true),
    ] {
        let call = call(kind, request.clone());
        let read = ToolCall::read(&call, open).expect("it can be read");
        assert_eq!(read.confirmed(), believed, "{kind:?}, open: {open}");
        assert_eq!(read.agent(), believed.then_some("Claude"));
        assert_eq!(read.data(), &data!({ "item": "diamond" }));
        assert_eq!(read.caller(), "reader");
    }
    let nobody = call(PluginKind::Native, data!({}));
    let nobody = ToolCall::read(&nobody, false).expect("nobody has to say it");
    assert!(!nobody.confirmed() && !nobody.preview() && nobody.agent().is_none());
}

#[test]
fn a_preview_reaches_only_tools_that_have_one() {
    let call = call(
        PluginKind::Sandboxed,
        data!({ "_by": data!({ "preview": true }) }),
    );
    let without = Tool::danger("reset", "Deletes all.");
    let refusal = without.rules().admit(&call).expect("a refusal");
    let refusal = refusal.expect_err("the tool must not run").into_data(false);
    assert_eq!(
        refusal.and_then(|r| r.get::<String>("refused")).as_deref(),
        Ok("no-preview")
    );
    let with = without.preview().rules().admit(&call);
    assert!(with.is_ok_and(|call| call.is_ok_and(|call| call.preview())));
}

#[test]
fn replies_and_orders_have_the_agreed_form() {
    let sent = |reply: Reply| reply.into_data(true);
    assert_eq!(sent(Reply::done(())), Ok(data!({})));
    assert_eq!(
        sent(Reply::refused("limit", "Too much.")),
        Ok(data!({ "refused": "limit", "text": "Too much." }))
    );
    assert_eq!(
        sent(Reply::ask("Delete it?")),
        Ok(data!({ "ask": "confirm", "text": "Delete it?" }))
    );
    assert_eq!(sent(Reply::order("7")), Ok(data!({ "order": "7" })));
    assert!(sent(Reply::order("")).is_err());
    assert!(Reply::order("7").into_data(false).is_err());
    assert!(sent(Reply::done(5)).is_err());
    assert!(sent(Reply::done(data!({ "order": 5 }))).is_err());

    assert_eq!(
        OrderState::running(Some(7.0), None).blocks(5).into_data(),
        Ok(data!({ "share": 1.0, "text": None::<String>, "blocks": 5 }))
    );
    assert_eq!(
        OrderState::done(data!({ "sold": 3 })).into_data(),
        Ok(data!({ "end": "done", "answer": data!({ "sold": 3 }) }))
    );
}

/// The reason of the refusal, or the call as the tool gets it.
fn admit<'c>(tool: &Tool, call: &'c Call<'_>) -> std::result::Result<ToolCall<'c>, String> {
    let admitted = tool.rules().admit(call).expect("the request can be read");
    admitted.map_err(|refusal| {
        let refusal = refusal.into_data(false).expect("a refusal");
        refusal.get("refused").expect("a reason")
    })
}

#[test]
fn a_limit_the_tool_does_not_heed_is_refused() {
    let corner = |x: i32, y: i32, z: i32| data!({ "x": x, "y": y, "z": z });
    let area = data!({ "world": "w", "from": corner(5, 0, -3), "to": corner(-5, 9, 3) });
    let player = Uuid::from_u128(7);
    let by = |name: &str, limit: Data| {
        let by = Data::Fields([(name.to_owned(), limit)].into());
        call(PluginKind::Native, data!({ "_by": by }))
    };
    let limits = [
        (Bound::Player, by("player", player.into())),
        (Bound::Area, by("area", area.clone())),
        (Bound::Blocks, by("blocks", 64.into())),
    ];
    let fill = || Tool::change("fill", "Fills.");
    let refused = |tool: &Tool, call: &Call<'_>| admit(tool, call).err();
    let not_heeded = Some("not-heeded".to_owned());
    for (bound, call) in &limits {
        let others = limits.iter().map(|(other, _)| *other);
        let others = fill().heeds(others.filter(|other| other != bound));
        assert_eq!(refused(&fill(), call), not_heeded, "{bound:?}");
        assert_eq!(refused(&others, call), not_heeded, "{bound:?}");
        assert_eq!(refused(&fill().heeds([*bound]), call), None, "{bound:?}");
        // Only a player makes a difference for what changes nothing.
        let read = refused(&Tool::read("count", "Counts."), call);
        assert_eq!(read.is_some(), *bound == Bound::Player, "{bound:?}");
        // Orders have no limits of their own.
        assert!(Rules::default().admit(call).is_ok_and(|call| call.is_err()));
    }

    // A limit of a later version is refused by every tool, also under a word that is known.
    let all = fill().heeds([Bound::Player, Bound::Area, Bound::Blocks]);
    let read = Tool::read("count", "Counts.");
    for later in [data!({ "height": 5 }), data!({ "blocks": 5 })] {
        let later = by("bounds", later);
        assert_eq!(refused(&all, &later), not_heeded);
        assert_eq!(refused(&read, &later), not_heeded);
    }
    // Every other field that is not known is information.
    for tool in [&all, &read, &fill()] {
        assert_eq!(refused(tool, &by("model", "x".into())), None);
        assert_eq!(refused(tool, &by("bounds", data!({}))), None);
    }
    // What is not set is no limit, and one that cannot be read is an error.
    assert_eq!(refused(&fill(), &by("area", Data::Null)), None);
    for broken in [
        by("blocks", (-1).into()),
        by("area", data!({ "world": "w" })),
        by("player", "Steve".into()),
        by("bounds", 5.into()),
        call(PluginKind::Native, data!({ "_by": "Claude" })),
    ] {
        let e = all.rules().admit(&broken).expect_err("it cannot be read");
        assert_eq!(e.code(), ErrorCode::InvalidArgument);
    }

    let bound = call(
        PluginKind::Sandboxed,
        data!({ "_by": data!({ "player": player, "area": area, "blocks": 64 }) }),
    );
    let bound = admit(&all, &bound).expect("it heeds all of them");
    assert_eq!((bound.player(), bound.blocks()), (Some(player), Some(64)));
    let area = bound.area().expect("an area");
    let has = |world, x, y, z| area.contains(world, BlockPos { x, y, z });
    assert!(has("w", -5, 9, 0) && has("w", 5, 0, 3));
    assert!(!has("w", 6, 0, 0) && !has("v", 0, 0, 0));
}

#[test]
fn callers_of_earlier_versions_are_served_as_before() {
    let old = data!({ "agent": "Claude", "confirmed": true, "preview": false });
    for request in [data!({}), data!({ "_by": old })] {
        let call = call(PluginKind::Hosted, request);
        let tool = Tool::danger("reset", "Deletes all.");
        let read = admit(&tool, &call).expect("nothing binds it");
        assert!(read.player().is_none() && read.area().is_none() && read.blocks().is_none());
    }
}
