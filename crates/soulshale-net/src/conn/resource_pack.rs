//! The resource pack of the configuration phase: which one the client gets, by its own version.

use soulshale_protocol::packets::common::ResourcePackAction;
use soulshale_protocol::packets::{configuration as cfg, login};
use soulshale_protocol::text::Component;
use soulshale_protocol::types::{Identifier, RawBytes};

use super::{Conn, Error, Result, ServerboundLogin, kick, rand_bytes, unexpected_login};
use crate::resource_packs::CLIENT_VERSION_CHANNEL;

impl Conn {
    /// Asks a Soulshale proxy for the client's own version, if a pack depends on it. Only a
    /// connection in the server's version can come from one: `proxied`, or any that logs in
    /// without encryption (a proxy without forwarding).
    pub(super) async fn ask_client_version(&mut self, proxied: bool) -> Result<()> {
        if self.shared.config.resource_packs.is_empty()
            || self.adapter.is_some()
            || self.vouched.is_some()
            || !(proxied || self.shared.keys.is_none())
        {
            return Ok(());
        }
        let transaction_id = i32::from_be_bytes(rand_bytes()) & i32::MAX;
        self.out.send(&login::CustomQuery {
            transaction_id,
            channel: Identifier::new(CLIENT_VERSION_CHANNEL)?,
            payload: RawBytes(Vec::new()),
        });
        let answer = match self.recv(ServerboundLogin::decode).await? {
            ServerboundLogin::CustomQueryAnswer(answer) => answer,
            other => return Err(unexpected_login(&other, "expected client version answer")),
        };
        if answer.transaction_id != transaction_id {
            return Err(Error::Invalid("client version transaction").into());
        }
        self.client_version = answer
            .payload
            .and_then(|p| soulshale_protocol::codec::Reader::new(&p.0).varint().ok());
        Ok(())
    }

    /// Sends the resource pack for the client's version; `false` if it gets none.
    pub(super) fn send_resource_pack(&mut self) -> bool {
        let config = &self.shared.config;
        let protocol = match self.client_version {
            Some(protocol) => protocol,
            // A Bedrock player's connection speaks the server's version, but is no Java client.
            None if self.vouched.is_some() && self.adapter.is_none() => 0,
            None => self.client_protocol(),
        };
        self.pack = config
            .resource_packs
            .pack(protocol, config.resource_pack.as_ref());
        let Some(pack) = &self.pack else {
            return false;
        };
        self.out.send(&cfg::clientbound::ResourcePackPush {
            id: pack.id,
            url: pack.url.clone(),
            hash: pack.hash.clone(),
            required: pack.required,
            prompt: pack.prompt.clone(),
        });
        true
    }

    pub(super) fn resource_pack_answer(&self, action: ResourcePackAction) -> Result<()> {
        if action == ResourcePackAction::Declined && self.pack.as_ref().is_some_and(|p| p.required)
        {
            return Err(kick(Component::translatable(
                "multiplayer.requiredTexturePrompt.disconnect",
                vec![],
            )));
        }
        Ok(())
    }
}
