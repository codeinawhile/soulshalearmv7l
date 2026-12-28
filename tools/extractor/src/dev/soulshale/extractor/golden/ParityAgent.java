// Copyright Hannes Thöne. Licensed under the Apache License, Version 2.0.
package dev.soulshale.extractor.golden;

import java.io.IOException;
import java.io.InputStream;
import java.lang.classfile.ClassFile;
import java.lang.classfile.ClassModel;
import java.lang.classfile.ClassTransform;
import java.lang.classfile.CodeTransform;
import java.lang.classfile.MethodModel;
import java.lang.classfile.MethodTransform;
import java.lang.classfile.Opcode;
import java.lang.classfile.instruction.FieldInstruction;
import java.lang.classfile.instruction.InvokeInstruction;
import java.lang.classfile.instruction.ReturnInstruction;
import java.lang.constant.ClassDesc;
import java.lang.constant.ConstantDescs;
import java.lang.constant.MethodTypeDesc;
import java.lang.instrument.ClassFileTransformer;
import java.lang.instrument.Instrumentation;
import java.security.ProtectionDomain;
import java.util.Map;
import java.util.function.UnaryOperator;

/**
 * Java agent of the scenario recorder: makes Vanilla's randomness reproducible.
 *
 * <p>Vanilla seeds every {@code RandomSource.create()} (the random of every entity, of the level,
 * of shuffled behaviour lists) from {@code System.nanoTime()}. The agent rewrites two methods:
 *
 * <ul>
 *   <li>{@code RandomSupport.generateUniqueSeed()} returns {@link ParityHooks#uniqueSeed()}: a
 *       counter, so a recording is the same on every run.
 *   <li>the end of the {@code Entity} constructor calls {@link ParityHooks#entityCreated}, which
 *       reseeds the new entity's random from the scenario's entity seed stream (the subclass
 *       constructors run after it and see the seeded random). Soulshale seeds new entities from
 *       the same stream.
 *   <li>{@code EntityType.create(ValueInput, Level, EntitySpawnRequest)} calls {@link
 *       ParityHooks#loading} first and {@link ParityHooks#loaded} before it returns: an entity
 *       loaded from storage is seeded from its UUID and the game time, as in Soulshale.
 *   <li>{@code EntityStorage.loadEntities} first asks {@link ParityHooks#deferEntityLoad}: while
 *       the recorder settles the chunk system it runs the loads in a fixed order.
 *   <li>the {@code ShufflingList} constructors take their random from {@link
 *       ParityHooks#shuffleRandom()}: in a scenario every shuffled behaviour list starts from the
 *       same seed, as in Soulshale's scenario world.
 *   <li>the {@code Raid} constructors take their random from {@link ParityHooks#raidRandom()}:
 *       in a scenario a new raid is seeded from the entity seed stream, as in Soulshale.
 *   <li>{@code Collections.shuffle(list)} in {@code LongJumpToRandomPos} and {@code
 *       InsideBrownianWalk} (a JVM wide unseeded random) becomes {@link ParityHooks#shuffle}: in
 *       a scenario every such shuffle starts from the same seed.
 *   <li>{@code Collectors.toSet()} in {@code AcquirePoi}, {@code SetClosestHomeAsWalkTarget}
 *       and {@code NearestBedSensor} becomes {@link ParityHooks#orderedSet}: their sets of
 *       {@code Pair<Holder<PoiType>, BlockPos>} hash the holder by identity, so a {@code HashSet}
 *       iterates them (and {@code AcquirePoi} draws its retry delays) in an order that changes
 *       from JVM run to JVM run; the ordered set keeps the stream's order, as Soulshale does.
 *   <li>{@code RandomSource.create()} of the {@code WanderingTraderSpawner} becomes {@link
 *       ParityHooks#shuffleRandom}: in a scenario the spawner's chance and position rolls start
 *       from the same seed, as Soulshale's spawner does in parity runs.
 *   <li>the map {@code PoiSection.byType} becomes {@link ParityHooks#poiTypeMap}: its keys are
 *       {@code Holder<PoiType>}, hashed by identity, so {@code getRecords} (and {@code
 *       PoiManager.find}) visited the types in an order that depends on the JVM's identity
 *       hashes; the hook's map visits them in registry order, as Soulshale does.
 *   <li>{@code ServerChunkCache.chunkHoldersToBroadcast} becomes {@link
 *       ParityHooks#holderSet}: a {@code ReferenceOpenHashSet} of chunk holders, hashed by
 *       identity, so the chunks' light and block change packets went out in an order that
 *       changed from JVM run to JVM run (the client view compares them without order, but the
 *       recorded goldens changed with every recording); the hook's set visits the chunks by x,
 *       then z.
 *   <li>{@code DistanceManager.chunksToUpdateFutures} becomes {@link ParityHooks#holderSet}
 *       too: the chunks whose ticket level changed demote and promote their full status
 *       ({@code ChunkHolder.updateFutures}) in the set's order, so the chunks that became entity
 *       ticking together started their entities ticking ({@code
 *       PersistentEntitySectionManager.updateChunkStatus}) in an order that changed from JVM
 *       run to JVM run, and with it which of two entities ticks first; the hook's set visits
 *       them by x, then z, as Soulshale does.
 *   <li>the map {@code LivingEntity.activeEffects} (a {@code HashMap} keyed by {@code
 *       Holder<MobEffect>}, hashed by identity) is wrapped by {@link ParityHooks#effectMap}: the
 *       effects tick, send their packets and are saved in registry order, as in Soulshale, not
 *       in an order that changes from JVM run to JVM run.
 * </ul>
 *
 * <p>Only Vanilla's randomness changes; no game logic does. A rewrite that finds nothing to replace
 * (a new Minecraft version changed the class) stops the recorder at its start.
 */
public final class ParityAgent {
  private static final ClassDesc HOOKS = ClassDesc.of(ParityHooks.class.getName());

  private ParityAgent() {}

  /** The rewritten classes with their rewrite. */
  private static final Map<String, UnaryOperator<byte[]>> REWRITES =
      Map.ofEntries(
          Map.entry("net/minecraft/world/level/levelgen/RandomSupport", ParityAgent::uniqueSeed),
          Map.entry("net/minecraft/world/entity/Entity", ParityAgent::entityCreated),
          Map.entry("net/minecraft/world/entity/EntityType", ParityAgent::entityLoading),
          Map.entry(
              "net/minecraft/world/level/chunk/storage/EntityStorage",
              ParityAgent::deferLoad),
          Map.entry(
              "net/minecraft/world/entity/ai/behavior/ShufflingList",
              b -> constructorRandom(b, "shuffleRandom")),
          Map.entry(
              "net/minecraft/server/level/PlayerSpawnFinder",
              b -> constructorRandom(b, "createThreadLocalInstance", "spawnRandom")),
          Map.entry(
              "net/minecraft/world/entity/raid/Raid",
              b -> constructorRandom(b, "raidRandom")),
          Map.entry(
              "net/minecraft/world/entity/npc/wanderingtrader/WanderingTraderSpawner",
              b -> constructorRandom(b, "shuffleRandom")),
          Map.entry(
              "net/minecraft/world/entity/ai/behavior/LongJumpToRandomPos",
              ParityAgent::collectionsShuffle),
          Map.entry(
              "net/minecraft/world/entity/ai/behavior/InsideBrownianWalk",
              ParityAgent::collectionsShuffle),
          Map.entry("net/minecraft/world/entity/ai/behavior/AcquirePoi", ParityAgent::orderedSet),
          Map.entry(
              "net/minecraft/world/entity/ai/behavior/SetClosestHomeAsWalkTarget",
              ParityAgent::orderedSet),
          Map.entry(
              "net/minecraft/world/entity/ai/sensing/NearestBedSensor",
              ParityAgent::orderedSet),
          Map.entry(
              "net/minecraft/world/entity/ai/village/poi/PoiSection",
              ParityAgent::poiTypeMap),
          Map.entry(
              "net/minecraft/server/level/ServerChunkCache",
              b -> holderSet(b, "chunkHoldersToBroadcast")),
          Map.entry(
              "net/minecraft/server/level/DistanceManager",
              b -> holderSet(b, "chunksToUpdateFutures")),
          Map.entry("net/minecraft/world/entity/LivingEntity", ParityAgent::effectMap),
          Map.entry("net/minecraft/server/level/ChunkMap", ParityAgent::tickingExecutor));

  /**
   * Rewrites every class once before Vanilla loads any: the JVM ignores what a transformer throws
   * and would run the class unchanged, but an exception here ends it.
   */
  public static void premain(String args, Instrumentation inst) throws IOException {
    for (String name : REWRITES.keySet()) {
      try (InputStream in = ClassLoader.getSystemResourceAsStream(name + ".class")) {
        if (in == null) {
          throw new IllegalStateException("parity agent: no class " + name);
        }
        rewrite(name, in.readAllBytes());
      }
    }
    inst.addTransformer(
        new ClassFileTransformer() {
          @Override
          public byte[] transform(
              ClassLoader loader,
              String name,
              Class<?> redefined,
              ProtectionDomain domain,
              byte[] bytes) {
            return name != null && REWRITES.containsKey(name) ? rewrite(name, bytes) : null;
          }
        });
  }

  /** The class after its rewrite, which must have put in a call to {@link ParityHooks}. */
  private static byte[] rewrite(String name, byte[] bytes) {
    byte[] out = REWRITES.get(name).apply(bytes);
    boolean hooked =
        ClassFile.of().parse(out).methods().stream()
            .flatMap(m -> m.code().stream())
            .flatMap(c -> c.elementStream())
            .anyMatch(
                e -> e instanceof InvokeInstruction i && i.owner().asSymbol().equals(HOOKS));
    if (!hooked) {
      throw new IllegalStateException("parity agent: nothing to replace in " + name);
    }
    return out;
  }

  /** {@code generateUniqueSeed()J}: {@code return ParityHooks.uniqueSeed();}. */
  private static byte[] uniqueSeed(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassTransform t =
        ClassTransform.transformingMethods(
            m -> m.methodName().equalsString("generateUniqueSeed"),
            MethodTransform.transformingCode(
                CodeTransform.ofStateful(
                    () ->
                        new CodeTransform() {
                          private boolean done;

                          @Override
                          public void accept(
                              java.lang.classfile.CodeBuilder b,
                              java.lang.classfile.CodeElement e) {
                            if (!done) {
                              done = true;
                              b.invokestatic(
                                  HOOKS, "uniqueSeed", MethodTypeDesc.of(ConstantDescs.CD_long));
                              b.lreturn();
                            }
                            // The original code stays behind the return, unreachable.
                            b.with(e);
                          }
                        })));
    return cf.transformClass(model, t);
  }

  /** Every {@code Collections.shuffle(list)} of the class → {@code ParityHooks.shuffle(list)}. */
  private static byte[] collectionsShuffle(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc collections = ClassDesc.of("java.util.Collections");
    MethodTypeDesc type = MethodTypeDesc.of(ConstantDescs.CD_void, ConstantDescs.CD_List);
    ClassTransform t =
        ClassTransform.transformingMethodBodies(
            (b, e) -> {
              if (e instanceof InvokeInstruction i
                  && i.opcode() == Opcode.INVOKESTATIC
                  && i.owner().asSymbol().equals(collections)
                  && i.name().equalsString("shuffle")
                  && i.typeSymbol().equals(type)) {
                b.invokestatic(HOOKS, "shuffle", type);
              } else {
                b.with(e);
              }
            });
    return cf.transformClass(model, t);
  }

  /** Every {@code Collectors.toSet()} of the class → {@code ParityHooks.orderedSet()}. */
  private static byte[] orderedSet(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc collectors = ClassDesc.of("java.util.stream.Collectors");
    MethodTypeDesc type = MethodTypeDesc.of(ClassDesc.of("java.util.stream.Collector"));
    ClassTransform t =
        ClassTransform.transformingMethodBodies(
            (b, e) -> {
              if (e instanceof InvokeInstruction i
                  && i.opcode() == Opcode.INVOKESTATIC
                  && i.owner().asSymbol().equals(collectors)
                  && i.name().equalsString("toSet")
                  && i.typeSymbol().equals(type)) {
                b.invokestatic(HOOKS, "orderedSet", type);
              } else {
                b.with(e);
              }
            });
    return cf.transformClass(model, t);
  }

  /** {@code this.<field> = set} → {@code this.<field> = ParityHooks.holderSet(set)}. */
  private static byte[] holderSet(byte[] bytes, String field) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc set = ClassDesc.of("java.util.Set");
    ClassTransform t =
        ClassTransform.transformingMethodBodies(
            (b, e) -> {
              if (e instanceof java.lang.classfile.instruction.FieldInstruction f
                  && f.opcode() == Opcode.PUTFIELD
                  && f.name().equalsString(field)) {
                b.invokestatic(HOOKS, "holderSet", MethodTypeDesc.of(set, set));
              }
              b.with(e);
            });
    return cf.transformClass(model, t);
  }

  /** {@code this.byType = map} → {@code this.byType = ParityHooks.poiTypeMap(map)}. */
  private static byte[] poiTypeMap(byte[] bytes) {
    return wrapMap(bytes, "byType", "poiTypeMap");
  }

  /** {@code putfield activeEffects}: the map goes through {@code ParityHooks.effectMap} first. */
  private static byte[] effectMap(byte[] bytes) {
    return wrapMap(bytes, "activeEffects", "effectMap");
  }

  /** {@code this.<field> = map} → {@code this.<field> = ParityHooks.<hook>(map)}. */
  private static byte[] wrapMap(byte[] bytes, String field, String hook) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc map = ClassDesc.of("java.util.Map");
    ClassTransform t =
        ClassTransform.transformingMethodBodies(
            (b, e) -> {
              if (e instanceof FieldInstruction f
                  && f.opcode() == Opcode.PUTFIELD
                  && f.name().equalsString(field)) {
                b.invokestatic(HOOKS, hook, MethodTypeDesc.of(map, map));
              }
              b.with(e);
            });
    return cf.transformClass(model, t);
  }

  /**
   * The constructors' {@code RandomSource.create()} → {@code ParityHooks.<hook>()} ({@code
   * ShufflingList}: {@code shuffleRandom}, {@code Raid}: {@code raidRandom}).
   */
  private static byte[] constructorRandom(byte[] bytes, String hook) {
    return constructorRandom(bytes, "create", hook);
  }

  private static byte[] constructorRandom(byte[] bytes, String factory, String hook) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc random = ClassDesc.of("net.minecraft.util.RandomSource");
    ClassTransform t =
        ClassTransform.transformingMethods(
            (MethodModel m) -> m.methodName().equalsString(ConstantDescs.INIT_NAME),
            MethodTransform.transformingCode(
                (b, e) -> {
                  if (e instanceof InvokeInstruction i
                      && i.opcode() == Opcode.INVOKESTATIC
                      && i.owner().asSymbol().equals(random)
                      && i.name().equalsString(factory)
                      && i.typeSymbol().parameterCount() == 0) {
                    b.invokestatic(HOOKS, hook, MethodTypeDesc.of(random));
                  } else {
                    b.with(e);
                  }
                }));
    return cf.transformClass(model, t);
  }

  /**
   * {@code EntityType.create(ValueInput, Level, EntitySpawnRequest)}: {@code
   * ParityHooks.loading(input, level, request)} first, {@code ParityHooks.loaded()} before
   * returning.
   */
  private static byte[] entityLoading(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc request = ClassDesc.of("net.minecraft.world.entity.EntitySpawnRequest");
    MethodTypeDesc loading =
        MethodTypeDesc.of(
            ConstantDescs.CD_void,
            ConstantDescs.CD_Object,
            ConstantDescs.CD_Object,
            ConstantDescs.CD_Object);
    ClassTransform t =
        ClassTransform.transformingMethods(
            (MethodModel m) ->
                m.methodName().equalsString("create")
                    && m.flags().has(java.lang.reflect.AccessFlag.STATIC)
                    && m.methodTypeSymbol().parameterCount() == 3
                    && m.methodTypeSymbol().parameterType(2).equals(request),
            MethodTransform.transformingCode(
                CodeTransform.ofStateful(
                    () ->
                        new CodeTransform() {
                          private boolean started;

                          @Override
                          public void accept(
                              java.lang.classfile.CodeBuilder b,
                              java.lang.classfile.CodeElement e) {
                            if (!started) {
                              started = true;
                              b.aload(0);
                              b.aload(1);
                              b.aload(2);
                              b.invokestatic(HOOKS, "loading", loading);
                            }
                            if (e instanceof ReturnInstruction) {
                              b.invokestatic(
                                  HOOKS, "loaded", MethodTypeDesc.of(ConstantDescs.CD_void));
                            }
                            b.with(e);
                          }
                        })));
    return cf.transformClass(model, t);
  }

  /**
   * {@code EntityStorage.loadEntities(pos)}: returns {@code ParityHooks.deferEntityLoad(this,
   * pos)} when that is not {@code null}, otherwise runs as before.
   */
  private static byte[] deferLoad(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc future = ClassDesc.of("java.util.concurrent.CompletableFuture");
    MethodTypeDesc defer =
        MethodTypeDesc.of(future, ConstantDescs.CD_Object, ConstantDescs.CD_Object);
    ClassTransform t =
        ClassTransform.transformingMethods(
            (MethodModel m) ->
                m.methodName().equalsString("loadEntities")
                    && !m.flags().has(java.lang.reflect.AccessFlag.SYNTHETIC)
                    && !m.flags().has(java.lang.reflect.AccessFlag.BRIDGE),
            MethodTransform.transformingCode(
                CodeTransform.ofStateful(
                    () ->
                        new CodeTransform() {
                          private boolean started;

                          @Override
                          public void accept(
                              java.lang.classfile.CodeBuilder b,
                              java.lang.classfile.CodeElement e) {
                            if (!started) {
                              started = true;
                              java.lang.classfile.Label run = b.newLabel();
                              b.aload(0);
                              b.aload(1);
                              b.invokestatic(HOOKS, "deferEntityLoad", defer);
                              b.dup();
                              b.ifnull(run);
                              b.areturn();
                              b.labelBinding(run);
                              b.pop();
                            }
                            b.with(e);
                          }
                        })));
    return cf.transformClass(model, t);
  }

  /** Every {@code Entity.<init>}: {@code ParityHooks.entityCreated(this)} before returning. */
  private static byte[] entityCreated(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassTransform t =
        ClassTransform.transformingMethods(
            (MethodModel m) -> m.methodName().equalsString(ConstantDescs.INIT_NAME),
            MethodTransform.transformingCode(
                (b, e) -> {
                  if (e instanceof ReturnInstruction) {
                    b.aload(0);
                    b.invokestatic(
                        HOOKS,
                        "entityCreated",
                        MethodTypeDesc.of(ConstantDescs.CD_void, ConstantDescs.CD_Object));
                  }
                  b.with(e);
                }));
    return cf.transformClass(model, t);
  }

  /**
   * {@code ChunkMap.prepareTickingChunk}: the executor of its {@code thenApplyAsync} becomes
   * {@link ParityHooks#tickingExecutor} of the chunk holder.
   */
  private static byte[] tickingExecutor(byte[] bytes) {
    ClassFile cf = ClassFile.of();
    ClassModel model = cf.parse(bytes);
    ClassDesc executor = ClassDesc.of("java.util.concurrent.Executor");
    ClassTransform t =
        ClassTransform.transformingMethods(
            (MethodModel m) -> m.methodName().equalsString("prepareTickingChunk"),
            MethodTransform.transformingCode(
                (b, e) -> {
                  if (e instanceof InvokeInstruction i
                      && i.name().equalsString("thenApplyAsync")) {
                    b.aload(1);
                    b.invokestatic(
                        HOOKS,
                        "tickingExecutor",
                        MethodTypeDesc.of(executor, executor, ConstantDescs.CD_Object));
                  }
                  b.with(e);
                }));
    return cf.transformClass(model, t);
  }
}
