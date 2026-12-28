//! Generated from the ABI's definition of the events by `tests/generated.rs`: do not edit.

#![allow(clippy::doc_markdown, reason = "the documentation is the definition's")]
#![allow(clippy::wildcard_imports, reason = "every record of the events")]

use soulshale_abi as abi;

use super::EventKind;
use super::records::*;

///  A player's menu opens (`MenuEvent`); cancellable: it stays closed.
#[derive(Debug)]
pub enum InventoryOpen {}

impl EventKind for InventoryOpen {
    const KIND: u32 = abi::events::event::INVENTORY_OPEN;
    type Event<'a> = MenuEvent<'a>;
}

///  A player clicks in its open menu (`ClickEvent`); cancellable: nothing changes
///  and the client is corrected.
#[derive(Debug)]
pub enum InventoryClick {}

impl EventKind for InventoryClick {
    const KIND: u32 = abi::events::event::INVENTORY_CLICK;
    type Event<'a> = ClickEvent<'a>;
}

///  A player drags its cursor stack over slots (`DragEvent`); cancellable.
#[derive(Debug)]
pub enum InventoryDrag {}

impl EventKind for InventoryDrag {
    const KIND: u32 = abi::events::event::INVENTORY_DRAG;
    type Event<'a> = DragEvent<'a>;
}

///  A player's menu closed (`MenuEvent`). Since 1.11
///  also when the player closes its own inventory (container 0,
///  `minecraft:inventory`, flag `CLIENT`).
#[derive(Debug)]
pub enum InventoryClose {}

impl EventKind for InventoryClose {
    const KIND: u32 = abi::events::event::INVENTORY_CLOSE;
    type Event<'a> = MenuEvent<'a>;
}

///  A crafting grid's result is computed (`CraftPrepareEvent`).
#[derive(Debug)]
pub enum CraftPrepare {}

impl EventKind for CraftPrepare {
    const KIND: u32 = abi::events::event::CRAFT_PREPARE;
    type Event<'a> = CraftPrepareEvent<'a>;
}

///  A player takes a crafting result (`CraftEvent`); cancellable.
#[derive(Debug)]
pub enum CraftItem {}

impl EventKind for CraftItem {
    const KIND: u32 = abi::events::event::CRAFT_ITEM;
    type Event<'a> = CraftEvent<'a>;
}

///  An anvil's result is computed (`AnvilPrepareEvent`).
#[derive(Debug)]
pub enum AnvilPrepare {}

impl EventKind for AnvilPrepare {
    const KIND: u32 = abi::events::event::ANVIL_PREPARE;
    type Event<'a> = AnvilPrepareEvent<'a>;
}

///  A furnace, smoker or blast furnace finishes an item (`SmeltEvent`);
///  cancellable.
#[derive(Debug)]
pub enum FurnaceSmelt {}

impl EventKind for FurnaceSmelt {
    const KIND: u32 = abi::events::event::FURNACE_SMELT;
    type Event<'a> = SmeltEvent<'a>;
}

///  A furnace starts burning fuel (`FuelBurnEvent`); cancellable.
#[derive(Debug)]
pub enum FurnaceBurn {}

impl EventKind for FurnaceBurn {
    const KIND: u32 = abi::events::event::FURNACE_BURN;
    type Event<'a> = FuelBurnEvent<'a>;
}

///  A player takes results out of a furnace (`FurnaceExtractEvent`).
#[derive(Debug)]
pub enum FurnaceExtract {}

impl EventKind for FurnaceExtract {
    const KIND: u32 = abi::events::event::FURNACE_EXTRACT;
    type Event<'a> = FurnaceExtractEvent<'a>;
}

///  A hopper, hopper minecart or dropper moves an item, since 1.72 also a crafter what it
///  crafted, since 1.75 also a copper golem, since 1.102 also a jukebox that swaps its disc
///  with the chest above (`ItemMoveEvent`); cancellable.
#[derive(Debug)]
pub enum InventoryMoveItem {}

impl EventKind for InventoryMoveItem {
    const KIND: u32 = abi::events::event::INVENTORY_MOVE_ITEM;
    type Event<'a> = ItemMoveEvent<'a>;
}

///  A player enchants an item at an enchanting table (`EnchantEvent`); cancellable:
///  no level or lapis lazuli is taken. Also in a menu a plugin opened.
#[derive(Debug)]
pub enum EnchantItem {}

impl EventKind for EnchantItem {
    const KIND: u32 = abi::events::event::ENCHANT_ITEM;
    type Event<'a> = EnchantEvent<'a>;
}

///  A brewing stand finishes brewing (`BrewEvent`); cancellable.
#[derive(Debug)]
pub enum Brew {}

impl EventKind for Brew {
    const KIND: u32 = abi::events::event::BREW;
    type Event<'a> = BrewEvent<'a>;
}

///  Since 1.5. A smithing table, grindstone, stonecutter, loom or cartography table
///  computed its result (`ResultPrepareEvent`).
#[derive(Debug)]
pub enum PrepareResult {}

impl EventKind for PrepareResult {
    const KIND: u32 = abi::events::event::PREPARE_RESULT;
    type Event<'a> = ResultPrepareEvent<'a>;
}

///  Since 1.5. An enchanting table computed its offers for an item
///  (`EnchantPrepareEvent`); cancellable: no
///  offers. Also in a menu a plugin opened, and already cancelled for an item that
///  cannot be enchanted (again).
#[derive(Debug)]
pub enum EnchantPrepare {}

impl EventKind for EnchantPrepare {
    const KIND: u32 = abi::events::event::ENCHANT_PREPARE;
    type Event<'a> = EnchantPrepareEvent<'a>;
}

///  Since 1.5. A furnace, smoker or blast furnace starts cooking an item
///  (`CookStartEvent`).
#[derive(Debug)]
pub enum FurnaceStartSmelt {}

impl EventKind for FurnaceStartSmelt {
    const KIND: u32 = abi::events::event::FURNACE_START_SMELT;
    type Event<'a> = CookStartEvent<'a>;
}

///  Since 1.5. A campfire starts cooking an item
///  (`CookStartEvent`).
#[derive(Debug)]
pub enum CampfireStart {}

impl EventKind for CampfireStart {
    const KIND: u32 = abi::events::event::CAMPFIRE_START;
    type Event<'a> = CookStartEvent<'a>;
}

///  Since 1.5. A brewing stand starts brewing
///  (`CookStartEvent`).
#[derive(Debug)]
pub enum BrewingStart {}

impl EventKind for BrewingStart {
    const KIND: u32 = abi::events::event::BREWING_START;
    type Event<'a> = CookStartEvent<'a>;
}

///  Since 1.5. A campfire finishes cooking an item
///  (`SmeltEvent`); cancellable: the item stays.
#[derive(Debug)]
pub enum CampfireCook {}

impl EventKind for CampfireCook {
    const KIND: u32 = abi::events::event::CAMPFIRE_COOK;
    type Event<'a> = SmeltEvent<'a>;
}

///  Since 1.5. A brewing stand is about to take fuel
///  (`BrewFuelEvent`); cancellable.
#[derive(Debug)]
pub enum BrewingFuel {}

impl EventKind for BrewingFuel {
    const KIND: u32 = abi::events::event::BREWING_FUEL;
    type Event<'a> = BrewFuelEvent<'a>;
}

///  Since 1.5. A hopper or hopper minecart is about to pick up an item entity
///  (`ContainerPickupEvent`); cancellable.
#[derive(Debug)]
pub enum InventoryPickupItem {}

impl EventKind for InventoryPickupItem {
    const KIND: u32 = abi::events::event::INVENTORY_PICKUP_ITEM;
    type Event<'a> = ContainerPickupEvent<'a>;
}

///  Since 1.5. A hopper looks for the container it pulls from or pushes into
///  (`HopperSearchEvent`).
#[derive(Debug)]
pub enum HopperSearch {}

impl EventKind for HopperSearch {
    const KIND: u32 = abi::events::event::HOPPER_SEARCH;
    type Event<'a> = HopperSearchEvent<'a>;
}

///  Since 1.5. A crafter is about to craft
///  (`CrafterCraftEvent`); cancellable.
#[derive(Debug)]
pub enum CrafterCraft {}

impl EventKind for CrafterCraft {
    const KIND: u32 = abi::events::event::CRAFTER_CRAFT;
    type Event<'a> = CrafterCraftEvent<'a>;
}

///  Since 1.5. A creative player sets a slot of its inventory
///  (`CreativeSlotEvent`); cancellable.
#[derive(Debug)]
pub enum InventoryCreative {}

impl EventKind for InventoryCreative {
    const KIND: u32 = abi::events::event::INVENTORY_CREATIVE;
    type Event<'a> = CreativeSlotEvent<'a>;
}

///  Since 1.5. A player selects a trade in a merchant menu
///  (`TradeSelectEvent`); cancellable.
#[derive(Debug)]
pub enum TradeSelect {}

impl EventKind for TradeSelect {
    const KIND: u32 = abi::events::event::TRADE_SELECT;
    type Event<'a> = TradeSelectEvent<'a>;
}

///  Since 1.5. A player is about to trade with a villager, a wandering trader or a
///  plugin's merchant (`PlayerTradeEvent`); cancellable.
#[derive(Debug)]
pub enum PlayerTrade {}

impl EventKind for PlayerTrade {
    const KIND: u32 = abi::events::event::PLAYER_TRADE;
    type Event<'a> = PlayerTradeEvent<'a>;
}

///  Since 1.5. A merchant is about to get a new trade
///  (`TradeEvent`); cancellable.
#[derive(Debug)]
pub enum VillagerAcquireTrade {}

impl EventKind for VillagerAcquireTrade {
    const KIND: u32 = abi::events::event::VILLAGER_ACQUIRE_TRADE;
    type Event<'a> = TradeEvent<'a>;
}

///  Since 1.5. A villager is about to restock a trade
///  (`TradeEvent`); cancellable.
#[derive(Debug)]
pub enum VillagerReplenishTrade {}

impl EventKind for VillagerReplenishTrade {
    const KIND: u32 = abi::events::event::VILLAGER_REPLENISH_TRADE;
    type Event<'a> = TradeEvent<'a>;
}

///  Since 1.5. A slot of a player's inventory changed
///  (`SlotChangeEvent`). A menu that opens reports
///  every filled slot of the inventory it shows, with an empty old stack; one a
///  plugin opened does with `broadcast_changes` or the player's next tick.
#[derive(Debug)]
pub enum InventorySlotChange {}

impl EventKind for InventorySlotChange {
    const KIND: u32 = abi::events::event::INVENTORY_SLOT_CHANGE;
    type Event<'a> = SlotChangeEvent<'a>;
}

///  Since 1.5. A player's armour changed (`SlotChangeEvent`).
#[derive(Debug)]
pub enum ArmorChange {}

impl EventKind for ArmorChange {
    const KIND: u32 = abi::events::event::ARMOR_CHANGE;
    type Event<'a> = SlotChangeEvent<'a>;
}

///  Since 1.5. A player is about to unlock a recipe
///  (`RecipeDiscoverEvent`); cancellable.
#[derive(Debug)]
pub enum RecipeDiscover {}

impl EventKind for RecipeDiscover {
    const KIND: u32 = abi::events::event::RECIPE_DISCOVER;
    type Event<'a> = RecipeDiscoverEvent<'a>;
}

///  Since 1.5. A player selects a stonecutter recipe or a loom pattern
///  (`MenuSelectEvent`); cancellable.
#[derive(Debug)]
pub enum MenuSelect {}

impl EventKind for MenuSelect {
    const KIND: u32 = abi::events::event::MENU_SELECT;
    type Event<'a> = MenuSelectEvent<'a>;
}

///  Since 1.5. A player confirms the effects of a beacon
///  (`BeaconEffectEvent`); cancellable.
#[derive(Debug)]
pub enum BeaconEffect {}

impl EventKind for BeaconEffect {
    const KIND: u32 = abi::events::event::BEACON_EFFECT;
    type Event<'a> = BeaconEffectEvent<'a>;
}

///  Since 1.5. A player selects an item in a bundle
///  (`BundleSelectEvent`).
#[derive(Debug)]
pub enum BundleSelect {}

impl EventKind for BundleSelect {
    const KIND: u32 = abi::events::event::BUNDLE_SELECT;
    type Event<'a> = BundleSelectEvent<'a>;
}

///  Since 1.5. Using an anvil is about to damage it
///  (`AnvilDamageEvent`); cancellable.
#[derive(Debug)]
pub enum AnvilDamage {}

impl EventKind for AnvilDamage {
    const KIND: u32 = abi::events::event::ANVIL_DAMAGE;
    type Event<'a> = AnvilDamageEvent<'a>;
}

///  Since 1.5. A player is about to take the book from a lectern
///  (`LecternEvent`); cancellable. Also in a menu a
///  plugin opened.
#[derive(Debug)]
pub enum LecternTake {}

impl EventKind for LecternTake {
    const KIND: u32 = abi::events::event::LECTERN_TAKE;
    type Event<'a> = LecternEvent<'a>;
}

///  Since 1.5. A player is about to put a book on a lectern
///  (`LecternEvent`); cancellable.
#[derive(Debug)]
pub enum LecternInsert {}

impl EventKind for LecternInsert {
    const KIND: u32 = abi::events::event::LECTERN_INSERT;
    type Event<'a> = LecternEvent<'a>;
}

///  Since 1.5. A player turns a lectern's page
///  (`LecternEvent`); cancellable. Also in a menu a
///  plugin opened.
#[derive(Debug)]
pub enum LecternPage {}

impl EventKind for LecternPage {
    const KIND: u32 = abi::events::event::LECTERN_PAGE;
    type Event<'a> = LecternEvent<'a>;
}

///  Since 1.39. A merchant menu computed its result
///  (`ResultPrepareEvent`, `menu_type`
///  `minecraft:merchant`; the result is only to read).
#[derive(Debug)]
pub enum TradeResultUpdate {}

impl EventKind for TradeResultUpdate {
    const KIND: u32 = abi::events::event::TRADE_RESULT_UPDATE;
    type Event<'a> = ResultPrepareEvent<'a>;
}

///  Since 1.43. A player is about to open the menu of a block that can be locked,
///  or a plugin opens it for them
///  (`MenuLockEvent`): once for each half of a
///  chest, the second only when the first may open.
#[derive(Debug)]
pub enum MenuLock {}

impl EventKind for MenuLock {
    const KIND: u32 = abi::events::event::MENU_LOCK;
    type Event<'a> = MenuLockEvent<'a>;
}

///  Since 1.63. A player crafted a stack in a crafting table or its own grid
///  (`PlayerItemEvent`: the stack, to read): during
///  the click `CRAFT_ITEM` asked about, once per craft of a shift-click, once more
///  for the part of a stack that found no room.
#[derive(Debug)]
pub enum ItemCrafted {}

impl EventKind for ItemCrafted {
    const KIND: u32 = abi::events::event::ITEM_CRAFTED;
    type Event<'a> = PlayerItemEvent<'a>;
}

///  Since 1.65. A furnace or grindstone is about to drop experience no
///  `FURNACE_EXTRACT` tells about: a furnace that is broken or whose result a number
///  key takes, a grindstone whose result a player takes
///  (`BlockExpEvent`).
#[derive(Debug)]
pub enum BlockExp {}

impl EventKind for BlockExp {
    const KIND: u32 = abi::events::event::BLOCK_EXP;
    type Event<'a> = BlockExpEvent<'a>;
}

///  A chunk was loaded (`ChunkEvent`). Its entities are
///  in the world already, and its `ENTITIES_LOAD` comes right after this event. Only
///  for a chunk the game loads in the middle of an entity's own action do both come
///  later: the entities and `ENTITIES_LOAD` at the end of this or the next tick.
///  Handlers write its blocks, block entities and entities at once: the
///  place to furnish a chunk that was generated now, as a task they schedule may run after
///  the chunk has unloaded again.
#[derive(Debug)]
pub enum ChunkLoad {}

impl EventKind for ChunkLoad {
    const KIND: u32 = abi::events::event::CHUNK_LOAD;
    type Event<'a> = ChunkEvent<'a>;
}

///  A chunk is about to be unloaded (`ChunkEvent`).
#[derive(Debug)]
pub enum ChunkUnload {}

impl EventKind for ChunkUnload {
    const KIND: u32 = abi::events::event::CHUNK_UNLOAD;
    type Event<'a> = ChunkEvent<'a>;
}

///  A world is about to be saved (`WorldEvent`).
#[derive(Debug)]
pub enum WorldSave {}

impl EventKind for WorldSave {
    const KIND: u32 = abi::events::event::WORLD_SAVE;
    type Event<'a> = WorldEvent<'a>;
}

///  A world's weather is about to change (`WeatherChangeEvent`); cancellable.
#[derive(Debug)]
pub enum WeatherChange {}

impl EventKind for WeatherChange {
    const KIND: u32 = abi::events::event::WEATHER_CHANGE;
    type Event<'a> = WeatherChangeEvent<'a>;
}

///  A world's time is about to skip ahead by sleeping (`TimeSkipEvent`);
///  cancellable.
#[derive(Debug)]
pub enum TimeSkip {}

impl EventKind for TimeSkip {
    const KIND: u32 = abi::events::event::TIME_SKIP;
    type Event<'a> = TimeSkipEvent<'a>;
}

///  A portal is about to be created (`PortalCreateEvent`); cancellable.
///  A nether portal, lit by fire or made for a traveller. Since 1.77 also the exit portal
///  of the End (`PortalCreateEvent::kind` is
///  `END`), each time the dragon fight places it: closed when the End is first entered
///  and when the dragon is respawned, open when the dragon dies and when a respawn is
///  broken off. Not when a plugin places it (`GENERATE_PORTAL`).
///
///  Cancelled, no block of the exit portal changes, and the fight goes on: a killed
///  dragon still leaves its gateway and egg. The server does not try again, not after a
///  restart either. The portal's place stays known, so four crystals around it respawn
///  the dragon, which asks again. Until then players leave the End only by other means. A
///  handler that panics does not cancel the exit portal, unlike a nether portal.
///
///  The exit portal is told only to a plugin that asked for `soulshale.events` 1.77 or
///  newer (`min_minor` of `HostRoot::interface`) before it added the
///  handler: an older one would take it for a nether portal and could refuse the way
///  out of the End.
#[derive(Debug)]
pub enum PortalCreate {}

impl EventKind for PortalCreate {
    const KIND: u32 = abi::events::event::PORTAL_CREATE;
    type Event<'a> = PortalCreateEvent<'a>;
}

///  A world was loaded (`WorldLoadEvent`).
#[derive(Debug)]
pub enum WorldLoad {}

impl EventKind for WorldLoad {
    const KIND: u32 = abi::events::event::WORLD_LOAD;
    type Event<'a> = WorldLoadEvent<'a>;
}

///  An extra world is about to be unloaded (`WorldLoadEvent`); cancellable: it
///  stays loaded.
#[derive(Debug)]
pub enum WorldUnload {}

impl EventKind for WorldUnload {
    const KIND: u32 = abi::events::event::WORLD_UNLOAD;
    type Event<'a> = WorldLoadEvent<'a>;
}

///  A world's overload regulator changed its level (`OverloadEvent`).
#[derive(Debug)]
pub enum WorldOverload {}

impl EventKind for WorldOverload {
    const KIND: u32 = abi::events::event::WORLD_OVERLOAD;
    type Event<'a> = OverloadEvent<'a>;
}

///  Since 1.7. A game event (vibration) is about to be sent out
///  (`GameSignalEvent`); cancellable. Very frequent.
#[derive(Debug)]
pub enum GenericGameEvent {}

impl EventKind for GenericGameEvent {
    const KIND: u32 = abi::events::event::GENERIC_GAME_EVENT;
    type Event<'a> = GameSignalEvent<'a>;
}

///  Since 1.7. A loot table is about to fill a container
///  (`LootEvent`); cancellable: it stays empty. The loot
///  is as the table gave it, before it is split over the empty slots. The slots of
///  that container are written at once: the loot goes next to what a handler puts
///  there. So is the inventory of the player who opens it.
#[derive(Debug)]
pub enum LootGenerate {}

impl EventKind for LootGenerate {
    const KIND: u32 = abi::events::event::LOOT_GENERATE;
    type Event<'a> = LootEvent<'a>;
}

///  Since 1.7. A world's spawn point changed (`SpawnChangeEvent`).
#[derive(Debug)]
pub enum SpawnChange {}

impl EventKind for SpawnChange {
    const KIND: u32 = abi::events::event::SPAWN_CHANGE;
    type Event<'a> = SpawnChangeEvent<'a>;
}

///  Since 1.7. The difficulty changed (`DifficultyEvent`).
#[derive(Debug)]
pub enum DifficultyChange {}

impl EventKind for DifficultyChange {
    const KIND: u32 = abi::events::event::DIFFICULTY_CHANGE;
    type Event<'a> = DifficultyEvent<'a>;
}

///  Since 1.7. A game rule is about to change (`GameRuleEvent`);
///  cancellable.
#[derive(Debug)]
pub enum GameRuleChange {}

impl EventKind for GameRuleChange {
    const KIND: u32 = abi::events::event::GAME_RULE_CHANGE;
    type Event<'a> = GameRuleEvent<'a>;
}

///  Since 1.7. A world border's size is about to change (`BorderEvent`);
///  cancellable.
#[derive(Debug)]
pub enum BorderSizeChange {}

impl EventKind for BorderSizeChange {
    const KIND: u32 = abi::events::event::BORDER_SIZE_CHANGE;
    type Event<'a> = BorderEvent<'a>;
}

///  Since 1.7. A world border finished changing its size (`BorderEvent`).
#[derive(Debug)]
pub enum BorderSizeFinish {}

impl EventKind for BorderSizeFinish {
    const KIND: u32 = abi::events::event::BORDER_SIZE_FINISH;
    type Event<'a> = BorderEvent<'a>;
}

///  Since 1.7. A world border's center is about to move (`BorderEvent`);
///  cancellable.
#[derive(Debug)]
pub enum BorderCenterChange {}

impl EventKind for BorderCenterChange {
    const KIND: u32 = abi::events::event::BORDER_CENTER_CHANGE;
    type Event<'a> = BorderEvent<'a>;
}

///  Since 1.7. Lightning is about to strike (`LightningEvent`); cancellable.
#[derive(Debug)]
pub enum LightningStrike {}

impl EventKind for LightningStrike {
    const KIND: u32 = abi::events::event::LIGHTNING_STRIKE;
    type Event<'a> = LightningEvent<'a>;
}

///  Since 1.9. A chunk pregeneration is about to start in a world
///  (`PregenEvent`); cancellable. Runs on the global owner.
#[derive(Debug)]
pub enum WorldPregenStart {}

impl EventKind for WorldPregenStart {
    const KIND: u32 = abi::events::event::WORLD_PREGEN_START;
    type Event<'a> = PregenEvent<'a>;
}

///  Since 1.9. A chunk pregeneration ended: done or cancelled
///  (`PregenEvent`). Runs on the global owner.
#[derive(Debug)]
pub enum WorldPregenFinish {}

impl EventKind for WorldPregenFinish {
    const KIND: u32 = abi::events::event::WORLD_PREGEN_FINISH;
    type Event<'a> = PregenEvent<'a>;
}

///  Since 1.12. Chunks of a world were handed to storage with changed blocks
///  (`ChunksSavedEvent`): autosave, `/save-all`,
///  unloading; batched, once per tick for the chunks since the last. For maps and
///  indexes that follow the world's changes. Runs on the world's owner.
#[derive(Debug)]
pub enum ChunksSaved {}

impl EventKind for ChunksSaved {
    const KIND: u32 = abi::events::event::CHUNKS_SAVED;
    type Event<'a> = ChunksSavedEvent<'a>;
}

///  Since 1.24. A structure is about to place its part in a chunk that generates
///  (`StructureGenerateEvent`), once per
///  structure and chunk (Paper's `AsyncStructureSpawnEvent`, Bukkit's
///  `AsyncStructureGenerateEvent`); cancellable: that part is left out. Runs on a
///  world generation thread, on many at once, with no world in the context: world,
///  chunk, block and entity calls are refused (one that waited for generation would
///  hang the server). A handler may add block and entity transformers to the part
///  (`soulshale.worldgen`).
#[derive(Debug)]
pub enum StructureGenerate {}

impl EventKind for StructureGenerate {
    const KIND: u32 = abi::events::event::STRUCTURE_GENERATE;
    type Event<'a> = StructureGenerateEvent<'a>;
}

///  Since 1.27. A structure search is about to run
///  (`StructuresLocateEvent`; Paper's
///  `StructuresLocateEvent`): `/locate structure`, exploration maps of loot and
///  cartographers, eyes of ender, dolphins and `worlds.locate_structure`; cancellable:
///  nothing is found. A handler may change what is searched or give the result. Runs
///  on the world's owner, read-only.
#[derive(Debug)]
pub enum StructuresLocate {}

impl EventKind for StructuresLocate {
    const KIND: u32 = abi::events::event::STRUCTURES_LOCATE;
    type Event<'a> = StructuresLocateEvent<'a>;
}

///  Since 1.47. An extra world is built and has no chunk yet
///  (`WorldLoadEvent`): before a new one's spawn is
///  searched and the chunks of its saved tickets load. The handlers run with the
///  world, for the settings that must hold from its first chunk on (spawn limits and
///  flags, distances, border). A new world's spawn set here is replaced by the
///  searched one. `WORLD_LOAD` follows once it is loaded.
#[derive(Debug)]
pub enum WorldInit {}

impl EventKind for WorldInit {
    const KIND: u32 = abi::events::event::WORLD_INIT;
    type Event<'a> = WorldLoadEvent<'a>;
}

///  Since 1.80. An extra world a plugin asked for with `worlds.create` (or `worlds.open`
///  where that is `create`) could not be loaded
///  (`WorldFailedEvent`); it may be tried again.
///  Not when the call itself failed: its caller has the reason
///  (`HostRoot::last_error`). Runs on the global owner.
#[derive(Debug)]
pub enum WorldLoadFailed {}

impl EventKind for WorldLoadFailed {
    const KIND: u32 = abi::events::event::WORLD_LOAD_FAILED;
    type Event<'a> = WorldFailedEvent<'a>;
}

///  Since 1.80. An extra world a plugin asked to unload with `worlds.unload` stays loaded
///  (`WorldFailedEvent`): something uses it, a
///  handler of `WORLD_UNLOAD` cancelled it, or it could not be saved. Not when the call
///  itself failed, and not for `worlds.unload_now`: their caller has the reason. Runs on
///  the global owner.
#[derive(Debug)]
pub enum WorldUnloadFailed {}

impl EventKind for WorldUnloadFailed {
    const KIND: u32 = abi::events::event::WORLD_UNLOAD_FAILED;
    type Event<'a> = WorldFailedEvent<'a>;
}

///  Since 1.90. A copy a plugin asked for with `worlds.snapshot` is complete, or failed
///  (`WorldSnapshotEvent`). Not when the server
///  stops meanwhile. Runs on the global owner.
#[derive(Debug)]
pub enum WorldSnapshotFinish {}

impl EventKind for WorldSnapshotFinish {
    const KIND: u32 = abi::events::event::WORLD_SNAPSHOT_FINISH;
    type Event<'a> = WorldSnapshotEvent<'a>;
}

///  Since 1.7. A raid is about to start (`RaidEvent`); cancellable.
#[derive(Debug)]
pub enum RaidTrigger {}

impl EventKind for RaidTrigger {
    const KIND: u32 = abi::events::event::RAID_TRIGGER;
    type Event<'a> = RaidEvent<'a>;
}

///  Since 1.7. A raid's wave spawned (`RaidEvent`).
#[derive(Debug)]
pub enum RaidSpawnWave {}

impl EventKind for RaidSpawnWave {
    const KIND: u32 = abi::events::event::RAID_SPAWN_WAVE;
    type Event<'a> = RaidEvent<'a>;
}

///  Since 1.7. A raid was won (`RaidEvent`: the heroes).
#[derive(Debug)]
pub enum RaidFinish {}

impl EventKind for RaidFinish {
    const KIND: u32 = abi::events::event::RAID_FINISH;
    type Event<'a> = RaidEvent<'a>;
}

///  Since 1.7. A raid stopped (`RaidEvent`).
#[derive(Debug)]
pub enum RaidStop {}

impl EventKind for RaidStop {
    const KIND: u32 = abi::events::event::RAID_STOP;
    type Event<'a> = RaidEvent<'a>;
}

///  A Bedrock player answered or closed a form (`FormResponseEvent`); runs on the
///  global owner.
#[derive(Debug)]
pub enum BedrockFormResponse {}

impl EventKind for BedrockFormResponse {
    const KIND: u32 = abi::events::event::BEDROCK_FORM_RESPONSE;
    type Event<'a> = FormResponseEvent<'a>;
}

///  Since 1.9. Never fires: the server has no maintenance mode any more
///  (`MaintenanceEvent`).
#[derive(Debug)]
pub enum ServerMaintenance {}

impl EventKind for ServerMaintenance {
    const KIND: u32 = abi::events::event::SERVER_MAINTENANCE;
    type Event<'a> = MaintenanceEvent<'a>;
}

///  Since 1.9. A restart is about to be scheduled
///  (`RestartEvent`); cancellable. Runs on the global owner.
#[derive(Debug)]
pub enum ServerRestartSchedule {}

impl EventKind for ServerRestartSchedule {
    const KIND: u32 = abi::events::event::SERVER_RESTART_SCHEDULE;
    type Event<'a> = RestartEvent<'a>;
}

///  Since 1.9. A scheduled restart was cancelled (`RestartEvent`). Runs
///  on the global owner.
#[derive(Debug)]
pub enum ServerRestartCancel {}

impl EventKind for ServerRestartCancel {
    const KIND: u32 = abi::events::event::SERVER_RESTART_CANCEL;
    type Event<'a> = RestartEvent<'a>;
}

///  Since 1.9. A backup is about to start (`BackupEvent`); cancellable.
///  Runs on the global owner.
#[derive(Debug)]
pub enum ServerBackupStart {}

impl EventKind for ServerBackupStart {
    const KIND: u32 = abi::events::event::SERVER_BACKUP_START;
    type Event<'a> = BackupEvent<'a>;
}

///  Since 1.9. A backup ended (`BackupEvent`). Runs on the global owner.
#[derive(Debug)]
pub enum ServerBackupFinish {}

impl EventKind for ServerBackupFinish {
    const KIND: u32 = abi::events::event::SERVER_BACKUP_FINISH;
    type Event<'a> = BackupEvent<'a>;
}

///  Since 1.30. The entities of a chunk were loaded; not again for a chunk that is asked
///  for again before it was unloaded
///  (`ChunkEntitiesEvent`).
#[derive(Debug)]
pub enum EntitiesLoad {}

impl EventKind for EntitiesLoad {
    const KIND: u32 = abi::events::event::ENTITIES_LOAD;
    type Event<'a> = ChunkEntitiesEvent<'a>;
}

///  Since 1.30. The entities of a chunk are about to be unloaded
///  (`ChunkEntitiesEvent`).
#[derive(Debug)]
pub enum EntitiesUnload {}

impl EventKind for EntitiesUnload {
    const KIND: u32 = abi::events::event::ENTITIES_UNLOAD;
    type Event<'a> = ChunkEntitiesEvent<'a>;
}

///  Since 1.30. A client asks for the server list status
///  (`ServerListPingEvent`); cancellable.
///  Runs on no owner, on a thread of its own: handlers may wait.
#[derive(Debug)]
pub enum ServerListPing {}

impl EventKind for ServerListPing {
    const KIND: u32 = abi::events::event::SERVER_LIST_PING;
    type Event<'a> = ServerListPingEvent<'a>;
}

///  Since 1.30. A server tick starts (`TickEvent`).
///  Runs on the global owner.
#[derive(Debug)]
pub enum TickStart {}

impl EventKind for TickStart {
    const KIND: u32 = abi::events::event::TICK_START;
    type Event<'a> = TickEvent<'a>;
}

///  Since 1.30. A server tick ended (`TickEvent`). Runs on
///  the global owner.
#[derive(Debug)]
pub enum TickEnd {}

impl EventKind for TickEnd {
    const KIND: u32 = abi::events::event::TICK_END;
    type Event<'a> = TickEvent<'a>;
}

///  Since 1.30. A plugin was enabled
///  (`PluginStateEvent`); not to the plugin
///  itself. Runs on the global owner.
#[derive(Debug)]
pub enum PluginEnable {}

impl EventKind for PluginEnable {
    const KIND: u32 = abi::events::event::PLUGIN_ENABLE;
    type Event<'a> = PluginStateEvent<'a>;
}

///  Since 1.30. A plugin is about to be disabled
///  (`PluginStateEvent`); not to the plugin
///  itself. Runs on the global owner.
#[derive(Debug)]
pub enum PluginDisable {}

impl EventKind for PluginDisable {
    const KIND: u32 = abi::events::event::PLUGIN_DISABLE;
    type Event<'a> = PluginStateEvent<'a>;
}

///  Since 1.30. The server's data packs were reloaded
///  (`ReloadEvent`). Runs on the global owner.
#[derive(Debug)]
pub enum ResourcesReloaded {}

impl EventKind for ResourcesReloaded {
    const KIND: u32 = abi::events::event::RESOURCES_RELOADED;
    type Event<'a> = ReloadEvent<'a>;
}

///  Since 1.65. Plugins can call an API another plugin offers
///  (`PluginApiEvent`, `soulshale.interop`): it was
///  offered while its plugin runs, or its plugin was enabled; not to that plugin
///  itself. Runs on the thread of the call that caused it, on no owner.
#[derive(Debug)]
pub enum PluginApiAdded {}

impl EventKind for PluginApiAdded {
    const KIND: u32 = abi::events::event::PLUGIN_API_ADDED;
    type Event<'a> = PluginApiEvent<'a>;
}

///  Since 1.65. An API is gone (`PluginApiEvent`):
///  withdrawn, or its plugin was disabled or is loaded anew; as
///  `event::PLUGIN_API_ADDED`.
#[derive(Debug)]
pub enum PluginApiRemoved {}

impl EventKind for PluginApiRemoved {
    const KIND: u32 = abi::events::event::PLUGIN_API_REMOVED;
    type Event<'a> = PluginApiEvent<'a>;
}

///  Since 1.66. The first armed handler of another plugin came for a plugin event
///  (`kind_of`), or the last one went or rests
///  (`HandlersEvent`). Told once per tick, before the
///  global tasks: what comes and goes within a tick is not told. Each plugin hears
///  it as `Events::has_handlers` answers it,
///  so its own handlers do not count. The handlers added while the server starts are
///  told in the first tick; a handler added later asks `has_handlers` once for the
///  state so far. Runs on the global owner.
#[derive(Debug)]
pub enum HandlersChanged {}

impl EventKind for HandlersChanged {
    const KIND: u32 = abi::events::event::HANDLERS_CHANGED;
    type Event<'a> = HandlersEvent<'a>;
}

///  Since 1.74. `/whitelist on|off` or a plugin's `server.access_set` is about to
///  switch the whitelist (`WhitelistToggleEvent`);
///  not for `server.set_setting`. Not cancellable. Runs where the command or the call
///  runs, read-only.
#[derive(Debug)]
pub enum WhitelistToggle {}

impl EventKind for WhitelistToggle {
    const KIND: u32 = abi::events::event::WHITELIST_TOGGLE;
    type Event<'a> = WhitelistToggleEvent<'a>;
}

///  Since 1.78. `/whitelist add|remove` or a plugin's `server.access_set` is about to
///  change who is on the whitelist
///  (`WhitelistChangeEvent`); not for
///  `server.access_write`. Cancellable: the list stays (the command still reports its
///  success, as on Paper). Runs where the command or the call runs, read-only.
#[derive(Debug)]
pub enum WhitelistChange {}

impl EventKind for WhitelistChange {
    const KIND: u32 = abi::events::event::WHITELIST_CHANGE;
    type Event<'a> = WhitelistChangeEvent<'a>;
}

///  Since 1.96. The lines the console got (`ServerLogEvent`),
///  in batches at most every 100 ms; not cancellable. Runs on no owner and in no tick,
///  on a thread of the server that serves the plugins one after the other: handlers may
///  wait, which holds up only the batches of all listeners. The bounds of a batch are
///  1,000 lines and 256 KiB, a quarter of both only for warnings and errors; what does
///  not fit is counted, and no thread that logs waits. A plugin gets no line it logged
///  itself, from any thread, and none that was logged on the delivering thread while
///  its handler ran. Lines the server logs on other threads because of what a handler
///  did, and plugins that answer each other's lines, are held back only by the bounds:
///  never log or run a command for each line. While every handler of a plugin rests
///  (`Events::set_armed`) the plugin gets no batch.
///  `Events::subscribe` answers
///  `crate::status::ERROR` when the thread cannot start.
#[derive(Debug)]
pub enum ServerLog {}

impl EventKind for ServerLog {
    const KIND: u32 = abi::events::event::SERVER_LOG;
    type Event<'a> = ServerLogEvent<'a>;
}

///  Since 1.97. A save plugins asked for with
///  `Players::save_soon` is on disk
///  (`PlayersSavedEvent`); not cancellable. Every
///  plugin gets it, also for the calls of others. Runs on the global owner between the
///  ticks, soon after the save was written. None comes for a save that failed, and
///  none at the server's stop.
#[derive(Debug)]
pub enum PlayersSaved {}

impl EventKind for PlayersSaved {
    const KIND: u32 = abi::events::event::PLAYERS_SAVED;
    type Event<'a> = PlayersSavedEvent<'a>;
}

///  Since 1.103. A ban was added, changed or lifted
///  (`BanChangeEvent`), by a command,
///  `server.access_set` or `server.access_write`. Not cancellable: the list has the
///  change already. A player who is kicked for it gets `event::PLAYER_KICK` after it.
///  None comes when a ban runs out (`expires` tells when), for a ban that says the same
///  as before, for one lifted after its end, and none when the server reads its lists.
///  Runs where the command or the call runs, read-only.
#[derive(Debug)]
pub enum BanChange {}

impl EventKind for BanChange {
    const KIND: u32 = abi::events::event::BAN_CHANGE;
    type Event<'a> = BanChangeEvent<'a>;
}

///  Since 1.103. A lag or profile measurement ended
///  (`ReportEvent`), whoever started it, also when it was
///  stopped early; not cancellable. `server.report` has its report, except when a world
///  unloaded just then: compare the numbers. The next one may start from the handler.
///  None at the server's stop. Runs on the global owner.
#[derive(Debug)]
pub enum ReportFinish {}

impl EventKind for ReportFinish {
    const KIND: u32 = abi::events::event::REPORT_FINISH;
    type Event<'a> = ReportEvent<'a>;
}
