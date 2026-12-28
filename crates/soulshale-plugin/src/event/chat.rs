//! What a `PLAYER_CHAT` handler puts in place of the chat line: one line for everybody, or a
//! renderer (Paper's `ChatRenderer`).

use std::ffi::c_void;

use soulshale_abi::events as ev;
use soulshale_abi::{self as abi, Status, Uuid, status};

use super::{Event as _, PlayerTextEvent};
use crate::ctx::Ctx;
use crate::entry::guard;
use crate::text::{Component, Text};

/// Renders a chat message for one viewer: the whole line it sees, `None` for the server's.
pub type ChatRenderFn = fn(&Ctx<'_>, &ChatRender<'_>) -> Option<Text>;

/// A chat message to render for one viewer ([`PlayerTextEvent::set_renderer`]).
#[derive(Debug)]
pub struct ChatRender<'a> {
    raw: &'a ev::ChatRenderRequest,
    lent: super::Lent,
}

impl<'a> ChatRender<'a> {
    /// The player who sees the line; `None` for the server console.
    pub fn viewer(&self) -> Option<Uuid> {
        (self.raw.viewer.to_u128() != 0).then_some(self.raw.viewer)
    }

    /// The player who sent the message.
    pub fn player(&self) -> Uuid {
        self.raw.player
    }

    /// Its name.
    pub fn name(&self) -> &'a str {
        self.lent.str(self.raw.name)
    }

    /// Its name as chat shows it (a JSON text component).
    pub fn display_name(&self) -> &'a str {
        self.lent.str(self.raw.display_name)
    }

    /// The message (a JSON text component).
    pub fn message(&self) -> &'a str {
        self.lent.str(self.raw.message)
    }
}

impl PlayerTextEvent<'_> {
    /// Chat only (nothing for a command): replaces the whole line every player and the console
    /// see, name and all, where [`PlayerTextEvent::set_text`] replaces only the message. The message
    /// stays signed. The last line or text set wins; with a renderer
    /// ([`PlayerTextEvent::set_renderer`]) the line becomes the message it gets.
    pub fn set_line(&mut self, line: &Text) {
        if self.event_kind() != ev::event::PLAYER_CHAT {
            return;
        }
        let plain;
        let json = if line.is_json() {
            line.as_str()
        } else {
            plain = Component::text(line.as_str()).to_json();
            &plain
        };
        // SAFETY: the record is lent to the handler: `text_out` is null or the host's record,
        // valid for the call; its function takes its own state and the text for the call.
        unsafe {
            if let Some(out) = self.raw().text_out.as_ref() {
                (out.set)(out.state, abi::Str::new(json), ev::chat_format::CHAT_LINE);
            }
        }
    }

    /// Chat only (needs events 1.36): renders the message once per player who sees it and once
    /// for the console, like Paper's `ChatRenderer`; the last renderer set wins. Each line goes
    /// to its viewer as the message's whole line, the message stays signed. `ctx` is the
    /// handler's.
    pub fn set_renderer(&mut self, ctx: &Ctx<'_>, render: ChatRenderFn) {
        let raw = self.raw();
        if (raw.header.size as usize)
            < std::mem::offset_of!(ev::PlayerTextEvent, renderer_out) + size_of::<usize>()
        {
            return;
        }
        // SAFETY: the record is lent to the handler: `renderer_out` is null or the host's
        // record, valid for the call; its function takes its own state.
        unsafe {
            if let Some(out) = raw.renderer_out.as_ref() {
                (out.set)(
                    out.state,
                    ctx.raw(),
                    Some(render_line),
                    render as *const () as *mut c_void,
                );
            }
        }
    }
}

/// Calls the [`ChatRenderFn`] passed as `user`.
unsafe extern "C" fn render_line(
    user: *mut c_void,
    ctx: abi::Ctx,
    request: *const ev::ChatRenderRequest,
    out: *const abi::TextOut,
) -> Status {
    guard(|| {
        // SAFETY: `user` is the `ChatRenderFn` `set_renderer` passed; the host's records and
        // their strings are valid for the call (lent to the renderer).
        let (render, request, lent) = unsafe {
            (
                std::mem::transmute::<*mut c_void, ChatRenderFn>(user),
                request.as_ref(),
                super::Lent::new(),
            )
        };
        let Some(raw) = request.filter(|_| !out.is_null()) else {
            return status::INVALID_ARGUMENT;
        };
        let request = ChatRender { raw, lent };
        if let Some(line) = render(&Ctx::new(ctx), &request) {
            request.lent.set_text(out, &line);
        }
        status::OK
    })
}
