//! `soulshale.fakeplayers`: the host side of [`soulshale_abi::fakeplayers`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::fakeplayers::*;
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

soulshale_abi::soulshale_fakeplayers!(crate::api::generate::host_interface {
    global FakePlayersGlobal, read FakePlayersRead, write FakePlayersWrite, host FakePlayersHost;
});

/// The longest properties JSON `place` takes (a few signed textures).
const MAX_PROPERTIES_JSON: usize = 32 * 1024;

/// The worlds of a callback that holds them all: in the global events that may move players
/// between worlds, else only as the exclusive owner (as `players.move_now`).
fn all_worlds<'c, 'w>(
    ctx: &'c mut crate::context::CallCtx<'w, '_>,
) -> crate::api::Result<&'c mut (dyn crate::GlobalWorlds + 'w)> {
    if ctx.allow_transfer {
        ctx.worlds
            .as_deref_mut()
            .ok_or_else(crate::api::Error::wrong_owner)
    } else {
        ctx.exclusive()
    }
}

impl FakePlayersHost for crate::api::HostCall<'_> {
    fn place(
        &self,
        ctx: &mut crate::context::CallCtx<'_, '_>,
        spec: &FakePlayerSpec,
    ) -> crate::api::Result<()> {
        use crate::api::Error;
        if spec.size < soulshale_abi::size_of::<FakePlayerSpec>() {
            return Err(Error::invalid("the fake player spec is too small"));
        }
        let (name, properties) = (spec.name, spec.properties);
        let name = crate::api::generate::conv!(Str, name)?;
        let properties = crate::api::generate::conv!(Str, properties)?;
        let length = name.chars().count();
        if !(1..=16).contains(&length) || name.chars().any(|c| c.is_control() || c == ' ') {
            return Err(Error::invalid("the name is no profile name"));
        }
        if properties.len() > MAX_PROPERTIES_JSON {
            return Err(Error::invalid("the profile properties are too long"));
        }
        let id = spec.id.to_u128();
        if id == 0 {
            return Err(Error::invalid("the player needs a UUID"));
        }
        let view_distance = u8::try_from(spec.view_distance.clamp(0, 32)).unwrap_or(0);
        let player = crate::FakePlayer {
            id,
            name,
            properties,
            at: &spec.at,
            view_distance,
        };
        all_worlds(ctx)?.place_fake(&player).map_err(Error::from)
    }

    fn remove(
        &self,
        ctx: &mut crate::context::CallCtx<'_, '_>,
        player: Uuid,
    ) -> crate::api::Result<()> {
        all_worlds(ctx)?
            .remove_fake(player.to_u128())
            .map_err(crate::api::Error::from)
    }

    fn take_packet(
        &self,
        ctx: &mut crate::context::CallCtx<'_, '_>,
        player: Uuid,
    ) -> crate::api::Result<Vec<u8>> {
        all_worlds(ctx)?
            .take_fake_packet(player.to_u128())
            .map(Option::unwrap_or_default)
            .map_err(crate::api::Error::from)
    }
}

/// A player a plugin places without a client ([`crate::GlobalWorlds::place_fake`]), checked.
#[derive(Debug)]
pub struct FakePlayer<'a> {
    /// Its UUID (not 0).
    pub id: u128,
    /// Its profile name.
    pub name: &'a str,
    /// Its profile properties as JSON, empty for none.
    pub properties: &'a str,
    /// Where it stands without saved data.
    pub at: &'a soulshale_abi::Location,
    /// The client's view distance, 0 for the server's.
    pub view_distance: u8,
}
