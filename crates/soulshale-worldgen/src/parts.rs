//! What the generators of worlds with the same data packs have in common: the parsed features and
//! structures and the biome sources. None of it depends on a seed. The server owns one
//! [`SharedParts`]; it only finds what a generator still holds, so nothing outlives its worlds.

use std::sync::{Arc, Mutex, MutexGuard, Weak};

use serde_json::Value;
use soulshale_datapack::{LoadedPacks, PacksIdentity};
use soulshale_platform::thread::lock_briefly;

use crate::Error;
use crate::biome::{BiomeRegistry, BiomeSource};
use crate::feature::{FlatFeatures, ParsedFeatures};
use crate::structure::ParsedStructures;
use crate::template::StructureTemplateManager;

/// The shared parts of a server's generators.
#[derive(Debug)]
pub struct SharedParts {
    templates: Arc<StructureTemplateManager>,
    kept: Mutex<Kept>,
}

/// The parts in use, of the data packs `packs`. They may still be alive when a list no longer
/// finds them: then they are parsed once more.
#[derive(Debug, Default)]
struct Kept {
    packs: Option<PacksIdentity>,
    biomes: Vec<((), Weak<BiomeRegistry>)>,
    /// By the `biome_source` object.
    sources: Vec<(Value, Weak<BiomeSource>)>,
    /// By the changes of a flat generator.
    features: Vec<(Option<FlatFeatures>, Weak<ParsedFeatures>)>,
    /// By the features their pools place.
    structures: Vec<(Weak<ParsedFeatures>, Weak<ParsedStructures>)>,
}

/// One list of [`Kept`].
type List<K, T> = Vec<(K, Weak<T>)>;

impl SharedParts {
    /// The parts of generators that read their structure templates through `templates`.
    pub fn new(templates: Arc<StructureTemplateManager>) -> Self {
        Self {
            templates,
            kept: Mutex::default(),
        }
    }

    /// The structure template cache.
    pub fn templates(&self) -> &Arc<StructureTemplateManager> {
        &self.templates
    }

    pub(crate) fn biomes(&self, packs: &LoadedPacks) -> Result<Arc<BiomeRegistry>, Error> {
        self.find_or(
            packs,
            |kept| &mut kept.biomes,
            |()| true,
            || Ok(((), BiomeRegistry::load(packs)?)),
        )
    }

    pub(crate) fn source(
        &self,
        json: &Value,
        packs: &LoadedPacks,
        biomes: &BiomeRegistry,
    ) -> Result<Arc<BiomeSource>, Error> {
        self.find_or(
            packs,
            |kept| &mut kept.sources,
            |key| key == json,
            || Ok((json.clone(), BiomeSource::from_json(json, packs, biomes)?)),
        )
    }

    pub(crate) fn features(
        &self,
        packs: &LoadedPacks,
        biomes: &BiomeRegistry,
        flat: Option<&FlatFeatures>,
    ) -> Result<Arc<ParsedFeatures>, Error> {
        self.find_or(
            packs,
            |kept| &mut kept.features,
            |key| key.as_ref() == flat,
            || {
                let parsed = ParsedFeatures::load(packs, biomes, &self.templates, flat)?;
                Ok((flat.cloned(), parsed))
            },
        )
    }

    pub(crate) fn structures(
        &self,
        packs: &LoadedPacks,
        biomes: &BiomeRegistry,
        features: &Arc<ParsedFeatures>,
    ) -> Result<Arc<ParsedStructures>, Error> {
        self.find_or(
            packs,
            |kept| &mut kept.structures,
            |key| std::ptr::eq(key.as_ptr(), Arc::as_ptr(features)),
            || {
                let parsed = ParsedStructures::load(packs, biomes, features, &self.templates)?;
                Ok((Arc::downgrade(features), parsed))
            },
        )
    }

    /// The part of `list` whose key is `wanted`, else a new one of `load`. That runs without the
    /// lock: it takes long, and a thread of low priority may run it. Of two threads that load the
    /// same part, both go on with the first one's.
    fn find_or<K, T>(
        &self,
        packs: &LoadedPacks,
        list: impl Fn(&mut Kept) -> &mut List<K, T>,
        wanted: impl Fn(&K) -> bool,
        load: impl FnOnce() -> Result<(K, T), Error>,
    ) -> Result<Arc<T>, Error> {
        let find = |kept: &mut Kept| {
            list(kept)
                .iter()
                .find_map(|(key, part)| wanted(key).then(|| part.upgrade()).flatten())
        };
        if let Some(part) = self.kept_of(packs).as_deref_mut().and_then(find) {
            return Ok(part);
        }
        let (key, part) = load()?;
        let Some(mut kept) = self.kept_of(packs) else {
            return Ok(Arc::new(part));
        };
        if let Some(part) = find(&mut kept) {
            return Ok(part);
        }
        let part = Arc::new(part);
        let list = list(&mut kept);
        list.retain(|(_, part)| part.strong_count() > 0);
        list.push((key, Arc::downgrade(&part)));
        Ok(part)
    }

    /// The parts of `packs`: those of other data packs are forgotten. `None` while a thread of low
    /// priority that has the lock gets no core: then a generator has parts of its own.
    fn kept_of(&self, packs: &LoadedPacks) -> Option<MutexGuard<'_, Kept>> {
        let mut kept = lock_briefly(&self.kept)?;
        if !kept.packs.as_ref().is_some_and(|p| p.is_of(packs)) {
            *kept = Kept {
                packs: Some(packs.identity()),
                ..Kept::default()
            };
        }
        Some(kept)
    }
}
