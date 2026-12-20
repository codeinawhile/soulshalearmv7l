//! `soulshale.entities`: the host side of [`soulshale_abi::entities`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the definition's types"
)]
use soulshale_abi::entities::*;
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

soulshale_abi::soulshale_entities!(crate::api::generate::host_interface {
    global EntitiesGlobal, read EntitiesRead, write EntitiesWrite, host EntitiesHost;
});

use super::write_behind;

pub(crate) fn set_property(raw: Ctx, entity: Uuid, prop: u32, value: &Value) -> super::Result<()> {
    let subject = super::Subject::Entity(entity);
    let queue = |args: &write_behind::keep::CallArgs,
                 _: &dyn super::World|
     -> super::Result<((), write_behind::Queued)> {
        let seen = write_behind::overlay::seen_of_set(args, entity, prop, value)?;
        let kept = write_behind::keep::Keep::keep(value, args)?;
        let write: write_behind::QueuedWrite = Box::new(move |world: &mut dyn super::World| {
            EntitiesWrite::set(world, entity, prop, &write_behind::keep::Keep::lend(&kept))
        });
        Ok(((), (None, seen, write)))
    };
    if prop != prop::PLAYER_GAME_MODE {
        return super::write_or_queue(
            raw,
            subject,
            |world| EntitiesWrite::set(world, entity, prop, value),
            queue,
            Ok,
        );
    }
    super::with_context(raw, |ctx| {
        ctx.plugin
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        if let Some(result) = ctx
            .worlds
            .as_deref_mut()
            .and_then(|w| w.change_mode(entity.to_u128(), value))
        {
            return result.map_err(super::Error::from);
        }
        super::on_owner_or_queue(
            ctx,
            &subject,
            |world| EntitiesWrite::set(world, entity, prop, value),
            queue,
        )
    })
}

/// `entities.spawn`. On a view that queues it ([`write_behind`]), the spawn answers the UUID it
/// gives the entity at once: the one its data names, or a new one the world draws now and
/// puts into its data. Writes to that entity wait for the spawn.
pub(crate) fn spawn_or_draft(
    raw: Ctx,
    world: WorldHandle,
    spec: &SpawnSpec,
) -> super::Result<Uuid> {
    let mut uuid = None;
    super::write_or_queue(
        raw,
        super::Subject::World(world),
        |w| EntitiesWrite::spawn(w, world, spec),
        |args, w| {
            if (spec.size as usize) < size_of::<SpawnSpec>() {
                return Err(super::Error::invalid("the spawn spec is too small"));
            }
            let mut kept: write_behind::keep::KeptSpawn =
                write_behind::keep::Keep::keep(spec, args)?;
            let (entity, nbt) = with_uuid(std::mem::take(&mut kept.nbt), || w.new_uuid())?;
            kept.nbt = nbt;
            let behind = w.write_behind().ok_or_else(super::Error::wrong_owner)?;
            behind.add_draft(entity);
            let write: write_behind::QueuedWrite = Box::new(move |w: &mut dyn super::World| {
                EntitiesWrite::spawn(w, world, &write_behind::keep::Keep::lend(&kept)).map(drop)
            });
            Ok((entity, (None, Vec::new(), write)))
        },
        |entity| {
            uuid = Some(entity);
            Ok(())
        },
    )?;
    uuid.ok_or_else(super::Error::wrong_owner)
}

/// The UUID the summon data `nbt` (SNBT) names, or `new`'s put into it.
fn with_uuid(nbt: String, new: impl FnOnce() -> Option<Uuid>) -> super::Result<(Uuid, String)> {
    if nbt.len() > soulshale_abi::limits::MAX_SNBT as usize {
        return Err(super::Error::invalid("the SNBT is too long"));
    }
    let data = if nbt.trim().is_empty() {
        soulshale_nbt::Compound::new()
    } else {
        soulshale_nbt::snbt::parse_compound(&nbt)
            .map_err(|e| super::Error::invalid(format!("bad SNBT: {e}")))?
    };
    if let Some(given) = data.get_uuid("UUID") {
        return Ok((Uuid::from_u128(given), nbt));
    }
    let uuid = new().ok_or_else(super::Error::wrong_owner)?;
    let [a, b, c, d] = soulshale_nbt::uuid::to_ints(uuid.to_u128());
    let tag = format!("UUID:[I;{a},{b},{c},{d}]");
    let nbt = match nbt.trim_start().strip_prefix('{') {
        Some(rest) if !data.is_empty() => format!("{{{tag},{rest}"),
        _ => format!("{{{tag}}}"),
    };
    Ok((uuid, nbt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_spawn_names_its_uuid_in_its_data() {
        let new = || Some(Uuid::from_u128(5));
        let (uuid, nbt) = with_uuid(String::new(), new).expect("empty");
        assert_eq!(uuid.to_u128(), 5);
        assert_eq!(nbt, "{UUID:[I;0,0,0,5]}");
        let (_, nbt) = with_uuid(" {}".to_owned(), new).expect("empty compound");
        assert_eq!(nbt, "{UUID:[I;0,0,0,5]}");
        let (_, nbt) = with_uuid(" {NoAI:1b}".to_owned(), new).expect("data");
        assert_eq!(nbt, "{UUID:[I;0,0,0,5],NoAI:1b}");
        let given = "{UUID:[I;0,0,0,9],NoAI:1b}".to_owned();
        let (uuid, nbt) = with_uuid(given.clone(), new).expect("given");
        assert_eq!((uuid.to_u128(), nbt), (9, given));
        assert!(with_uuid("{NoAI:".to_owned(), new).is_err());
    }
}
