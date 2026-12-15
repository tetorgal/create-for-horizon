//! What a scene draws beyond its resting blocks' models: block entities, blocks on the move and
//! items. One stand-in block entity draws all of it, through the renderers the world uses, with
//! the scene's tick for a clock: a paused scene stands still, and going back turns everything back.

use super::player::Piece;
use crate::glue::contraptions::draw::{Unkept, draw_entity_block, whole_model};
use crate::glue::{Renders, Submit};
use mod_api::{
    BlockEntityDrawContext, BlockEntityPart, ClientHost, Compound, ItemDisplayContext, ItemStack,
    ModBlockEntity, Registrar, SceneBlock, SceneBlockEntity, Tag,
};
use std::cell::RefCell;
use std::rc::Rc;

/// The stand-in's data key: which of the scenes on screen it draws. Nothing else of it changes,
/// as a scene whose block entities change loses its particles.
const SCENE: &str = "PonderScene";
/// A block without a model, whose block entity type the stand-in takes.
const STAND_IN: &str = "create:crushing_wheel_controller";
/// Where the stand-in is, beside the scene's blocks.
const PLACE: [i32; 3] = [-1, 0, -1];
/// How far above the world a scene's blocks stand for what renderers keep by position. Even, so
/// cogs mesh as they do in the scene.
const UP: i32 = 1 << 21;

/// A block the stand-in draws.
pub struct Actor {
    pub piece: Rc<Piece>,
    pub pos: [i32; 3],
    /// Its shift, and degrees about x, then y, then z through its centre.
    pub pose: Option<([f32; 3], [f32; 3])>,
    /// Whether the scene leaves its model to the stand-in.
    pub model: bool,
    pub entity: ModBlockEntity,
}

pub struct Stage {
    pub tick: f32,
    pub actors: Vec<Actor>,
    pub items: Vec<(ItemStack, [f32; 3])>,
}

thread_local! {
    /// What each stand-in draws, by its number.
    static STAGES: RefCell<[Option<Rc<Stage>>; 2]> = const { RefCell::new([None, None]) };
}

pub fn forget() {
    STAGES.with_borrow_mut(|s| *s = [None, None]);
}

/// Where the block at `pos` of a scene stands for its renderers.
pub fn place(pos: [i32; 3]) -> [i32; 3] {
    [pos[0], pos[1] + UP, pos[2]]
}

/// The stand-in drawing `stage` as scene `slot` of those on screen.
pub fn stand_in(host: &dyn ClientHost, slot: usize, stage: Stage) -> Option<SceneBlock> {
    let state = host.block_state_id(STAND_IN)?;
    let id = mod_api::Identifier::parse(crate::glue::kinetics::TYPE).ok()?;
    STAGES.with_borrow_mut(|s| s[slot] = Some(Rc::new(stage)));
    let fields = mod_api::item::containers::ModBlockEntityFields {
        nbt: Compound::from([(SCENE.into(), Tag::Int(slot as i32))]),
        items: Vec::new(),
        data: Vec::new(),
    };
    Some(SceneBlock::new(
        PLACE,
        state,
        Some(SceneBlockEntity::new(id, fields)),
    ))
}

pub fn is_stand_in(entity: &ModBlockEntity) -> bool {
    entity.nbt.contains_key(&SCENE.into())
}

pub fn register(r: &mut dyn Registrar) {
    let Some(kind) = crate::glue::kinetics::kind() else {
        return;
    };
    if let Err(e) = r.block_entity_part(&kind, StandIn) {
        crate::create_log!("[create] Ponder's drawing part was refused: {e:?}");
    }
}

struct StandIn;

#[mod_api::horizon_part]
impl mod_api::BlockPart for StandIn {}

#[mod_api::horizon_part]
impl BlockEntityPart for StandIn {
    fn block_entity_submit(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::BlockEntitySubmitEvent<'_>,
    ) {
        self.submit(host, &mut Submit::of(event));
    }
}

impl Renders for StandIn {
    fn submit(&self, host: &dyn ClientHost, event: &mut Submit<'_>) {
        let Some(Tag::Int(slot)) = event.entity.nbt.get(&SCENE.into()) else {
            return;
        };
        let stage = STAGES.with_borrow(|s| s.get(*slot as usize).cloned().flatten());
        if let Some(stage) = stage {
            event.draw.push();
            event.draw.translate(PLACE.map(|v| -v as f32));
            stage.draw(host, event.draw);
            event.draw.pop();
        }
    }
}

impl Stage {
    fn draw(&self, host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext) {
        for actor in &self.actors {
            draw.push();
            draw.translate(actor.pos.map(|v| v as f32));
            if let Some((shift, [x, y, z])) = actor.pose {
                draw.translate(shift);
                draw.rotate_about([0.0, 0.0, 1.0], z, [0.5; 3]);
                draw.rotate_about([0.0, 1.0, 0.0], y, [0.5; 3]);
                draw.rotate_about([1.0, 0.0, 0.0], x, [0.5; 3]);
            }
            self.draw_actor(host, draw, actor);
            draw.pop();
        }
        for (stack, at) in &self.items {
            draw.push();
            draw.translate(*at);
            // `ItemEntityRenderer`: the item bobs and turns.
            let age = self.tick;
            draw.translate([0.0, (age / 10.0).sin() * 0.1 + 0.1, 0.0]);
            draw.rotate_about([0.0, 1.0, 0.0], (age / 20.0).to_degrees(), [0.0; 3]);
            draw.item(stack, ItemDisplayContext::Ground, None, 0);
            draw.pop();
        }
    }

    fn draw_actor(
        &self,
        host: &dyn ClientHost,
        draw: &mut dyn BlockEntityDrawContext,
        actor: &Actor,
    ) {
        let piece = &actor.piece;
        let props: Vec<(&str, &str)> = piece
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        if actor.model {
            draw.block(piece.state.block(), &props);
        }
        let Some(kind) = piece.kind else {
            if !piece.name.starts_with("create:") {
                draw_entity_block(host, draw, piece.state.block(), &props);
            }
            return;
        };
        let mut inner = Unkept::in_scene(draw, host, f64::from(self.tick));
        let mut event = Submit {
            pos: place(actor.pos),
            block: &piece.name,
            state: piece.state,
            entity: &actor.entity,
            draw: &mut inner,
        };
        crate::glue::submit_all(host, kind, &mut event);
    }
}

/// Whether a block's model is left to its block entity (`RenderShape.ENTITYBLOCK_ANIMATED`,
/// `INVISIBLE`), so the scene must not draw it.
pub fn draws_itself(name: &str) -> bool {
    let Some(name) = name.strip_prefix("create:") else {
        return false;
    };
    matches!(
        name,
        "crushing_wheel_controller" | "water_wheel_structure" | "fake_track"
    ) || create_engine::Block::ALL
        .iter()
        .find(|b| b.name() == name)
        .is_some_and(|b| whole_model(*b))
}
