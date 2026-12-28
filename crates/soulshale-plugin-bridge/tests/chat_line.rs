//! The whole chat line through the SDK. The SDK connects one plugin per process, so each plugin
//! linked into a test has a test binary of its own.

#![allow(clippy::expect_used, reason = "a test: a failed step fails it")]

use soulshale_plugin::Concurrent;
use soulshale_plugin::prelude::*;
use soulshale_plugin_host::{ChatSignature, EventWorlds, NewText, NoWorlds, PluginHost};

struct Format;

impl ConcurrentPlugin for Format {
    fn load(load: &mut Load<Self, Concurrent>) -> Result<Self> {
        load.on::<event::PlayerChat>().handle(|_, _, e| {
            assert_eq!(e.signature().is_empty(), e.text() != "signed");
            match e.text() {
                "json" => e.set_line(&Text::json(r#"{"text":"Alex: json"}"#)),
                "message" => {
                    e.set_line(&Text::plain("Alex: message"));
                    e.set_text(&Text::plain("message"));
                }
                "quiet" => e.set_unlogged(true),
                "signed" => {
                    // Another text keeps the message's own signature.
                    e.set_text(&Text::plain("other"));
                    assert_eq!(e.signature(), [7; 256]);
                    assert_eq!((e.timestamp(), e.salt()), (5, -3));
                }
                text => e.set_line(&Text::plain(format!("Alex: {text}"))),
            }
            Ok(())
        })?;
        load.on::<event::PlayerCommand>().handle(|_, _, e| {
            assert_eq!(e.signature(), [0u8; 0]);
            e.set_line(&Text::plain("no line"));
            Ok(())
        })?;
        Ok(Format)
    }
}

extern "C" fn entry() -> *const soulshale_plugin::abi::PluginInfo {
    soulshale_plugin::__private::info::<soulshale_plugin::__private::AsConcurrent<Format>>()
}

#[test]
fn a_handler_replaces_the_whole_line_of_chat_only() {
    let host = PluginHost::empty();
    let manifest = "id = \"format\"\nname = \"format\"\nversion = \"1.0.0\"\napi = \"1.0\"\nlibrary = \"format\"\nthreading = \"concurrent\"\n";
    host.load_linked(manifest, entry).expect("it loads");
    host.enable_all(&mut NoWorlds);
    let chat = |text| {
        let signature = if text == "signed" {
            ChatSignature {
                bytes: &[7; 256],
                timestamp: 5,
                salt: -3,
            }
        } else {
            ChatSignature::default()
        };
        let said = host.player_chat(EventWorlds::Own(None), 1, "Alex", text, signature, &[1]);
        (said.text, said.line)
    };
    let line = |text: &str| {
        let json = serde_json::json!({ "text": text }).to_string();
        (Some(NewText::Json(json)), true)
    };
    // A plain text is one, whatever it looks like.
    assert_eq!(chat("a \"b\" {c}"), line("Alex: a \"b\" {c}"));
    assert_eq!(chat("json"), line("Alex: json"));
    // The last one set wins.
    let message = Some(NewText::Plain("message".to_owned()));
    assert_eq!(chat("message"), (message, false));
    let other = Some(NewText::Plain("other".to_owned()));
    assert_eq!(chat("signed"), (other, false));

    let quiet = |text| {
        let none = ChatSignature::default();
        let said = host.player_chat(EventWorlds::Own(None), 1, "Alex", text, none, &[1]);
        (said.unlogged, said.cancelled)
    };
    assert_eq!(
        (quiet("quiet"), quiet("json")),
        ((true, false), (false, false))
    );

    let run = host.player_command(EventWorlds::Own(None), 1, "Alex", "spawn");
    assert_eq!((run.text, run.line), (None, false));
}
