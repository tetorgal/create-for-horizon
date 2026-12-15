//! What a scene's blocks hold, in the form this mod's renderers read from a block entity.

use super::player::Piece;
use crate::glue::kinetics;
use create_engine::ponder::scene::{Creature, Frame, Shown};
use create_engine::schematic::Nbt;
use mod_api::{ClientHost, Compound, ModBlockEntity, SceneParticle, Tag};

fn float(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

/// The block entity of `piece` as it stands in this frame; `saved`: what the schematic keeps for it.
pub fn entity(
    _host: &dyn ClientHost,
    _piece: &Piece,
    _saved: Option<&Nbt>,
    shown: &Shown<'_>,
) -> ModBlockEntity {
    let mut entity = ModBlockEntity::default();
    entity.nbt.insert(
        kinetics::SPEEDS.into(),
        Tag::List(vec![float(shown.rpm), float(shown.rpm)]),
    );
    entity
}

/// A parrot's or mob's saved data.
pub fn creature(_creature: &Creature<'_>) -> Compound {
    Compound::new()
}

/// The particles that start in this tick.
pub fn particles(_host: &dyn ClientHost, _frame: &Frame<'_>, _tick: f32) -> Vec<SceneParticle> {
    Vec::new()
}
