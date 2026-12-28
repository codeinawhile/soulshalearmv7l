use soulshale_base::Vec3;
use soulshale_platform::time::Instant;
use soulshale_protocol::text::Component;

/// The connection must be closed with this reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Kick {
    pub reason: Box<Component>,
    /// The cause plugins hear before the player leaves (`crate::hooks::codes::kick_cause`);
    /// `None` when they hear nothing, or heard of the kick already.
    pub cause: Option<u32>,
}

/// Per-connection movement state.
#[derive(Clone, Debug)]
pub struct Movement {
    pub(crate) first_good: Vec3,
    pub(crate) last_good: Vec3,
    pub(crate) received_move_packets: i32,
    pub(crate) known_move_packets: i32,
    pub(crate) received_position_this_tick: bool,
    /// Consecutive ticks with positions cancelled by packet listeners.
    pub(crate) dropped_position_ticks: u8,
    pub(crate) tick_count: i32,
    /// `lastSupportedBlocksSend`: the tick the blocks below the player were last sent again.
    pub(crate) last_supported_blocks_send: i32,
    pub(crate) awaiting_teleport: i32,
    /// Where the last teleport put the player, and how it looked then (yaw, pitch).
    pub(crate) placed: (Vec3, f32, f32),
    pub(crate) awaiting_position: Option<Vec3>,
    pub(crate) awaiting_teleport_time: i32,
    /// `ServerPlayer.isChangingDimension`: set by a teleport into another dimension, cleared
    /// when the client accepts a teleport (`hasChangedDimension`).
    pub(crate) changing_dimension: bool,
    pub(crate) client_loaded_timeout: i32,
    pub(crate) waiting_for_respawn: bool,
    /// The ticks plugins still wait for the client to load its world: Paper's
    /// `clientLoadedTimeoutTimer`, which also restarts when the player changes dimension
    /// (Vanilla's `client_loaded_timeout` does so only with Paper plugins on the server).
    pub(crate) load_event_timeout: i32,
    /// The client loaded its world (`false`) or the wait for it ended (`true`) since the
    /// plugins heard of it last (Paper's `PlayerClientLoadedWorldEvent`).
    pub(crate) loaded_event: Option<bool>,
    /// Moves accepted since the caller took them last (for fall damage and exhaustion).
    pub moves: Vec<crate::state::survival::player::MoveRecord>,
    /// The body before each movement packet of this tick, with the packet's arrival
    /// ([`soulshale_protocol::Inbound::seq`]): a player dies where the killing packet found it.
    pub(crate) before_moves: Vec<(u64, Body)>,
    /// The player rides a vehicle (`isPassenger`): moves only turn it, the vehicle places it.
    pub passenger: bool,
    /// `lastKnownClientMovement`: the last move of this client tick, zero after a client tick
    /// without one (`getKnownMovement`).
    pub known_movement: Vec3,
    /// `ServerPlayer.getKnownMovement` of a passenger that does not steer its vehicle: the
    /// vehicle's, taken before the player's `aiStep` ([`crate::survival::note_vehicle_movement`]).
    pub vehicle_movement: Option<Vec3>,
    /// `vehicleFirstGood`: the vehicle the player steered this tick and where its first move
    /// found it.
    pub(crate) vehicle_start: Option<(soulshale_world::entity::EntityId, Vec3)>,
    pub(crate) received_movement_this_tick: bool,
    /// `ServerChunkCache.move(player)` is due: the server took a move of the client (or a
    /// vehicle move, or a spectator's camera moved it). The player's chunk tickets follow it
    /// then, and every entity is checked against it again (`TrackedEntity.updatePlayer`);
    /// the world clears it after its entity tracking.
    pub chunk_move: bool,
    /// `movementThisTick`: the moves `Entity.move` made since the player's last tick, for
    /// the blocks on their way (`applyEffectsFromBlocks`).
    pub path: Vec<crate::state::motion::Movement>,
    /// `stuckSpeedMultiplier`: a cobweb, sweet berry bush or powder snow the player's tick
    /// found it in slows the next `Entity.move`, of a move packet or of the server's own
    /// travel ([`Self::take_stuck`]).
    pub stuck: Vec3,
    /// The warnings the player's packets cause (Vanilla logs every one).
    pub warnings: soulshale_base::log_limit::LogLimit,
    /// Move packets the client may still send in real time (`movement.too-fast-lag-compensation`):
    /// one per 50 ms since `lag_clock`, at most [`LAG_BURST_PACKETS`].
    pub(crate) lag_allowance: u32,
    pub(crate) lag_clock: Option<Instant>,
    /// The floating state for the kick for floating too long.
    pub floating: crate::state::player::floating::Floating,
}

impl Movement {
    /// The body as the packet that arrived at `at` found it, if later moves of the tick have
    /// changed it since: attacks run after all of the tick's packets.
    pub(crate) fn body_found_by(&self, at: Option<u64>) -> Option<&Body> {
        let at = at?;
        let mut moves = self.before_moves.iter();
        moves.find(|(arrived, _)| *arrived > at).map(|(_, b)| b)
    }
}

/// The movement-related state of the player's entity as the handlers see it. The caller copies
/// it from the entity store before handling packets and writes changed values back.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Body {
    /// Position.
    pub pos: Vec3,
    /// Velocity (`getDeltaMovement`).
    pub velocity: Vec3,
    /// Yaw in degrees.
    pub y_rot: f32,
    /// Pitch in degrees, -90..=90.
    pub x_rot: f32,
    /// On ground as reported by the client.
    pub on_ground: bool,
    /// Horizontal collision as reported by the client.
    pub horizontal_collision: bool,
    /// Gliding with an elytra.
    pub fall_flying: bool,
}
