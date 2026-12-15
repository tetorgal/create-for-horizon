//! Ponder's index (`AllCreatePonderTags`, `AllCreatePonderScenes`): its tags, and each scene's
//! items, schematic and instructions, from the generated storyboards.

use super::json::Json;
use super::storyboards::STORYBOARDS;
use std::sync::OnceLock;

pub struct Catalog {
    pub tags: Vec<Tag>,
    pub scenes: Vec<Entry>,
}

/// `PonderTag`.
pub struct Tag {
    pub id: String,
    pub icon: String,
    /// Whether the index shows it (`addToIndex`).
    pub index: bool,
    pub items: Vec<String>,
    pub main_item: Option<String>,
}

/// `StoryBoardEntry`.
pub struct Entry {
    /// The schematic, `create:ponder/<path>.nbt`.
    pub path: String,
    /// The scene's id, which its captions' language keys start with.
    pub key: String,
    pub items: Vec<String>,
    pub tags: Vec<String>,
    /// `configureBasePlate`: x and z offset, and the plate's size.
    pub bounds: [i32; 3],
    /// `scaleSceneView`.
    pub scale: f32,
    /// `setSceneOffsetY`.
    pub offset: f32,
    pub duration: f32,
    pub(super) ops: Vec<Json>,
}

impl Catalog {
    /// The one catalogue, read when first asked for.
    pub fn get() -> &'static Catalog {
        static CATALOG: OnceLock<Catalog> = OnceLock::new();
        CATALOG.get_or_init(|| {
            Json::parse(STORYBOARDS)
                .and_then(|j| Catalog::read(&j))
                .unwrap_or(Catalog {
                    tags: Vec::new(),
                    scenes: Vec::new(),
                })
        })
    }

    fn read(j: &Json) -> Option<Catalog> {
        let tags = j.get("tags")?.list()?.iter().map(|t| {
            Some(Tag {
                id: t.get("id")?.text()?.to_owned(),
                icon: t.get("icon")?.text()?.to_owned(),
                index: t.get("index")?.bool()?,
                items: t.get("items")?.texts()?,
                main_item: t.get("main_item").and_then(Json::text).map(str::to_owned),
            })
        });
        let scenes = j.get("scenes")?.list()?.iter().map(|s| {
            Some(Entry {
                path: s.get("path")?.text()?.to_owned(),
                key: s.get("key")?.text()?.to_owned(),
                items: s.get("items")?.texts()?,
                tags: s.get("tags")?.texts()?,
                bounds: s.get("bounds")?.pos()?,
                scale: s.get("scale")?.number()?,
                offset: s.get("offset")?.number()?,
                duration: s.get("duration")?.number()?,
                ops: s.get("ops")?.list()?.to_vec(),
            })
        });
        Some(Catalog {
            tags: tags.collect::<Option<_>>()?,
            scenes: scenes.collect::<Option<_>>()?,
        })
    }

    /// The first scene about `item`.
    pub fn for_item(&self, item: &str) -> Option<usize> {
        self.scenes
            .iter()
            .position(|s| s.items.iter().any(|i| i == item))
    }

    /// The scenes about `item`, in the order Ponder shows them.
    pub fn scenes_of<'a>(&'a self, item: &'a str) -> impl Iterator<Item = usize> + 'a {
        self.scenes
            .iter()
            .enumerate()
            .filter(move |(_, s)| s.items.iter().any(|i| i == item))
            .map(|(i, _)| i)
    }

    /// The tags `item` is in.
    pub fn tags_of<'a>(&'a self, item: &'a str) -> impl Iterator<Item = usize> + 'a {
        self.tags
            .iter()
            .enumerate()
            .filter(move |(_, t)| t.items.iter().any(|i| i == item))
            .map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_storyboard_is_read() {
        let c = Catalog::get();
        assert_eq!((c.tags.len(), c.scenes.len()), (18, 169));
        for s in &c.scenes {
            assert!(!s.items.is_empty() && !s.ops.is_empty(), "{}", s.path);
            for t in &s.tags {
                assert!(c.tags.iter().any(|tag| tag.id == *t), "{}: {t}", s.path);
            }
        }
    }

    #[test]
    fn items_find_their_scenes_and_tags() {
        let c = Catalog::get();
        let first = c.for_item("create:shaft").unwrap();
        assert_eq!(c.scenes[first].path, "shaft/relay");
        assert_eq!(c.scenes_of("create:shaft").next(), Some(first));
        assert!(
            c.tags_of("create:shaft")
                .any(|t| c.tags[t].id == "kinetic_relays")
        );
        assert_eq!(c.for_item("minecraft:stone"), None);
    }
}
