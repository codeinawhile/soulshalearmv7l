//! The packets with a value form ([`crate::value`]), by state and direction.

use super::{configuration, handshake, login, play, status};
use crate::codec::{Reader, Result};
use crate::value::{Compound, Names, decode_as, encode_as};
use crate::{Direction, Packet, State};

macro_rules! by_id {
    ($($state:ident $dir:ident { $($ty:ty),* $(,)? })*) => {
        /// Decodes packet `id` of `state` and `direction` from `r` into its value form.
        pub(crate) fn decode(state: State, direction: Direction, id: i32, r: &mut Reader<'_>, names: Names<'_>) -> Result<Compound> {
            $(
                if state == State::$state && direction == Direction::$dir {
                    $(
                        if id == <$ty as Packet>::ID {
                            return decode_as::<$ty>(r, names);
                        }
                    )*
                }
            )*
            Err(crate::codec::Error::UnknownPacket { id })
        }

        /// Encodes packet `id` of `state` and `direction` from its value form.
        pub(crate) fn encode(state: State, direction: Direction, id: i32, value: &Compound, names: Names<'_>) -> Result<Vec<u8>> {
            $(
                if state == State::$state && direction == Direction::$dir {
                    $(
                        if id == <$ty as Packet>::ID {
                            return encode_as::<$ty>(value, names);
                        }
                    )*
                }
            )*
            Err(crate::codec::Error::UnknownPacket { id })
        }
    };
}

by_id! {
    Handshake Serverbound {
        handshake::Intention,
    }
    Status Serverbound {
        status::PingRequest,
        status::StatusRequest,
    }
    Status Clientbound {
        status::PongResponse,
        status::StatusResponse,
    }
    Login Serverbound {
        login::CookieResponse,
        login::CustomQueryAnswer,
        login::Hello,
        login::Key,
        login::LegacyKey,
        login::LoginAcknowledged,
        login::OptionsApplied,
    }
    Login Clientbound {
        login::ApplyOptions,
        login::CookieRequest,
        login::CustomQuery,
        login::KeyRequest,
        login::LegacyEncryptionRequest,
        login::LoginDisconnect,
        login::LoginFinished,
        login::SetupCompression,
    }
    Configuration Serverbound {
        configuration::serverbound::AcceptCodeOfConduct,
        configuration::serverbound::ClientInformation,
        configuration::serverbound::CookieResponse,
        configuration::serverbound::CustomClickAction,
        configuration::serverbound::CustomPayload,
        configuration::serverbound::FinishConfiguration,
        configuration::serverbound::KeepAlive,
        configuration::serverbound::Pong,
        configuration::serverbound::ResourcePack,
        configuration::serverbound::SelectKnownPacks,
    }
    Configuration Clientbound {
        configuration::clientbound::ClearDialog,
        configuration::clientbound::CodeOfConduct,
        configuration::clientbound::CookieRequest,
        configuration::clientbound::CustomPayload,
        configuration::clientbound::CustomReportDetails,
        configuration::clientbound::Disconnect,
        configuration::clientbound::FinishConfiguration,
        configuration::clientbound::KeepAlive,
        configuration::clientbound::Ping,
        configuration::clientbound::PostEffects,
        configuration::clientbound::RegistryData,
        configuration::clientbound::ResetChat,
        configuration::clientbound::ResourcePackPop,
        configuration::clientbound::ResourcePackPush,
        configuration::clientbound::SelectKnownPacks,
        configuration::clientbound::ServerLinks,
        configuration::clientbound::ShowDialog,
        configuration::clientbound::StoreCookie,
        configuration::clientbound::Transfer,
        configuration::clientbound::UpdateEnabledFeatures,
        configuration::clientbound::UpdateTags,
    }
    Play Serverbound {
        play::serverbound::AcceptTeleportation,
        play::serverbound::Attack,
        play::serverbound::BlockEntityTagQuery,
        play::serverbound::ChangeDifficultyServerbound,
        play::serverbound::ChangeGameMode,
        play::serverbound::Chat,
        play::serverbound::ChatAck,
        play::serverbound::ChatCommand,
        play::serverbound::ChatCommandSigned,
        play::serverbound::ChatSessionUpdate,
        play::serverbound::ChunkBatchReceived,
        play::serverbound::ClientCommand,
        play::serverbound::ClientInformation,
        play::serverbound::ClientTickEnd,
        play::serverbound::CommandSuggestion,
        play::serverbound::ConfigurationAcknowledged,
        play::serverbound::ContainerButtonClick,
        play::serverbound::ContainerClose,
        play::serverbound::CookieResponse,
        play::serverbound::CustomClickAction,
        play::serverbound::CustomPayload,
        play::serverbound::DebugSubscriptionRequest,
        play::serverbound::EntityTagQuery,
        play::serverbound::Interact,
        play::serverbound::KeepAlive,
        play::serverbound::LockDifficulty,
        play::serverbound::MovePlayerPos,
        play::serverbound::MovePlayerPosRot,
        play::serverbound::MovePlayerRot,
        play::serverbound::MovePlayerStatusOnly,
        play::serverbound::MoveVehicle,
        play::serverbound::PaddleBoat,
        play::serverbound::PickItemFromBlock,
        play::serverbound::PickItemFromEntity,
        play::serverbound::PingRequest,
        play::serverbound::PlaceRecipe,
        play::serverbound::PlayerAbilitiesServerbound,
        play::serverbound::PlayerActionPacket,
        play::serverbound::PlayerCommand,
        play::serverbound::PlayerInput,
        play::serverbound::PlayerLoaded,
        play::serverbound::Pong,
        play::serverbound::Punch,
        play::serverbound::RecipeBookSeenRecipe,
        play::serverbound::RenameItem,
        play::serverbound::ResourcePack,
        play::serverbound::SeenAdvancementsPacket,
        play::serverbound::SelectBundleItem,
        play::serverbound::SelectTrade,
        play::serverbound::SetCarriedItem,
        play::serverbound::TeleportToEntity,
        play::serverbound::UseItem,
        play::serverbound::UseItemOn,
    }
    Play Clientbound {
        play::clientbound::AddEntity,
        play::clientbound::AddEntityMotion,
        play::clientbound::AddTransientBlock,
        play::clientbound::Animate,
        play::clientbound::AwardStats,
        play::clientbound::BlockChangedAck,
        play::clientbound::BlockDestruction,
        play::clientbound::BlockUpdate,
        play::clientbound::BundleDelimiter,
        play::clientbound::ChangeDifficulty,
        play::clientbound::ChunkBatchFinished,
        play::clientbound::ChunkBatchStart,
        play::clientbound::ClearDialog,
        play::clientbound::ClearTitles,
        play::clientbound::CommandSuggestions,
        play::clientbound::Commands,
        play::clientbound::ContainerCloseClientbound,
        play::clientbound::ContainerSetContent,
        play::clientbound::ContainerSetData,
        play::clientbound::ContainerSetSlot,
        play::clientbound::CookieRequest,
        play::clientbound::Cooldown,
        play::clientbound::CustomPayload,
        play::clientbound::CustomReportDetails,
        play::clientbound::DebugBlockValue,
        play::clientbound::DebugChunkValue,
        play::clientbound::DebugEntityValue,
        play::clientbound::DebugEvent,
        play::clientbound::DebugSample,
        play::clientbound::DeleteChat,
        play::clientbound::Disconnect,
        play::clientbound::DisguisedChat,
        play::clientbound::EntityEvent,
        play::clientbound::EntityPositionSync,
        play::clientbound::ForgetLevelChunk,
        play::clientbound::GameEvent,
        play::clientbound::HurtAnimation,
        play::clientbound::InitializeBorder,
        play::clientbound::KeepAlive,
        play::clientbound::LevelChunkWithLight,
        play::clientbound::LevelEvent,
        play::clientbound::Login,
        play::clientbound::LowDiskSpaceWarning,
        play::clientbound::MountScreenOpen,
        play::clientbound::MoveEntityRot,
        play::clientbound::MoveMinecartAlongTrack,
        play::clientbound::MoveVehicleBack,
        play::clientbound::OpenBook,
        play::clientbound::OpenScreen,
        play::clientbound::Ping,
        play::clientbound::PlayerAbilities,
        play::clientbound::PlayerChat,
        play::clientbound::PlayerCombatEnd,
        play::clientbound::PlayerCombatEnter,
        play::clientbound::PlayerCombatKill,
        play::clientbound::PlayerInfoRemove,
        play::clientbound::PlayerInfoUpdate,
        play::clientbound::PlayerLookAt,
        play::clientbound::PlayerPosition,
        play::clientbound::PlayerRotation,
        play::clientbound::PongResponse,
        play::clientbound::PostEffects,
        play::clientbound::ProjectilePower,
        play::clientbound::RemoveEntities,
        play::clientbound::RemoveMobEffect,
        play::clientbound::ResetScore,
        play::clientbound::ResourcePackPop,
        play::clientbound::ResourcePackPush,
        play::clientbound::RotateHead,
        play::clientbound::SelectAdvancementsTab,
        play::clientbound::ServerLinks,
        play::clientbound::SetActionBarText,
        play::clientbound::SetBorderCenter,
        play::clientbound::SetBorderLerpSize,
        play::clientbound::SetBorderSize,
        play::clientbound::SetBorderWarningDelay,
        play::clientbound::SetBorderWarningDistance,
        play::clientbound::SetCamera,
        play::clientbound::SetChunkCacheCenter,
        play::clientbound::SetChunkCacheRadius,
        play::clientbound::SetCursorItem,
        play::clientbound::SetDefaultSpawnPosition,
        play::clientbound::SetDisplayObjective,
        play::clientbound::SetEntityData,
        play::clientbound::SetEntityLink,
        play::clientbound::SetEntityMotion,
        play::clientbound::SetEquipment,
        play::clientbound::SetExperience,
        play::clientbound::SetHealth,
        play::clientbound::SetHeldSlot,
        play::clientbound::SetObjective,
        play::clientbound::SetPassengers,
        play::clientbound::SetPlayerInventory,
        play::clientbound::SetPlayerTeam,
        play::clientbound::SetScore,
        play::clientbound::SetSimulationDistance,
        play::clientbound::SetSubtitleText,
        play::clientbound::SetTitleText,
        play::clientbound::SetTitlesAnimation,
        play::clientbound::ShowDialog,
        play::clientbound::Sound,
        play::clientbound::SoundEntity,
        play::clientbound::StartConfiguration,
        play::clientbound::StoreCookie,
        play::clientbound::SwingAnimation,
        play::clientbound::SystemChat,
        play::clientbound::TabList,
        play::clientbound::TakeItemEntity,
        play::clientbound::TeleportEntity,
        play::clientbound::TickingState,
        play::clientbound::TickingStep,
        play::clientbound::Transfer,
        play::clientbound::UpdateAdvancements,
        play::clientbound::UpdateMobEffect,
        play::clientbound::UpdateTags,
    }
}
#[cfg(test)]
mod tests {
    use super::play::clientbound as cb;
    use crate::codec::Encode;
    use crate::item::{InstalledRegistries, ItemStack};
    use crate::text::Component;
    use crate::types::{BlockPos, LpVec3, Uuid, Vec3};
    use crate::value::{Compound, Tag, decode_body, encode_body};
    use crate::{Direction, Packet, State};

    /// Decodes a packet into its value form, checks it and encodes the value back to the same
    /// bytes.
    fn round_trip<P: Packet>(packet: &P, check: impl Fn(&Compound)) {
        let body = crate::frame::encode_body(packet);
        let names = &InstalledRegistries;
        let value = decode_body(State::Play, Direction::Clientbound, &body, names).expect("decode");
        check(&value);
        let again =
            encode_body(State::Play, Direction::Clientbound, P::ID, &value, names).expect("encode");
        assert_eq!(again, body, "{}: {value:?}", P::NAME);
    }

    #[test]
    fn packets_round_trip_with_stable_names() {
        round_trip(
            &cb::SystemChat {
                content: Component::text("hi"),
                overlay: true,
            },
            |v| {
                assert_eq!(v.get("content"), Some(&Tag::String("hi".into())));
                assert_eq!(v.get("overlay"), Some(&Tag::Byte(1)));
            },
        );
        let state = soulshale_data::block::BlockId::by_name("oak_stairs")
            .expect("block")
            .default_state();
        round_trip(
            &cb::BlockUpdate {
                pos: BlockPos::new(1, -2, 3),
                state: i32::from(state.0),
            },
            |v| {
                assert_eq!(v.get("pos"), Some(&Tag::IntArray(vec![1, -2, 3])));
                let s = v.get("state").and_then(Tag::as_str).expect("state");
                assert!(s.starts_with("minecraft:oak_stairs[facing=north,"), "{s}");
            },
        );
        let zombie = soulshale_data::registry::ENTITY_TYPE
            .id("zombie")
            .expect("zombie");
        round_trip(
            &cb::AddEntity {
                entity_id: 7,
                uuid: Uuid(5),
                entity_type: i32::from(zombie),
                position: Vec3::new(1.5, 64.0, -3.25),
                movement: LpVec3(Vec3::default()),
                x_rot: 0,
                y_rot: 64,
                y_head_rot: 64,
                data: 0,
            },
            |v| {
                assert_eq!(
                    v.get("entity_type").and_then(Tag::as_str),
                    Some("minecraft:zombie")
                );
            },
        );
        let stone = soulshale_data::registry::ITEM.id("stone").expect("stone");
        round_trip(
            &cb::SetEquipment {
                entity_id: 7,
                slots: vec![(0, ItemStack::new(stone, 3)), (5, ItemStack::EMPTY)],
            },
            |v| {
                let Some(Tag::List(slots)) = v.get("slots") else {
                    panic!("slots")
                };
                let first = slots.0.first().and_then(Tag::as_compound).expect("slot");
                assert_eq!(first.get("slot").and_then(Tag::as_str), Some("main_hand"));
                let item = first.get("item").and_then(Tag::as_compound).expect("item");
                assert_eq!(
                    item.get("id").and_then(Tag::as_str),
                    Some("minecraft:stone")
                );
            },
        );
        round_trip(
            &cb::ContainerSetSlot {
                container_id: 1,
                state_id: 2,
                slot: 3,
                item: ItemStack::new(stone, 1),
            },
            |v| assert_eq!(v.get("slot"), Some(&Tag::Short(3))),
        );
        round_trip(
            &cb::PlayerInfoUpdate {
                actions: cb::info_action::UPDATE_LISTED | cb::info_action::UPDATE_DISPLAY_NAME,
                entries: vec![cb::PlayerInfoEntry {
                    id: Uuid(9),
                    listed: true,
                    display_name: Some(Component::text("x")),
                    ..Default::default()
                }],
            },
            |v| {
                let Some(Tag::List(actions)) = v.get("actions") else {
                    panic!("actions")
                };
                assert_eq!(
                    actions.0.first().and_then(Tag::as_str),
                    Some("update_listed")
                );
            },
        );
    }

    #[test]
    fn entity_data_items_have_names() {
        let mut items = vec![0u8, 0, 0x40, 2, 6, 1];
        Component::text("Bob").encode(&mut items);
        items.extend_from_slice(&[6, 20, 5, 0xff]);
        round_trip(
            &cb::SetEntityData {
                entity_id: 3,
                items: crate::types::RawBytes(items),
            },
            |v| {
                let Some(Tag::List(items)) = v.get("items") else {
                    panic!("items")
                };
                let kinds: Vec<_> = items
                    .0
                    .iter()
                    .filter_map(|i| i.as_compound()?.get("type")?.as_str())
                    .collect();
                assert_eq!(kinds, ["byte", "optional_component", "pose"]);
                let pose = items
                    .0
                    .get(2)
                    .and_then(Tag::as_compound)
                    .and_then(|c| c.get("value"));
                assert_eq!(pose.and_then(Tag::as_str), Some("crouching"));
            },
        );
    }

    /// A value a plugin gets wrong is an error, never a panic or a body the client rejects.
    #[test]
    fn bad_values_are_errors() {
        let names = &InstalledRegistries;
        let id = cb::BlockUpdate::ID;
        let bad = [
            Compound::new(),
            Compound::new()
                .with("pos", Tag::IntArray(vec![1, 2]))
                .with("state", Tag::Int(1)),
            Compound::new()
                .with("pos", Tag::IntArray(vec![1, 2, 3]))
                .with("state", "minecraft:no_such_block"),
            Compound::new()
                .with("pos", Tag::IntArray(vec![1, 2, 3]))
                .with("state", "minecraft:stone[facing=up]"),
        ];
        for value in bad {
            assert!(
                encode_body(State::Play, Direction::Clientbound, id, &value, names).is_err(),
                "{value:?}"
            );
        }
        assert!(
            encode_body(
                State::Play,
                Direction::Clientbound,
                -5,
                &Compound::new(),
                names
            )
            .is_err()
        );
        assert!(decode_body(State::Play, Direction::Clientbound, &[0xff], names).is_err());
    }
}
