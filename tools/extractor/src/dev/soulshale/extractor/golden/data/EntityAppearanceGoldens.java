// Copyright Hannes Thöne. Licensed under the Apache License, Version 2.0.
package dev.soulshale.extractor.golden.data;

import com.google.gson.JsonArray;
import com.google.gson.JsonElement;
import com.google.gson.JsonObject;
import com.mojang.datafixers.util.Pair;
import dev.soulshale.extractor.golden.ParityServer;
import io.netty.buffer.Unpooled;
import java.lang.reflect.Field;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Comparator;
import java.util.HexFormat;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;
import java.util.TreeMap;
import java.util.TreeSet;
import java.util.UUID;
import java.util.function.Consumer;
import java.util.stream.Stream;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.ClientGamePacketListener;
import net.minecraft.network.protocol.game.ClientboundAddEntityPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityDataPacket;
import net.minecraft.network.protocol.game.ClientboundSetEntityLinkPacket;
import net.minecraft.network.protocol.game.ClientboundSetEquipmentPacket;
import net.minecraft.network.protocol.game.ClientboundSetPassengersPacket;
import net.minecraft.network.protocol.game.ClientboundUpdateAttributesPacket;
import net.minecraft.network.syncher.SynchedEntityData;
import net.minecraft.server.level.ChunkMap;
import net.minecraft.server.level.ServerEntity;
import net.minecraft.server.level.ServerLevel;
import net.minecraft.world.entity.Entity;
import net.minecraft.world.entity.EntityType;
import net.minecraft.world.entity.EquipmentSlot;
import net.minecraft.world.entity.LivingEntity;
import net.minecraft.world.entity.Mob;
import net.minecraft.world.entity.projectile.Projectile;
import net.minecraft.world.item.ItemStack;
import net.minecraft.world.phys.Vec3;

/**
 * What a client that starts tracking an entity receives ({@code ServerEntity.sendPairingData}),
 * for every entity type a command can summon: with the type's defaults and with NBT that sets
 * its synched values to others.
 *
 * <p>Per case the {@code commands} that make it, then the packets of the entity with {@link
 * #LOOK} right after them ({@code now}) and one tick later ({@code later}; without position,
 * velocity and rotation, which the first tick's random AI moves):
 *
 * <ul>
 *   <li>{@code add}: the type, the data field (the type of the owner for a projectile that has
 *       one), position, velocity (as on the wire) and the three packed rotations;
 *   <li>{@code data}: index → serializer id and value as on the wire;
 *   <li>{@code attributes}: attribute → base and modifiers, by id;
 *   <li>{@code equipment}: slot → item as on the wire;
 *   <li>{@code passengers}, {@code link}: the types of the vehicle and its passengers, of the
 *       leashed entity and its holder.
 * </ul>
 *
 * <p>{@code null}: the entity is not tracked or gone. A type of the registry without cases fails
 * the recording.
 */
public final class EntityAppearanceGoldens {
  private EntityAppearanceGoldens() {}

  private static final String LOOK = "UUID:[I;1,2,3,4]";
  private static final String OTHER = "UUID:[I;5,6,7,8]";
  private static final UUID LOOK_ID = new UUID(1L << 32 | 2, 3L << 32 | 4);
  private static final long GAME_TIME = 1000;

  /** Entries every entity has. */
  private static final String ENTITY =
      "CustomName:{text:'Name',color:'red'},CustomNameVisible:1b,Silent:1b,NoGravity:1b,"
          + "Glowing:1b,HasVisualFire:1b,TicksFrozen:20,Air:100,Rotation:[45f,30f]";

  private static final String LIVING =
      "Health:3f,active_effects:[{id:'minecraft:speed',amplifier:1b,duration:200},"
          + "{id:'minecraft:invisibility',duration:200}],"
          + "attributes:[{id:'minecraft:movement_speed',base:0.4d,modifiers:[{id:'test:more',"
          + "amount:0.5d,operation:'add_multiplied_base'}]},{id:'minecraft:scale',base:1.5d}],"
          + "equipment:{mainhand:{id:'minecraft:stone',count:2},offhand:{id:'minecraft:torch'},"
          + "head:{id:'minecraft:diamond_helmet',components:{'minecraft:damage':5}},"
          + "chest:{id:'minecraft:iron_chestplate'},legs:{id:'minecraft:iron_leggings'},"
          + "feet:{id:'minecraft:iron_boots'},body:{id:'minecraft:diamond_horse_armor'},"
          + "saddle:{id:'minecraft:saddle'}}";

  private static final String MOB = "NoAI:1b,LeftHanded:1b";

  private static final String BABY = "Age:-1000,AgeLocked:1b";
  private static final String OWNER = "Owner:[I;5,6,7,8]";
  private static final String TAME = BABY + "," + OWNER + ",Sitting:1b";
  private static final String HORSE = BABY + ",Tame:1b,EatingHaystack:1b,Bred:1b," + OWNER;
  private static final String ITEM = "Item:{id:'minecraft:diamond',count:1}";
  private static final String VEHICLE = "";
  private static final String CART =
      "DisplayState:{id:'minecraft:furnace',properties:{lit:'true'}},DisplayOffset:9";
  private static final String ZOMBIE =
      "IsBaby:1b,DrownedConversionTime:100,InWaterTime:600,FrostbiteConversionTime:100";
  private static final String ARROW = "crit:1b,PierceLevel:2b,inGround:1b," + OWNER;
  private static final String DISPLAY =
      "interpolation_duration:5,start_interpolation:3,teleport_duration:7,view_range:2f,"
          + "shadow_radius:0.5f,shadow_strength:0.5f,width:3f,height:4f,glow_color_override:255,"
          + "billboard:'center',brightness:{sky:7,block:3},transformation:{"
          + "translation:[1f,2f,3f],scale:[2f,2f,2f],left_rotation:[0f,1f,0f,0f],"
          + "right_rotation:[1f,0f,0f,0f]}";
  private static final String FRAME =
      ITEM + ",ItemRotation:3b,Facing:4b,Invisible:1b,Fixed:1b,block_pos:[I;8,-50,8]";
  private static final String VILLAGER =
      "VillagerData:{profession:'minecraft:farmer',level:3,type:'minecraft:desert'}";
  private static final String FISH = "FromBucket:1b";

  /**
   * NBT that sets the synched values of a type to others than its defaults; each string is a
   * case of its own, added to {@link #ENTITY}, {@link #LIVING} and {@link #MOB}.
   */
  private static final Map<String, List<String>> CASES = new LinkedHashMap<>();

  private static void put(String types, String... cases) {
    for (String type : types.split(" ")) {
      if (CASES.put("minecraft:" + type, List.of(cases)) != null) {
        throw new IllegalStateException(type + " is listed twice");
      }
    }
  }

  static {
    put(
        "acacia_boat acacia_chest_boat bamboo_chest_raft bamboo_raft birch_boat birch_chest_boat"
            + " cherry_boat cherry_chest_boat dark_oak_boat dark_oak_chest_boat jungle_boat"
            + " jungle_chest_boat mangrove_boat mangrove_chest_boat oak_boat oak_chest_boat"
            + " pale_oak_boat pale_oak_chest_boat poplar_boat poplar_chest_boat spruce_boat"
            + " spruce_chest_boat",
        VEHICLE);
    put("chest_minecart hopper_minecart minecart spawner_minecart", CART);
    put("tnt_minecart", CART + ",fuse:40");
    put("furnace_minecart", CART + ",Fuel:200s,PushX:1d");
    put("command_block_minecart", CART + ",Command:'say hi',LastOutput:{text:'out'},TrackOutput:1b");

    put("item", "Item:{id:'minecraft:diamond_sword',count:1,components:{'minecraft:damage':7}}");
    put("falling_block", "BlockState:{id:'minecraft:oak_log',properties:{axis:'x'}},Time:1");
    put("tnt", "fuse:30s,block_state:{id:'minecraft:oak_log',properties:{axis:'x'}}," + "owner:[I;5,6,7,8]");
    put("experience_orb", "Value:37s,Count:2");
    put("ominous_item_spawner", "item:{id:'minecraft:diamond',count:3},spawn_item_after_ticks:50L");
    put("eye_of_ender ender_pearl egg snowball experience_bottle ice_ball",
        ITEM + "," + OWNER);
    put("fireball", ITEM + "," + OWNER + ",acceleration_power:0.2d");
    put("small_fireball", ITEM + "," + OWNER + ",acceleration_power:0.2d");
    put("splash_potion",
        OWNER + ",Item:{id:'minecraft:splash_potion',count:1,components:{"
            + "'minecraft:potion_contents':{potion:'minecraft:swiftness'}}}",
        ITEM);
    put("lingering_potion",
        OWNER + ",Item:{id:'minecraft:lingering_potion',count:1,components:{"
            + "'minecraft:potion_contents':{potion:'minecraft:healing'}}}",
        ITEM);
    put("firework_rocket",
        "FireworksItem:{id:'minecraft:firework_rocket',count:1,components:{'minecraft:fireworks':{"
            + "flight_duration:2b,explosions:[{shape:'star',colors:[I;255]}]}}},ShotAtAngle:1b,"
            + "LifeTime:40," + OWNER);
    put("arrow",
        ARROW + ",item:{id:'minecraft:tipped_arrow',count:1,components:{"
            + "'minecraft:potion_contents':{potion:'minecraft:poison'}}}",
        "item:{id:'minecraft:arrow',count:1}");
    put("spectral_arrow", ARROW + ",Duration:100");
    put("trident",
        ARROW + ",item:{id:'minecraft:trident',count:1,components:{'minecraft:enchantments':{"
            + "'minecraft:loyalty':3}}}");
    put("dragon_fireball llama_spit shulker_bullet wind_charge breeze_wind_charge", OWNER);
    put("wither_skull", OWNER + ",dangerous:1b");
    put("evoker_fangs", "Warmup:10," + OWNER);
    put("area_effect_cloud",
        "Radius:2f,WaitTime:0,Duration:100,potion_contents:{potion:'minecraft:swiftness'}",
        "Radius:2f,WaitTime:20,Duration:100,custom_particle:{type:'minecraft:dragon_breath',power:0.5f}",
        "custom_particle:{type:'minecraft:block',block_state:{id:'minecraft:stone'}}");
    put("end_crystal", "ShowBottom:0b,beam_target:[I;1,70,3]");
    put("lightning_bolt marker leash_knot", "");
    put("interaction", "width:2f,height:3f,response:1b");

    put("block_display", DISPLAY + ",block_state:{id:'minecraft:oak_log',properties:{axis:'x'}}");
    put("item_display", DISPLAY + ",item:{id:'minecraft:diamond',count:1},item_display:'gui'");
    put("text_display",
        DISPLAY + ",text:{text:'hi',color:'red'},line_width:50,background:16711680,"
            + "text_opacity:100b,shadow:1b,see_through:1b,alignment:'left'",
        "text:'x',default_background:1b,alignment:'right',billboard:'vertical'");
    put("item_frame glow_item_frame", FRAME, "Facing:1b,block_pos:[I;8,-50,8]");
    put("painting", "variant:'minecraft:wanderer',facing:1b,block_pos:[I;8,-50,8]",
        "variant:'minecraft:pointer',facing:2b,block_pos:[I;8,-50,8]");
    put("cushion", "color:'red'");
    put("armor_stand",
        "Small:1b,ShowArms:1b,NoBasePlate:1b,Marker:1b,Invisible:1b,Pose:{Head:[10f,20f,30f],"
            + "Body:[1f,2f,3f],LeftArm:[4f,5f,6f],RightArm:[7f,8f,9f],LeftLeg:[10f,11f,12f],"
            + "RightLeg:[13f,14f,15f]}");
    put("mannequin",
        "profile:{name:'Steve',id:[I;1,2,3,4]},hidden_layers:['cape','hat'],main_hand:'left',"
            + "immovable:1b,pose:'crouching',description:{text:'who'}",
        "hide_description:1b,pose:'sleeping'");

    put("allay", "DuplicationCooldown:100L");
    put("armadillo", BABY + ",state:'scared'", "state:'rolling'");
    put("axolotl", BABY + ",Variant:3,FromBucket:1b");
    put("bat", "BatFlags:1b");
    put("bee", BABY + ",HasNectar:1b,HasStung:1b,anger_end_time:5000L,angry_at:[I;5,6,7,8]");
    put("blaze breeze cave_spider spider endermite silverfish giant wither_skeleton stray parched",
        "");
    put("squid", BABY);
    put("glow_squid", BABY + ",DarkTicksRemaining:50");
    put("bogged", "sheared:1b");
    put("skeleton", "StrayConversionTime:100");
    put("camel camel_husk", HORSE + ",LastPoseTick:-500L", "LastPoseTick:700L");
    put("cat", TAME + ",variant:'minecraft:calico',sound_variant:'minecraft:royal',CollarColor:3b");
    put("wolf",
        TAME + ",variant:'minecraft:ashen',sound_variant:'minecraft:angry',CollarColor:3b,"
            + "anger_end_time:5000L,angry_at:[I;5,6,7,8]");
    put("chicken", BABY + ",variant:'minecraft:cold',sound_variant:'minecraft:picky'");
    put("cow", BABY + ",variant:'minecraft:warm',sound_variant:'minecraft:moody'");
    put("pig", BABY + ",variant:'minecraft:cold',sound_variant:'minecraft:big',"
        + "item_based_steering:{boosting:1b,boost_time:5,boost_time_total:200}",
        "active_effects:[{id:'minecraft:speed',ambient:1b,duration:200}]");
    put("strider", BABY + ",item_based_steering:{boosting:1b,boost_time:5,boost_time_total:200}");
    put("mooshroom", BABY + ",Type:'brown'");
    put("frog", BABY + ",variant:'minecraft:warm'");
    put("tadpole", "Age:-500,AgeLocked:1b,FromBucket:1b");
    put("cod", FISH);
    put("salmon", FISH + ",type:'large'", "type:'small'");
    put("pufferfish", FISH + ",PuffState:2", "PuffState:1");
    put("tropical_fish", FISH + ",Variant:117506305");
    put("copper_golem", "weather_state:'oxidized'");
    put("creaking", "home_pos:[I;8,-50,8]");
    put("creeper", "powered:1b,ignited:1b,Fuse:20s");
    put("dolphin", BABY + ",GotFish:1b,Moistness:1000");
    put("donkey mule", HORSE + ",ChestedHorse:1b");
    put("horse", HORSE + ",Variant:770");
    put("skeleton_horse zombie_horse", HORSE);
    put("llama trader_llama", HORSE + ",ChestedHorse:1b,Strength:4,Variant:2");
    put("drowned husk zombie frostbite", ZOMBIE);
    put("zombified_piglin", ZOMBIE + ",anger_end_time:5000L,angry_at:[I;5,6,7,8]");
    put("zombie_villager",
        ZOMBIE + "," + VILLAGER + ",ConversionTime:300", "VillagerDataFinalized:1b");
    put("villager", BABY + "," + VILLAGER + ",VillagerDataFinalized:1b",
        "sleeping_pos:[I;8,-50,8]");
    put("wandering_trader", BABY);
    put("elder_guardian guardian ghast evoker illusioner pillager ravager vindicator witch warden",
        "");
    put("enderman",
        "carriedBlockState:{id:'minecraft:oak_log',properties:{axis:'x'}},"
            + "anger_end_time:5000L,angry_at:[I;5,6,7,8]");
    put("ender_dragon", "DragonPhase:4");
    put("wither", "Invul:100");
    put("fox",
        BABY + ",Type:'snow',Sleeping:1b,Trusted:[[I;5,6,7,8],[I;9,9,9,9]]",
        "Sitting:1b", "Crouching:1b,equipment:{mainhand:{id:'minecraft:sweet_berries'}}");
    put("goat", BABY + ",IsScreamingGoat:1b,HasLeftHorn:0b,HasRightHorn:0b");
    put("happy_ghast", BABY + ",still_timeout:10");
    put("hoglin", BABY + ",IsImmuneToZombification:1b");
    put("zoglin", "IsBaby:1b");
    put("iron_golem", "PlayerCreated:1b,Health:20f");
    put("snow_golem", "Pumpkin:0b");
    put("slime magma_cube", "Size:3", "Size:0");
    put("sulfur_cube", BABY + ",Size:0,from_bucket:1b,fuse:40", "Size:1");
    put("nautilus", TAME);
    put("zombie_nautilus", TAME + ",variant:'minecraft:warm'");
    put("parrot", TAME + ",Variant:3");
    put("ocelot", BABY + ",Trusting:1b");
    put("panda", BABY + ",MainGene:'brown',HiddenGene:'brown'", "MainGene:'weak',HiddenGene:'lazy'");
    put("phantom", "size:5");
    put("piglin", "IsBaby:1b,IsImmuneToZombification:1b");
    put("piglin_brute", "IsImmuneToZombification:1b");
    put("polar_bear sniffer", BABY);
    put("rabbit", BABY + ",RabbitType:3", "RabbitType:99");
    put("sheep", BABY + ",Color:14b,Sheared:1b", "Color:3b");
    put("shulker", "AttachFace:2b,Peek:30b,Color:5b");
    put("turtle", BABY + ",has_egg:1b");
    put("vex", "IsCharging:1b,life_ticks:100");
  }

  /** Types no command can summon. */
  private static final List<String> NOT_SUMMONED =
      List.of("minecraft:player", "minecraft:fishing_bobber");

  /** NBT a type needs to exist at all. */
  private static final Map<String, String> NEEDED =
      Map.of("minecraft:item", "Item:{id:'minecraft:stone',count:1}");

  private static String summon(String type, String pos, String... nbt) {
    List<String> parts = Stream.of(nbt).filter(s -> !s.isEmpty()).toList();
    return "summon " + type + " " + pos + " {" + String.join(",", parts) + "}";
  }

  public static JsonElement extract() throws Exception {
    Path dir = Files.createTempDirectory("soulshale-appearance");
    ParityServer server =
        ParityServer.start(
            dir,
            0,
            List.of(
                new ParityServer.Layer("minecraft:bedrock", 1),
                new ParityServer.Layer("minecraft:dirt", 2),
                new ParityServer.Layer("minecraft:grass_block", 1)),
            "minecraft:plains");
    try {
      return record(server);
    } finally {
      server.shutdown();
      try (Stream<Path> paths = Files.walk(dir)) {
        for (Path p : paths.sorted(Comparator.reverseOrder()).toList()) {
          Files.deleteIfExists(p);
        }
      }
    }
  }

  private static JsonElement record(ParityServer server) throws Exception {
    ServerLevel level = server.level();
    for (String rule :
        List.of(
            "random_tick_speed 0", "spawn_mobs false", "advance_time false",
            "advance_weather false")) {
      server.command("gamerule " + rule);
    }
    server.command("time set 18000");
    server.command("difficulty normal");
    for (int x = -1; x <= 1; x++) {
      for (int z = -1; z <= 1; z++) {
        level.setChunkForced(x, z, true);
      }
    }
    long deadline = System.nanoTime() + 60_000_000_000L;
    while (!(level.shouldTickBlocksAt(0) && level.areEntitiesLoaded(0))) {
      if (System.nanoTime() > deadline) {
        throw new IllegalStateException("the chunk does not become ticking");
      }
      server.step();
      Thread.sleep(1);
    }

    TreeSet<String> uncovered = new TreeSet<>();
    TreeSet<String> unknown = new TreeSet<>(CASES.keySet());
    JsonArray cases = new JsonArray();
    String at = "8.5 -50 8.5";
    String owner = summon("minecraft:pig", "4.5 -50 4.5", OTHER, "NoAI:1b,NoGravity:1b");
    for (EntityType<?> type : BuiltInRegistries.ENTITY_TYPE) {
      String name = BuiltInRegistries.ENTITY_TYPE.getKey(type).toString();
      if (NOT_SUMMONED.contains(name)) {
        continue;
      }
      List<String> special = CASES.get(name);
      if (special == null) {
        uncovered.add(name);
        continue;
      }
      unknown.remove(name);
      Entity probe = type.create(level, net.minecraft.world.entity.EntitySpawnReason.COMMAND);
      String common = ENTITY;
      if (probe instanceof LivingEntity) {
        common += "," + LIVING;
      }
      if (probe instanceof Mob) {
        common += "," + MOB;
      }
      cases.add(
          look(server, name, "default", summon(name, at, LOOK, NEEDED.getOrDefault(name, ""))));
      for (int i = 0; i < special.size(); i++) {
        // The first case sets everything, the others only their own values.
        String nbt = summon(name, at, LOOK, NEEDED.containsKey(name) && !special.get(i).contains("Item:")
            ? NEEDED.get(name) : "", i == 0 ? common : probe instanceof Mob ? "NoAI:1b" : "",
            special.get(i));
        cases.add(look(server, name, i == 0 ? "set" : "set " + (i + 1), owner, nbt));
      }
    }
    if (!uncovered.isEmpty() || !unknown.isEmpty()) {
      throw new IllegalStateException(
          "entity types without cases: " + uncovered + ", cases of unknown types: " + unknown);
    }

    // Vehicles, passengers and leads: from both sides.
    String zombie = "{id:'minecraft:zombie',NoAI:1b,";
    cases.add(look(server, "minecraft:oak_boat", "with passengers",
        summon("minecraft:oak_boat", at, LOOK, "Passengers:[" + zombie + OTHER + "},"
            + "{id:'minecraft:pig',NoAI:1b}]")));
    cases.add(look(server, "minecraft:zombie", "as passenger",
        summon("minecraft:oak_boat", at, OTHER, "Passengers:[" + zombie + LOOK + "}]")));
    cases.add(look(server, "minecraft:item_display", "as passenger",
        summon("minecraft:pig", at, OTHER, "NoAI:1b,Passengers:[{id:'minecraft:item_display',"
            + LOOK + ",item:{id:'minecraft:stone',count:1}}]")));
    cases.add(look(server, "minecraft:pig", "leashed", owner,
        summon("minecraft:pig", "6.5 -50 6.5", LOOK, "NoAI:1b,NoGravity:1b,leash:{" + OTHER + "}")));
    cases.add(look(server, "minecraft:oak_boat", "leashed", owner,
        summon("minecraft:oak_boat", "6.5 -50 6.5", LOOK, "NoGravity:1b,leash:{" + OTHER + "}")));
    cases.add(look(server, "minecraft:pig", "leashed to a fence",
        "setblock 5 -50 8 minecraft:oak_fence",
        summon("minecraft:pig", "6.5 -50 6.5", LOOK, "NoAI:1b,NoGravity:1b,leash:[I;5,-50,8]")));

    JsonObject root = new JsonObject();
    root.addProperty("game_time", GAME_TIME);
    root.add("cases", cases);
    return root;
  }

  private static JsonObject look(ParityServer server, String type, String name, String... commands)
      throws Exception {
    ServerLevel level = server.level();
    ((net.minecraft.world.level.storage.ServerLevelData) level.getLevelData()).setGameTime(GAME_TIME);
    JsonArray lines = new JsonArray();
    for (String command : commands) {
      lines.add(command);
      server.command(command);
    }
    JsonObject out = new JsonObject();
    out.addProperty("type", type);
    out.addProperty("case", name);
    out.add("commands", lines);
    Entity entity = level.getEntity(LOOK_ID);
    if (entity == null) {
      throw new IllegalStateException("nothing summoned by " + lines);
    }
    if (!BuiltInRegistries.ENTITY_TYPE.getKey(entity.getType()).toString().equals(type)) {
      throw new IllegalStateException("summoned " + entity + " by " + lines);
    }
    out.add("now", appearance(level, entity, true));
    server.step();
    entity = level.getEntity(LOOK_ID);
    out.add("later", entity == null ? null : appearance(level, entity, false));
    List<Entity> all = new ArrayList<>();
    level.getAllEntities().forEach(all::add);
    all.forEach(Entity::discard);
    server.step();
    return out;
  }

  private static String type(ServerLevel level, int id) {
    Entity e = level.getEntity(id);
    return e == null ? "?" : BuiltInRegistries.ENTITY_TYPE.getKey(e.getType()).toString();
  }

  private static JsonObject appearance(ServerLevel level, Entity entity, boolean moves)
      throws Exception {
    Field map = ChunkMap.class.getDeclaredField("entityMap");
    map.setAccessible(true);
    Object tracked = ((Map<?, ?>) map.get(level.getChunkSource().chunkMap)).get(entity.getId());
    if (tracked == null) {
      return null;
    }
    Field field = tracked.getClass().getDeclaredField("serverEntity");
    field.setAccessible(true);
    List<Packet<ClientGamePacketListener>> packets = new ArrayList<>();
    ((ServerEntity) field.get(tracked)).sendPairingData(null, packets::add);
    JsonObject out = new JsonObject();
    for (Packet<ClientGamePacketListener> packet : packets) {
      switch (packet) {
        case ClientboundAddEntityPacket p -> out.add("add", add(level, entity, p, moves));
        case ClientboundSetEntityDataPacket p -> {
          JsonObject data = new JsonObject();
          TreeMap<Integer, String> items = new TreeMap<>();
          for (SynchedEntityData.DataValue<?> v : p.packedItems()) {
            // Without the index, which is the key.
            items.put(v.id(), hex(level, v::write).substring(2));
          }
          items.forEach((id, value) -> data.addProperty(id.toString(), value));
          out.add("data", data);
        }
        case ClientboundUpdateAttributesPacket p -> out.add("attributes", attributes(p));
        case ClientboundSetEquipmentPacket p -> {
          JsonObject items = new JsonObject();
          for (Pair<EquipmentSlot, ItemStack> slot : p.getSlots()) {
            items.addProperty(
                Integer.toString(slot.getFirst().ordinal()),
                hex(level, b -> ItemStack.OPTIONAL_STREAM_CODEC.encode(b, slot.getSecond())));
          }
          out.add("equipment", items);
        }
        case ClientboundSetPassengersPacket p -> {
          JsonArray types = new JsonArray();
          types.add(type(level, p.getVehicle()));
          for (int id : p.getPassengers()) {
            types.add(type(level, id));
          }
          if (!out.has("passengers")) {
            out.add("passengers", new JsonArray());
          }
          out.getAsJsonArray("passengers").add(types);
        }
        case ClientboundSetEntityLinkPacket p -> {
          JsonArray types = new JsonArray();
          types.add(type(level, p.getSourceId()));
          types.add(type(level, p.getDestId()));
          out.add("link", types);
        }
        default -> throw new IllegalStateException("unknown pairing packet " + packet);
      }
    }
    return out;
  }

  private static JsonObject add(
      ServerLevel level, Entity entity, ClientboundAddEntityPacket p, boolean moves) {
    JsonObject add = new JsonObject();
    add.addProperty("type", BuiltInRegistries.ENTITY_TYPE.getKey(p.getType()).toString());
    if (entity instanceof Projectile && p.getData() != 0) {
      add.addProperty("data", type(level, p.getData()));
    } else {
      add.addProperty("data", p.getData());
    }
    if (moves) {
      JsonArray pos = new JsonArray();
      pos.add(p.getX());
      pos.add(p.getY());
      pos.add(p.getZ());
      add.add("pos", pos);
      add.addProperty("velocity", hex(level, b -> Vec3.LP_STREAM_CODEC.encode(b, p.getMovement())));
      JsonArray rot = new JsonArray();
      for (float degrees : new float[] {p.getYRot(), p.getXRot(), p.getYHeadRot()}) {
        rot.add(net.minecraft.util.Mth.packDegrees(degrees));
      }
      add.add("rot", rot);
    }
    return add;
  }

  private static JsonObject attributes(ClientboundUpdateAttributesPacket p) {
    TreeMap<String, JsonArray> sorted = new TreeMap<>();
    for (ClientboundUpdateAttributesPacket.AttributeSnapshot s : p.getValues()) {
      TreeMap<String, String> modifiers = new TreeMap<>();
      s.modifiers()
          .forEach(m -> modifiers.put(m.id().toString(), m.operation().id() + " " + m.amount()));
      JsonArray value = new JsonArray();
      value.add(s.base());
      modifiers.forEach((id, m) -> value.add(id + " " + m));
      sorted.put(s.attribute().getRegisteredName(), value);
    }
    JsonObject out = new JsonObject();
    sorted.forEach(out::add);
    return out;
  }

  private static String hex(ServerLevel level, Consumer<RegistryFriendlyByteBuf> write) {
    RegistryFriendlyByteBuf buf =
        new RegistryFriendlyByteBuf(Unpooled.buffer(), level.registryAccess());
    write.accept(buf);
    byte[] bytes = new byte[buf.readableBytes()];
    buf.readBytes(bytes);
    return HexFormat.of().formatHex(bytes);
  }
}
