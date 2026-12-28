//! [`NewWorld`]: an extra world to create or open.

use soulshale_abi::worlds::{WorldCreate, environment, world_create_flag};
use soulshale_abi::{self as abi, Vec3};

use crate::ctx::Ctx;
use crate::error::Result;
use crate::raw;
use crate::world::World;

/// An extra world to create, or to load when its folder holds one (which keeps its seed,
/// generator, dimension type and spawn).
///
/// ```no_run
/// # use soulshale_plugin::{NewWorld, prelude::*};
/// # fn f() -> Result<()> {
/// let arena = NewWorld::new("arena").generator("void").create()?;
/// # Ok(()) }
/// ```
#[derive(Clone, Copy, Debug)]
pub struct NewWorld<'a> {
    name: &'a str,
    environment: u32,
    generator: &'a str,
    seed: i64,
    flags: u32,
    dimension_type: &'a str,
    spawn: Vec3,
    spawn_yaw: f32,
    spawn_pitch: f32,
    generator_settings: &'a str,
    replaces: &'a str,
}

impl<'a> NewWorld<'a> {
    /// An overworld with Vanilla's generator and a random seed. `name` is its folder (letters,
    /// digits, `_`, `-`, `.`), or the key of a dimension in another namespace (`myplugin:sky`).
    #[must_use]
    pub const fn new(name: &'a str) -> NewWorld<'a> {
        NewWorld {
            name,
            environment: environment::NORMAL,
            generator: "",
            seed: 0,
            flags: 0,
            dimension_type: "",
            spawn: Vec3 {
                x: 0.0,
                y: 0.0,
                z: 0.0,
            },
            spawn_yaw: 0.0,
            spawn_pitch: 0.0,
            generator_settings: "",
            replaces: "",
        }
    }

    /// Its environment ([`abi::worlds::environment`]).
    #[must_use]
    pub const fn environment(mut self, environment: u32) -> NewWorld<'a> {
        self.environment = environment;
        self
    }

    /// Its generator: `normal`, `flat`, `void`, `amplified`, `large_biomes`,
    /// `single_biome_surface` (since `soulshale.worlds` 1.28), the key of a dimension whose
    /// generator it takes, or a plugin's (`plugin:<name>[:<id>]`).
    #[must_use]
    pub const fn generator(mut self, generator: &'a str) -> NewWorld<'a> {
        self.generator = generator;
        self
    }

    /// The settings of its generator as JSON ([`WorldCreate::generator_settings`]): the layers
    /// and the biome of a `flat` world in the form of Vanilla's `generator-settings`, the biome
    /// of a `single_biome_surface` one. A mistake in them is an error with its reason, and no
    /// world is created. Since `soulshale.worlds` 1.28; older servers ignore it.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{NewWorld, prelude::*};
    /// # fn f() -> Result<()> {
    /// let layers = r#"{"layers": [{"block": "bedrock", "height": 1}, {"block": "sand", "height": 9}],
    ///     "biome": "desert"}"#;
    /// NewWorld::new("dunes").generator("flat").generator_settings(layers).create()?;
    /// let desert = r#"{"biome": "minecraft:desert"}"#;
    /// NewWorld::new("desert").generator("single_biome_surface").generator_settings(desert).create()?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn generator_settings(mut self, json: &'a str) -> NewWorld<'a> {
        self.generator_settings = json;
        self
    }

    /// Its seed.
    #[must_use]
    pub const fn seed(mut self, seed: i64) -> NewWorld<'a> {
        self.seed = seed;
        self.flags |= world_create_flag::SEED;
        self
    }

    /// Its dimension type, a data pack's key, instead of its environment's.
    #[must_use]
    pub const fn dimension_type(mut self, dimension_type: &'a str) -> NewWorld<'a> {
        self.dimension_type = dimension_type;
        self
    }

    /// Its spawn point, instead of searching one: creating it then generates no chunks.
    #[must_use]
    pub const fn spawn(mut self, pos: Vec3, yaw: f32) -> NewWorld<'a> {
        self.spawn = pos;
        self.spawn_yaw = yaw;
        self.flags |= world_create_flag::SPAWN;
        self
    }

    /// The pitch at the spawn point of [`Self::spawn`]: -90 looks up, 90 down. Since
    /// `soulshale.worlds` 1.34; older servers ignore it and look straight ahead.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{NewWorld, prelude::*};
    /// # fn f(pos: Vec3) -> Result<()> {
    /// NewWorld::new("arena").spawn(pos, 90.0).spawn_pitch(20.0).create()?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn spawn_pitch(mut self, pitch: f32) -> NewWorld<'a> {
        self.spawn_pitch = pitch;
        self
    }

    /// A new world gets a bonus chest near the spawn it searches (none with [`Self::spawn`]).
    /// Since `soulshale.worlds` 1.25; older servers ignore it.
    #[must_use]
    pub const fn bonus_chest(mut self) -> NewWorld<'a> {
        self.flags |= world_create_flag::BONUS_CHEST;
        self
    }

    /// [`Self::generator`], a plugin's, takes an existing world that is not loaded over from the
    /// generator `from`, as the world stores it ([`WorldCreate::replaces`]): `bukkit:<Plugin>[:<id>]`,
    /// `plugin:<name>[:<id>]`, or `server` for the server's own. An empty `from` replaces only a
    /// generator that is missing. Since `soulshale.worlds` 1.32; older servers ignore it, and the
    /// world keeps its generator.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{NewWorld, prelude::*};
    /// # fn f() -> Result<()> {
    /// NewWorld::new("plots")
    ///     .generator("plugin:myplots")
    ///     .replace_generator("bukkit:OldPlots")
    ///     .create()?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn replace_generator(mut self, from: &'a str) -> NewWorld<'a> {
        self.replaces = from;
        self.flags |= world_create_flag::REPLACE_GENERATOR;
        self
    }

    /// Only creates: an error, and nothing is touched, when there is a world or any folder under
    /// the name ([`world_create_flag::ONLY_NEW`]). Of several calls at the same moment one creates
    /// the world. Since `soulshale.worlds` 1.33.
    ///
    /// ```no_run
    /// # use soulshale_plugin::{NewWorld, prelude::*};
    /// # fn f() -> Result<()> {
    /// let arena = NewWorld::new("arena").generator("void").only_new().create()?;
    /// # Ok(()) }
    /// ```
    #[must_use]
    pub const fn only_new(mut self) -> NewWorld<'a> {
        self.flags |= world_create_flag::ONLY_NEW;
        self
    }

    /// Further flags of [`abi::worlds::world_create_flag`] (`NO_STRUCTURES`, `EXISTING`, …).
    #[must_use]
    pub const fn flags(mut self, flags: u32) -> NewWorld<'a> {
        self.flags |= flags;
        self
    }

    /// Creates or loads it; it is ready in the next tick
    /// ([`event::WorldLoad`](crate::event::WorldLoad)), or when its files are converted;
    /// [`event::WorldLoadFailed`](crate::event::WorldLoadFailed) tells why it could not be loaded.
    pub fn create(&self) -> Result<World> {
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::worlds::create(&self.raw()) }.map(World)
    }

    /// [`NewWorld::create`] that opens the world before it returns, so an exclusive context can
    /// use it at once. In another context it is `create`.
    pub fn open(&self, ctx: &Ctx<'_>) -> Result<World> {
        // SAFETY: every pointer in the record is borrowed for the call.
        unsafe { raw::worlds::open(ctx, &self.raw()) }.map(World)
    }

    fn raw(&self) -> WorldCreate {
        WorldCreate {
            size: abi::size_of::<WorldCreate>(),
            name: abi::Str::new(self.name),
            environment: self.environment,
            generator: abi::Str::new(self.generator),
            seed: self.seed,
            flags: self.flags,
            dimension_type: abi::Str::new(self.dimension_type),
            spawn: self.spawn,
            spawn_yaw: self.spawn_yaw,
            generator_settings: abi::Str::new(self.generator_settings),
            replaces: abi::Str::new(self.replaces),
            spawn_pitch: self.spawn_pitch,
        }
    }
}
