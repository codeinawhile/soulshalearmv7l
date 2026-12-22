//! The entity properties of mobs: kept up to date with the Java entity data, equipment and
//! events they come from.

use super::super::{Kind, Session};
use super::java_type_name;
use crate::packets::{self as bp, id};
use crate::properties::{self, Mob, State};
use soulshale_platform::time::{Duration, Instant};

/// How long a gesture is sent: the client plays its animation to the end anyway and must see
/// the end before the next one (a creaking may sway every 8 ticks).
const GESTURE: Duration = Duration::from_millis(300);

impl Session {
    /// The mob of a Java entity type if this client knows properties of it.
    pub(super) fn property_mob(&self, java_name: &str) -> Option<&'static Mob> {
        properties::mob(java_name).filter(|m| m.known(self.version))
    }

    /// Sends the entity properties of an entity if they changed.
    pub(super) fn update_properties(&mut self, java: i32) {
        let Some(e) = self
            .world
            .as_ref()
            .and_then(|w| w.entities.get(&java))
            .filter(|e| e.kind == Kind::Actor)
        else {
            return;
        };
        let Some(mob) = self.property_mob(java_type_name(e.java_type)) else {
            return;
        };
        let values = mob.values(&State {
            data: e.mob_data,
            equipment: self.equipment.get(&java).map_or(&[], |e| e.as_slice()),
            gesture: e.gesture,
        });
        if values == e.properties {
            return;
        }
        if let Some(e) = self.world.as_mut().and_then(|w| w.entities.get_mut(&java)) {
            e.properties = values;
        }
        let m = bp::Metadata::default().properties(mob, &values);
        let runtime = self.actor(java);
        self.send(id::SET_ACTOR_DATA, &bp::set_actor_data(runtime, &m));
    }

    /// Shows the gesture an entity event starts.
    pub(super) fn show_gesture(&mut self, java: i32) {
        self.gestures.retain(|(_, e)| *e != java);
        if let Some(end) = soulshale_platform::time::now().checked_add(GESTURE) {
            self.gestures.push((end, java));
            self.set_gesture(java, true);
        }
    }

    fn set_gesture(&mut self, java: i32, shows: bool) {
        if let Some(e) = self.world.as_mut().and_then(|w| w.entities.get_mut(&java)) {
            e.gesture = shows;
        }
        self.update_properties(java);
    }

    /// Ends the gestures whose time is over.
    pub(crate) fn expire_gestures(&mut self, now: Instant) {
        while let Some(i) = self.gestures.iter().position(|(end, _)| *end <= now) {
            let (_, java) = self.gestures.remove(i);
            self.set_gesture(java, false);
        }
    }
}
