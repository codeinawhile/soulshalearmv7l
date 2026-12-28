//! Items inside Bedrock block actors.

use soulshale_protocol::components::ids;
use soulshale_protocol::item::ItemStack;

use super::{Enchantments, Items};
use crate::nbt::Compound;

impl Items {
    /// The item a block actor shows (a frame's `Item`); `None` without an item. What is not
    /// seen of it stays out: the pages of a book, and the lore, with which Bedrock would label an
    /// item without a name of its own.
    pub fn framed(&self, stack: &ItemStack, enchantments: &Enchantments) -> Option<Compound> {
        let (id, meta, _, _) = self.parts(stack)?;
        let name = self.names.get(&id)?;
        let mut stack = stack.clone();
        for hidden in [
            Some(ids::WRITTEN_BOOK_CONTENT),
            Some(ids::WRITABLE_BOOK_CONTENT),
            self.lore_component,
        ] {
            if let Some(c) = hidden.filter(|&c| stack.component(c).is_some()) {
                stack.remove_component(c);
            }
        }
        let mut item = Compound::default();
        item.string("Name", name)
            .byte("Count", 1)
            .short("Damage", i16::try_from(meta).unwrap_or(0));
        let tags = self.tags(&stack, id == self.shield, 0, enchantments);
        if !tags.is_empty() {
            item.compound("tag", &Compound::from_little_endian(&tags.0)?);
        }
        Some(item)
    }
}
