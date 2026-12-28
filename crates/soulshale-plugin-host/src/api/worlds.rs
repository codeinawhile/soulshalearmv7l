//! `soulshale.worlds`: the host side of [`soulshale_abi::worlds`].

#[allow(
    unused_imports,
    clippy::wildcard_imports,
    reason = "the generated code names the types of the definition"
)]
use soulshale_abi::worlds::*;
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

soulshale_abi::soulshale_worlds!(crate::api::generate::host_interface {
    global WorldsGlobal, read WorldsRead, write WorldsWrite, host WorldsHost;
});

use crate::api::{Error, HostCall, Result, world_handle};
use crate::context::CallCtx;

impl WorldsHost for HostCall<'_> {
    fn save_now(&self, ctx: &mut CallCtx<'_, '_>, world: WorldHandle, flush: bool) -> Result<()> {
        ctx.exclusive()?.save_now(world, flush)
    }

    fn unload_now(&self, ctx: &mut CallCtx<'_, '_>, world: WorldHandle, save: bool) -> Result<()> {
        ctx.exclusive()?.unload_now(world, save)
    }

    fn tick_time_left(&self, ctx: &mut CallCtx<'_, '_>, world: WorldHandle) -> Result<u64> {
        let own = ctx.world.as_deref().map(super::Owned::handle);
        let other = own.is_some_and(|w| (w.index, w.generation) != (world.index, world.generation));
        if ctx.thread || crate::scheduler::in_background() || other {
            return Err(Error::wrong_owner());
        }
        let server = self.inner.server().ok_or_else(Error::wrong_phase)?;
        server
            .tick_time_left(world, own.is_some())
            .map_err(Error::from)
    }

    fn open(&self, ctx: &mut CallCtx<'_, '_>, spec: &WorldCreate) -> Result<WorldHandle> {
        // SAFETY: the plugin's strings are valid for the call.
        let creator = unsafe { crate::WorldCreator::of_record(spec) }?;
        let create = spec.flags & world_create_flag::EXISTING == 0;
        let server = self.inner.server().ok_or_else(Error::wrong_phase)?;
        if let Some(worlds) = ctx.worlds.as_deref_mut() {
            return worlds
                .open_world(&creator, create)
                .map(|index| world_handle(server.api(), index));
        }
        // A world callback has no exclusive access: as `create`, the world is created now and
        // opens in the next global phase (Paper's createWorld returns the world there too).
        <dyn crate::api::Server as WorldsGlobal>::create(
            server.api(),
            &crate::api::Caller::new(self.plugin),
            spec,
        )
    }
}

impl crate::WorldCreator<'_> {
    /// The world `spec` describes. The record of an older plugin ends before the later fields:
    /// these are neither read nor missed.
    ///
    /// # Safety
    /// The record's strings are valid for `'a`.
    pub unsafe fn of_record<'a>(spec: &WorldCreate) -> Result<crate::WorldCreator<'a>> {
        use std::mem::offset_of;
        let covers = |end: usize| spec.size as usize >= end;
        if !covers(offset_of!(WorldCreate, dimension_type))
            || spec.environment > environment::THE_END
        {
            return Err(Error::invalid("invalid world record"));
        }
        // SAFETY: guaranteed by the caller.
        let text = |s: Str| unsafe { crate::api::record_str(s) };
        let flag = |flag: u32| spec.flags & flag != 0;
        let only_new = flag(world_create_flag::ONLY_NEW);
        if only_new && flag(world_create_flag::EXISTING | world_create_flag::REPLACE_GENERATOR) {
            return Err(Error::invalid(
                "ONLY_NEW creates a world, EXISTING and REPLACE_GENERATOR open one that is there",
            ));
        }
        Ok(crate::WorldCreator {
            name: text(spec.name)?,
            environment: spec.environment,
            generator: text(spec.generator)?,
            seed: flag(world_create_flag::SEED).then_some(spec.seed),
            structures: !flag(world_create_flag::NO_STRUCTURES),
            bonus_chest: flag(world_create_flag::BONUS_CHEST),
            // since 1.7
            dimension_type: if covers(offset_of!(WorldCreate, spawn)) {
                text(spec.dimension_type)?
            } else {
                ""
            },
            // since 1.9
            spawn: if covers(offset_of!(WorldCreate, spawn_yaw) + size_of::<f32>())
                && flag(world_create_flag::SPAWN)
            {
                // since 1.34
                let pitched = covers(offset_of!(WorldCreate, spawn_pitch) + size_of::<f32>());
                let pitch = if pitched { spec.spawn_pitch } else { 0.0 };
                let pos = [spec.spawn.x, spec.spawn.y, spec.spawn.z];
                Some((pos, [spec.spawn_yaw, pitch]))
            } else {
                None
            },
            // since 1.28
            generator_settings: if covers(
                offset_of!(WorldCreate, generator_settings) + size_of::<Str>(),
            ) {
                text(spec.generator_settings)?
            } else {
                ""
            },
            // since 1.32
            replaces: if !flag(world_create_flag::REPLACE_GENERATOR) {
                None
            } else if covers(offset_of!(WorldCreate, replaces) + size_of::<Str>()) {
                Some(text(spec.replaces)?)
            } else {
                Some("")
            },
            only_new,
            base: Self::base_of(spec.flags),
        })
    }

    /// The [`WorldCreator::base`] of a record's flags.
    pub fn base_of(flags: u32) -> &'static str {
        use soulshale_abi::worlds::world_create_flag as f;
        if flags & f::FLAT_BASE != 0 {
            "flat"
        } else if flags & f::AMPLIFIED_BASE != 0 {
            "amplified"
        } else if flags & f::LARGE_BIOMES_BASE != 0 {
            "large_biomes"
        } else {
            ""
        }
    }
}

/// `worlds.strike_lightning`, queued as [`super::entities::spawn_or_draft`]: the bolt's UUID is
/// one the world draws now, which the bolt gets when the strike applies.
pub(crate) fn strike_lightning_or_draft(
    raw: Ctx,
    world: WorldHandle,
    pos: Vec3,
    flags: u32,
) -> super::Result<Uuid> {
    super::write_behind::draft_or_queue(
        raw,
        super::Subject::World(world),
        |w| WorldsWrite::strike_lightning(w, world, pos, flags),
        |_, w| {
            if flags & !lightning_flag::VISUAL_ONLY != 0
                || ![pos.x, pos.y, pos.z].iter().all(|c| c.is_finite())
            {
                return Err(super::Error::invalid("invalid lightning strike"));
            }
            let bolt = w.new_uuid().ok_or_else(super::Error::wrong_owner)?;
            let write: super::write_behind::QueuedWrite =
                Box::new(move |w: &mut dyn super::World| {
                    w.strike_lightning_as(pos, flags, bolt).map(drop)
                });
            Ok((bolt, None, write))
        },
    )
}

/// `worlds.locate_structure`: on what the world publishes, without the world, when it can. A
/// search that marks what it finds (`skip_known`) is a write.
pub(crate) fn locate_structure_beside(
    raw: Ctx,
    world: WorldHandle,
    from: BlockPos,
    structure: &str,
    radius: i32,
    skip_known: bool,
) -> Result<StructureHit> {
    let subject = super::Subject::World(world);
    let mut hit = None;
    let mut search = |w: &mut dyn super::World| {
        let found = WorldsWrite::locate_structure(w, world, from, structure, radius, skip_known)?;
        hit = Some(found);
        Ok(())
    };
    super::with_context(raw, |ctx| {
        if !skip_known
            && let Some(result) = super::route::search_published(ctx, &subject, &mut search)
        {
            return result;
        }
        ctx.plugin
            .writes
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        super::on_owner(ctx, &subject, &mut search)
    })?;
    hit.ok_or_else(Error::unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The record of every version of `soulshale.worlds`, as long as it was then.
    #[test]
    fn a_world_record_of_any_length_gives_the_fields_it_has() {
        let mut spec = WorldCreate {
            size: 0,
            name: Str::new("Arena"),
            environment: environment::NORMAL,
            generator: Str::new("flat"),
            seed: 7,
            flags: world_create_flag::SEED
                | world_create_flag::SPAWN
                | world_create_flag::REPLACE_GENERATOR,
            dimension_type: Str::new("a:type"),
            spawn: Vec3 {
                x: 1.0,
                y: 2.0,
                z: 3.0,
            },
            spawn_yaw: 4.0,
            generator_settings: Str::new("{}"),
            replaces: Str::new("server"),
            spawn_pitch: 5.0,
        };
        // SAFETY: the strings are literals.
        let read = |spec: &WorldCreate| unsafe { crate::WorldCreator::of_record(spec) };
        let spawn = |pitch| Some(([1.0, 2.0, 3.0], [4.0, pitch]));
        for (size, dimension_type, spawn, generator_settings, replaces) in [
            (64, "", None, "", ""),
            (80, "a:type", None, "", ""),
            (112, "a:type", spawn(0.0), "", ""),
            (128, "a:type", spawn(0.0), "{}", ""),
            (144, "a:type", spawn(0.0), "{}", "server"),
            (152, "a:type", spawn(5.0), "{}", "server"),
            // A later version's.
            (160, "a:type", spawn(5.0), "{}", "server"),
        ] {
            spec.size = size;
            let world = read(&spec).unwrap();
            let found = (world.dimension_type, world.spawn, world.generator_settings);
            let expected = (dimension_type, spawn, generator_settings);
            assert_eq!(found, expected, "{size}");
            assert_eq!((world.name, world.seed), ("Arena", Some(7)), "{size}");
            assert_eq!(world.replaces, Some(replaces), "{size}");
        }
        // Creating only what is new and opening what is there exclude each other.
        for (flags, only_new) in [
            (world_create_flag::SEED, Some(false)),
            (world_create_flag::ONLY_NEW, Some(true)),
            (
                world_create_flag::ONLY_NEW | world_create_flag::EXISTING,
                None,
            ),
            (
                world_create_flag::ONLY_NEW | world_create_flag::REPLACE_GENERATOR,
                None,
            ),
        ] {
            spec.flags = flags;
            assert_eq!(read(&spec).ok().map(|w| w.only_new), only_new, "{flags}");
        }
        spec.size = 63;
        assert!(read(&spec).is_err());
    }
}
