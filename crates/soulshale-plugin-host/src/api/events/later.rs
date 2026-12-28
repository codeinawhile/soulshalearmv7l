//! What the handlers of a dispatch set through its out records, as the inputs the later ones
//! read (as if the event were one shared object).

use std::cell::Cell;

use serde_json::Value;
use soulshale_abi::{ItemStack, Items, Key, Str, Uuid, item_stack, key};

use super::convert::{Conv, ItemsSlot};
use crate::api::{InventoriesRead, InventoriesWrite};
use crate::events::bus::Scope;
use crate::events::server_events::component_of;
use crate::events::{NewText, TextSlot};

/// The slot of an item entity that holds its stack.
const CONTENTS: &str = "contents";

/// The most stacks of a list the server takes.
const MAX_STACKS: usize = 256;

/// A value handlers may keep pointers into until the dispatch ends.
pub(super) enum Kept {
    Text(String),
    Texts(
        #[expect(dead_code, reason = "the texts the second list points into")] Vec<String>,
        Vec<Str>,
    ),
    Keys(Vec<Key>),
    Stacks(Vec<ItemStack>),
}

impl Conv<'_> {
    fn keep(&mut self, value: Kept) -> &Kept {
        self.kept.push(value);
        &self.kept[self.kept.len() - 1]
    }

    fn keep_text(&mut self, text: String) -> Str {
        match self.keep(Kept::Text(text)) {
            Kept::Text(text) => Str::new(text),
            _ => Str::EMPTY,
        }
    }

    fn keep_texts(&mut self, texts: Vec<String>) -> Items<Str> {
        let strs = texts.iter().map(|t| Str::new(t)).collect();
        match self.keep(Kept::Texts(texts, strs)) {
            Kept::Texts(_, strs) => Items::new(strs),
            _ => Items::EMPTY,
        }
    }

    fn keep_stacks(&mut self, stacks: Vec<ItemStack>) -> Items<ItemStack> {
        match self.keep(Kept::Stacks(stacks)) {
            Kept::Stacks(stacks) => Items::new(stacks),
            _ => Items::EMPTY,
        }
    }

    /// `at` takes the text as the handler gave it (a command line, SNBT, a name); whether one
    /// set it.
    pub(crate) fn set_text(&mut self, at: &mut Str, slot: &TextSlot) -> bool {
        let Some((text, _)) = slot.fresh() else {
            return false;
        };
        let text = text.as_str().to_owned();
        *at = self.keep_text(text);
        true
    }

    /// [`Self::set_text`] of a JSON text component; an empty text stays empty (none is shown).
    pub(crate) fn set_component(&mut self, at: &mut Str, slot: &TextSlot) -> bool {
        let Some((text, _)) = slot.fresh() else {
            return false;
        };
        let text = if text.as_str().is_empty() {
            String::new()
        } else {
            component_of(text.clone())
        };
        *at = self.keep_text(text);
        true
    }

    /// [`Self::set_text`] of a chat message, which is plain text; a whole chat line leaves the
    /// message as it is.
    pub(crate) fn set_message(&mut self, at: &mut Str, slot: &TextSlot) -> bool {
        let text = match slot.fresh() {
            None | Some((_, true)) => return false,
            Some((NewText::Plain(text), _)) => text.clone(),
            Some((NewText::Json(json), _)) => match serde_json::from_str(json) {
                Ok(component) => plain(&component),
                Err(_) => json.clone(),
            },
        };
        *at = self.keep_text(text);
        true
    }

    /// The four lines of a sign from a JSON array of texts.
    pub(super) fn set_lines(
        &mut self,
        (at, json): (&mut Items<Str>, &mut Items<Str>),
        lines: &mut SignLines,
        slot: &TextSlot,
    ) {
        if let Some((text, _)) = slot.fresh()
            && lines.update(text.as_str())
        {
            (*at, *json) = self.sign_lines(lines);
        }
    }

    /// The lines of a sign as plain text and as JSON text components.
    pub(super) fn sign_lines(&mut self, lines: &SignLines) -> (Items<Str>, Items<Str>) {
        let texts = self.keep_texts(lines.lines.iter().map(plain).collect());
        (texts, self.keep_texts(lines.styled()))
    }

    /// The suggestions of a JSON array of strings or of `{"text": .., "tooltip": ..}`.
    pub(crate) fn set_suggestions(&mut self, at: &mut Items<Str>, slot: &TextSlot) {
        if let Some((text, _)) = slot.fresh()
            && let Ok(list) = serde_json::from_str::<Vec<Value>>(text.as_str())
        {
            let text = |v: Value| v.as_str().or_else(|| v["text"].as_str()).map(str::to_owned);
            *at = self.keep_texts(list.into_iter().filter_map(text).collect());
        }
    }

    /// The keys of names separated by spaces.
    pub(super) fn set_keys(&mut self, at: &mut Items<Key>, slot: &TextSlot) {
        if let Some((text, _)) = slot.fresh() {
            let keys = text.as_str().split_ascii_whitespace().map(Conv::key);
            let keys = keys.filter(|&k| k != key::NONE).collect();
            if let Kept::Keys(keys) = self.keep(Kept::Keys(keys)) {
                *at = Items::new(keys);
            }
        }
    }

    /// The player, name and properties of a profile (the session server's JSON object); what it
    /// leaves out stays.
    pub(crate) fn set_profile(
        &mut self,
        (player, name, properties): (&mut Uuid, &mut Str, &mut Str),
        slot: &TextSlot,
    ) {
        let Some((text, _)) = slot.fresh() else {
            return;
        };
        let Ok(profile) = serde_json::from_str::<Value>(text.as_str()) else {
            return;
        };
        if let Some(id) = profile["id"].as_str().and_then(super::game::parse_uuid) {
            *player = Uuid::from_u128(id);
        }
        if let Some(new) = profile["name"].as_str().filter(|n| !n.is_empty()) {
            *name = self.keep_text(new.to_owned());
        }
        if let list @ Value::Array(_) = &profile["properties"] {
            *properties = self.keep_text(list.to_string());
        }
    }

    /// `at` takes the stacks a handler set; whether one did.
    pub(crate) fn set_items(&mut self, at: &mut Items<ItemStack>, slot: &ItemsSlot) -> bool {
        let Some(stacks) = slot.fresh(self) else {
            return false;
        };
        let stacks = Conv::items(&stacks);
        *at = self.keep_stacks(stacks);
        true
    }

    /// [`Self::set_items`] of slots: an empty stack keeps its place.
    pub(super) fn set_slots(&mut self, at: &mut Items<ItemStack>, slot: &ItemsSlot) {
        if let Some(stacks) = slot.fresh(self) {
            *at = self.keep_stacks(stacks);
        }
    }

    /// `at` takes the one stack a handler set.
    pub(super) fn set_item(&mut self, at: &mut ItemStack, slot: &ItemsSlot) {
        if let Some(stacks) = slot.fresh(self) {
            *at = Conv::items(&stacks).pop().unwrap_or(item_stack::EMPTY);
        }
    }
}

/// The plain text of a JSON text component, as `Component::plain` of the server.
fn plain(component: &Value) -> String {
    fn collect(part: &Value, out: &mut String) {
        match part {
            Value::String(text) => out.push_str(text),
            Value::Array(parts) => parts.iter().for_each(|p| collect(p, out)),
            Value::Object(fields) => {
                let text = ["text", "fallback", "translate", "keybind", "selector"]
                    .iter()
                    .find_map(|&name| fields.get(name)?.as_str());
                out.push_str(text.unwrap_or_default());
                if let Some(extra) = fields.get("extra") {
                    collect(extra, out);
                }
            }
            Value::Number(_) | Value::Bool(_) => out.push_str(&part.to_string()),
            Value::Null => {}
        }
    }
    let mut out = String::new();
    collect(component, &mut out);
    out
}

/// The lines of a `SIGN_CHANGE` between its handlers, which read them as plain text: a line one
/// gives back as it read it keeps the formatting an earlier one set.
pub(super) struct SignLines {
    lines: Vec<Value>,
    /// The lines the player wrote, in the style the sign has: that of a line set as a string.
    styles: Vec<Value>,
    /// A handler of several set them.
    set: bool,
}

impl SignLines {
    /// The lines of a JSON array of text components.
    pub(super) fn new(json: &str) -> SignLines {
        let styles: Vec<Value> = serde_json::from_str(json).unwrap_or_default();
        SignLines {
            lines: styles.iter().map(|l| Value::String(plain(l))).collect(),
            styles,
            set: false,
        }
    }

    /// The lines as JSON text components with their formatting.
    fn styled(&self) -> Vec<String> {
        let line = |(line, style): (&Value, &Value)| match (line, style) {
            (Value::String(_), Value::Object(style)) => {
                let mut styled = style.clone();
                styled.insert("text".to_owned(), line.clone());
                Value::Object(styled).to_string()
            }
            _ => line.to_string(),
        };
        self.lines.iter().zip(&self.styles).map(line).collect()
    }

    /// Takes over the lines a handler set; whether they are up to four texts.
    fn update(&mut self, json: &str) -> bool {
        let Ok(mut new) = serde_json::from_str::<Vec<Value>>(json) else {
            return false;
        };
        if new.len() > 4 {
            return false;
        }
        new.resize(4, Value::String(String::new()));
        for (new, old) in new.iter_mut().zip(&self.lines) {
            if new.as_str().is_some_and(|text| text == plain(old)) {
                new.clone_from(old);
            }
        }
        self.lines = new;
        self.set = true;
        true
    }

    /// The lines as a JSON array, once a handler of several set them.
    pub(super) fn json(self) -> Option<String> {
        self.set.then(|| Value::Array(self.lines).to_string())
    }
}

/// The drops of a `BLOCK_DROP` between its handlers: the list and the item entities, which other
/// handlers change instead (their stacks, `add`, a removal), say the same.
pub(super) struct BlockDrops<'a> {
    world: u32,
    entities: &'a [Uuid],
    /// The stack of each entity.
    stacks: Vec<ItemStack>,
    /// The drops without an entity.
    others: Vec<ItemStack>,
    /// A handler set the list.
    set: bool,
    /// What drops after the last [`Self::update`].
    now: Vec<ItemStack>,
}

impl<'a> BlockDrops<'a> {
    pub(super) fn new(world: u32, entities: &'a [Uuid], drops: &[ItemStack]) -> BlockDrops<'a> {
        let (stacks, others) = drops.split_at(entities.len().min(drops.len()));
        BlockDrops {
            world,
            entities,
            stacks: stacks.to_vec(),
            others: others.to_vec(),
            set: false,
            now: Vec::new(),
        }
    }

    /// Takes over what the handlers changed since the last call: a list they set goes to the
    /// entities left in `add`, in order (as the server does after the event), and an entity
    /// without a stack in it out of `add`. The drops now.
    pub(super) fn update(
        &mut self,
        (conv, scope): (&mut Conv<'_>, &mut Scope<'_>),
        slot: &ItemsSlot,
        add: &[Cell<u8>],
    ) -> Items<ItemStack> {
        let set = slot.fresh(conv).map(|stacks| Conv::items(&stacks));
        let mut new = set.map(|mut stacks| {
            stacks.truncate(MAX_STACKS);
            stacks.into_iter()
        });
        let mut now = Vec::with_capacity(self.stacks.len());
        for ((&entity, stack), add) in self.entities.iter().zip(&mut self.stacks).zip(add) {
            if add.get() == 0 {
                continue;
            }
            let next = new
                .as_ref()
                .map(|stacks| stacks.as_slice().first().copied());
            // Without its world the stack stays the one known.
            let mut there = Ok(*stack);
            scope.with_world(self.world, &mut |world| {
                there = InventoriesRead::slot(world, entity, CONTENTS);
                if there.is_ok()
                    && let Some(Some(next)) = next
                {
                    // One it cannot write it gets from the list after the event.
                    let _ = InventoriesWrite::set_slot(world, entity, CONTENTS, next);
                }
            });
            // A handler removed the entity.
            let Ok(there) = there else {
                continue;
            };
            if there != *stack {
                conv.release_later(there);
            }
            *stack = match next {
                None => there,
                Some(Some(next)) => next,
                Some(None) => {
                    add.set(0);
                    continue;
                }
            };
            if let Some(stacks) = &mut new {
                stacks.next();
            }
            if *stack != item_stack::EMPTY {
                now.push(*stack);
            }
        }
        if let Some(rest) = new {
            self.others = rest.collect();
            self.set = true;
        }
        now.extend(&self.others);
        self.now.clone_from(&now);
        conv.keep_stacks(now)
    }

    /// What drops, for the caller to release, once a handler set the list and another one ran.
    pub(super) fn list(&self, conv: &Conv<'_>) -> Option<Vec<ItemStack>> {
        let stacks = self.set.then_some(&self.now)?;
        Some(stacks.iter().filter_map(|&s| conv.copy(s)).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::SignLines;

    #[test]
    fn a_sign_line_given_back_as_read_keeps_its_formatting() {
        // As values: the order of the fields depends on the features of `serde_json`.
        let line = |lines: &SignLines| -> serde_json::Value {
            serde_json::from_str(&lines.styled()[1]).expect("JSON")
        };
        let mut lines = SignLines::new(r#"["a",{"text":"b","color":"blue"},"",""]"#);
        let blue = |text| serde_json::json!({"text": text, "color": "blue"});
        assert_eq!(line(&lines), blue("b"));
        assert!(lines.update(r#"[{"text":"a","color":"red"},{"text":"b","bold":true}]"#));
        // The next handler read "a" and "b" and changes the second line.
        assert!(lines.update(r#"["a","c","",""]"#));
        assert!(!lines.update("no lines"));
        // The string takes the style of the sign.
        assert_eq!(line(&lines), blue("c"));
        let json = lines.json().unwrap_or_default();
        let lines: serde_json::Value = serde_json::from_str(&json).unwrap_or_default();
        let expected = serde_json::json!([{"text": "a", "color": "red"}, "c", "", ""]);
        assert_eq!(lines, expected);
    }
}
