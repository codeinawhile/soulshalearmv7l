//! Adding entities of each kind to a world, with (`spawn_*`) or without (`make_*`) the
//! announcement to the plugins.

use soulshale_base::Vec3;
use soulshale_data::entity::ids;
use soulshale_world::entity::{EntityId, NetworkId, NewEntity, Rotation};

use super::{FallingBlockData, PrimedTntData};
use crate::experience_orb::ExperienceOrbData;
use crate::item_entity::ItemData;
use crate::mob::boss::special::SpecialData;
use crate::mob::projectile::ArrowData;
use crate::state::{Entities, MobData};

impl Entities {
    /// Adds an item entity (`new ItemEntity`): a random yaw like Vanilla's constructor.
    #[allow(clippy::too_many_arguments, reason = "split borrows of world state")]
    pub fn spawn_item<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        network_id: NetworkId,
        uuid: u128,
        pos: Vec3,
        velocity: Vec3,
        y_rot: f32,
        data: ItemData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_item(network_id, uuid, pos, velocity, y_rot, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Entities::spawn_item`] before the item is announced as added to the world.
    pub fn make_item(
        &mut self,
        network_id: NetworkId,
        uuid: u128,
        pos: Vec3,
        velocity: Vec3,
        y_rot: f32,
        data: ItemData,
    ) -> EntityId {
        let mut new = NewEntity::new(ids::ITEM, network_id, uuid, pos);
        new.velocity = velocity;
        new.rot = Rotation {
            y_rot,
            x_rot: 0.0,
            y_head_rot: y_rot,
        };
        self.spawn_with(new, |kinds, id| kinds.items.push(id, data))
    }

    /// Adds a falling block entity.
    pub fn spawn_falling_block<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: FallingBlockData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_falling_block(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_falling_block`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_falling_block(&mut self, new: NewEntity, data: FallingBlockData) -> EntityId {
        self.spawn_with(new, |kinds, id| kinds.falling_blocks.push(id, data))
    }

    /// Adds a mob.
    pub fn spawn_mob<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: MobData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_mob(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_mob`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_mob(&mut self, new: NewEntity, mut data: MobData) -> EntityId {
        crate::effect::living::enter_world(&mut data, &self.limits);
        let network_id = new.network_id.0;
        let parts = if data.kind == crate::mob::Kind::EnderDragon {
            8
        } else {
            0
        };
        let waypoint = crate::effect::living::has_waypoint_range(&data);
        let id = self.spawn_with(new, |kinds, id| kinds.mobs.push(id, data));
        if waypoint {
            self.waypoint_mobs.insert(id);
        }
        self.by_network_id.insert(network_id, id);
        for i in 1..=parts {
            self.by_network_id.insert(network_id.wrapping_add(i), id);
        }
        id
    }

    /// Adds an arrow.
    pub fn spawn_arrow<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: ArrowData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_arrow(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_arrow`] of an arrow whose shot plugins may still stop: the caller announces
    /// it (`added_to_world`) once it flies.
    pub fn make_arrow(&mut self, new: NewEntity, data: ArrowData) -> EntityId {
        self.spawn_with(new, |kinds, id| kinds.arrows.push(id, data))
    }

    /// Adds a projectile of the missile store.
    pub fn spawn_missile<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: crate::mob::missile::MissileData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_missile(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_missile`] of a projectile whose shot plugins may still stop, as
    /// [`Self::make_arrow`].
    pub fn make_missile(
        &mut self,
        new: NewEntity,
        data: crate::mob::missile::MissileData,
    ) -> EntityId {
        let network_id = new.network_id.0;
        let id = self.spawn_with(new, |kinds, id| kinds.missiles.push(id, data));
        // Players hit fireballs, wind charges and shulker bullets.
        self.by_network_id.insert(network_id, id);
        id
    }

    /// Adds a special entity (see [`crate::mob::boss::special`]).
    pub fn spawn_special<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: SpecialData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_special(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_special`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_special(&mut self, new: NewEntity, data: SpecialData) -> EntityId {
        let network_id = new.network_id.0;
        let id = self.spawn_with(new, |kinds, id| kinds.specials.push(id, data));
        // End crystals are attacked by players.
        self.by_network_id.insert(network_id, id);
        id
    }

    /// Adds a primed TNT entity.
    pub fn spawn_primed_tnt<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: PrimedTntData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_primed_tnt(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_primed_tnt`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_primed_tnt(&mut self, new: NewEntity, data: PrimedTntData) -> EntityId {
        self.spawn_with(new, |kinds, id| kinds.primed_tnts.push(id, data))
    }

    /// Adds an area effect cloud.
    pub fn spawn_cloud<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: crate::effect::cloud::CloudData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_cloud(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_cloud`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_cloud(
        &mut self,
        new: NewEntity,
        data: crate::effect::cloud::CloudData,
    ) -> EntityId {
        self.spawn_with(new, |kinds, id| kinds.clouds.push(id, data))
    }

    /// Adds an experience orb.
    pub fn spawn_experience_orb<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: ExperienceOrbData,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_experience_orb(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_experience_orb`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_experience_orb(&mut self, new: NewEntity, data: ExperienceOrbData) -> EntityId {
        self.spawn_with(new, |kinds, id| kinds.experience_orbs.push(id, data))
    }

    /// Adds a decoration entity (players hit and use them by network id).
    pub fn spawn_decor<'a>(
        &mut self,
        level: impl Into<Option<&'a crate::state::Level>>,
        new: NewEntity,
        data: crate::decoration::Decor,
    ) -> EntityId {
        let level = level.into();
        let id = self.make_decor(new, data);
        crate::gameplay_actions::added_to_world(level, self, id);
        id
    }

    /// [`Self::spawn_decor`] before it is announced as added to the world
    /// ([`crate::state::Level::added`]).
    pub fn make_decor(&mut self, new: NewEntity, data: crate::decoration::Decor) -> EntityId {
        let network_id = new.network_id.0;
        let id = self.spawn_with(new, |kinds, id| kinds.decor.push(id, data));
        self.by_network_id.insert(network_id, id);
        id
    }
}
