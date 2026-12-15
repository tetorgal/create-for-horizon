//! What a scene draws beyond its resting blocks' models: block entities, blocks on the move and
//! items. One stand-in block entity draws all of it, through the renderers the world uses, with
//! the scene's tick for a clock: a paused scene stands still, and going back turns everything back.

use super::player::Piece;
use super::posed::{self, Around, Posed};
use crate::glue::contraptions::actor_draw::Drawing;
use crate::glue::contraptions::draw::{Unkept, draw_entity_block, whole_model};
use crate::glue::trains::visuals::draw_bogey;
use crate::glue::{Renders, Submit};
use create_engine::trains::BogeySize;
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
    pub posed: Rc<Posed>,
    /// The breaking texture's stage over it.
    pub crack: Option<u8>,
}

pub struct Stage {
    pub tick: f32,
    pub actors: Vec<Actor>,
    pub items: Vec<(ItemStack, [f32; 3])>,
    pub around: Around,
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
        if let Some(stage) = actor.crack {
            cracks(host, draw, piece, stage);
        }
        if let Some(size) = bogey(&piece.name) {
            let turned = f64::from(actor.posed.animated) / size.wheel_radius();
            let along_x = piece.props.iter().any(|(k, v)| k == "axis" && v == "x");
            draw.push();
            // `AbstractBogeyBlockEntity`'s renderer: from the middle of its block's floor.
            draw.translate([0.5, 0.0, 0.5]);
            if along_x {
                draw.rotate_about([0.0, 1.0, 0.0], 90.0, [0.0; 3]);
            }
            draw_bogey(&mut Drawing(draw), size, turned.to_degrees() as f32);
            draw.pop();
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
        posed::with(Rc::clone(&actor.posed), Rc::clone(&self.around), || {
            crate::glue::submit_all(host, kind, &mut event);
        });
    }
}

fn bogey(name: &str) -> Option<BogeySize> {
    match name {
        "create:small_bogey" => Some(BogeySize::Small),
        "create:large_bogey" => Some(BogeySize::Large),
        _ => None,
    }
}

/// The breaking texture (named in the block atlas by `create-data registry`) over a block's outline.
fn cracks(host: &dyn ClientHost, draw: &mut dyn BlockEntityDrawContext, piece: &Piece, stage: u8) {
    const OUT: f32 = 0.002;
    let sprite = format!("create:block/special/destroy_stage_{}", stage.min(9));
    for b in host.state_outline(piece.state).unwrap_or_default() {
        let lo: [f32; 3] = std::array::from_fn(|i| b[i] as f32 - OUT);
        let hi: [f32; 3] = std::array::from_fn(|i| b[i + 3] as f32 + OUT);
        let p = |x: bool, y: bool, z: bool| {
            let pick = |i: usize, far: bool| if far { hi[i] } else { lo[i] };
            [pick(0, x), pick(1, y), pick(2, z)]
        };
        let (o, i) = (false, true);
        for corners in [
            [p(o, o, o), p(i, o, o), p(i, o, i), p(o, o, i)],
            [p(o, i, o), p(o, i, i), p(i, i, i), p(i, i, o)],
            [p(i, i, o), p(i, o, o), p(o, o, o), p(o, i, o)],
            [p(o, i, i), p(o, o, i), p(i, o, i), p(i, i, i)],
            [p(o, i, o), p(o, o, o), p(o, o, i), p(o, i, i)],
            [p(i, i, i), p(i, o, i), p(i, o, o), p(i, i, o)],
        ] {
            draw.quad(&sprite, corners, [0.0, 0.0, 16.0, 16.0], 0xFF_FFFF);
        }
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
