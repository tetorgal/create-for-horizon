//! Water wheels' material and drawing (`WaterWheelBlockEntity.material`, `WaterWheelRenderer`):
//! a wheel is made of spruce until a player uses planks on it (or on a large wheel's frame), and
//! is drawn turning in that wood. Its flow and speed are `kinetics`'.
//!
//! The material is kept in the wheel's block entity data as Create keeps it (`Material`, a block
//! state's `Name`), which is saved with the block entity and sent to its clients; each wood's
//! wheel models are partials (`part_water_wheel_<wood>`, `part_large_water_wheel_<wood>` and
//! `_extension_<wood>`: Create's models with the wood's planks and log textures).

use super::super::items;
use super::super::kinetics::{self, axis_vector};
use super::super::server::ServerLevel;
use super::super::states;
use super::super::world::with_world;
use crate::glue::names::Named as _;
use create_engine::Block;
use create_engine::client::{Draw, Model};
use create_engine::kinetics::{Axis, Dir};
use create_engine::waterwheel::{DEFAULT_WOOD, wood_of_planks};
use mod_api::{
    BlockEntityPart, BlockPart, BlockState, CanSurviveEvent, ClientHost, Compound, Flow, Hand,
    HostBlockStates, InteractionResult, Registrar, RightClickBlockEvent, ServerHost, Tag,
    UseItemOnEvent,
};

/// The key of a wheel's material in its block entity data (`WaterWheelBlockEntity.write`).
pub const MATERIAL: &str = "Material";

use crate::glue::server::BLOCK_PARTICLE;

/// The wheels' parts: their clicks and their drawing on the kinetic block entity type.
pub(super) fn register(r: &mut dyn Registrar) {
    for block in [
        Block::WaterWheel,
        Block::LargeWaterWheel,
        Block::WaterWheelStructure,
    ] {
        r.block_part(states::key(block), Wheel);
    }
    r.block_part(states::key(Block::WaterWheel), Spaced);
    let large = r.item_key("create:large_water_wheel");
    r.item_part(large, LargeWheelItem);
    let crusher = r.item_key("create:crushing_wheel");
    r.item_part(crusher, CrusherItem);
    let _ = BLOCK_PARTICLE.set(r.particle_key("minecraft:block"));
    let Some(kind) = kinetics::kind() else {
        return;
    };
    if let Err(e) = r.block_entity_part(&kind, Drawn) {
        crate::create_log!("[create] the water wheels' block entity part was refused: {e:?}");
    }
}

/// Whether part `part` of `block` is a wheel this module draws.
pub(super) fn draws_itself(block: Block, part: &Draw) -> bool {
    matches!(
        (block, part.model),
        (Block::WaterWheel, Model::WaterWheel(_)) | (Block::LargeWaterWheel, Model::Own)
    )
}

/// Planks used on a wheel are the block's on the client too (`useItemOn` answers SUCCESS
/// there), so they are not placed against it.
pub(super) fn predict(host: &mut dyn ClientHost, event: &mut RightClickBlockEvent<'_>) -> Flow {
    let click = event.click;
    let Some(level) = host.level(host.dimension()) else {
        return Flow::Continue;
    };
    let state = level
        .block_state(&*host, click.pos)
        .map_or(0, states::id_or_none);
    if state == 0 {
        return Flow::Continue;
    }
    let Some((block, facing)) =
        super::super::client_table(&*host, |t| t.get(state).map(|(b, i)| (b, i.facing))).flatten()
    else {
        return Flow::Continue;
    };
    let master = match block {
        Block::WaterWheel | Block::LargeWaterWheel => click.pos,
        // The frame's wheel is where its facing points, or one further for a corner.
        Block::WaterWheelStructure => {
            let Some(master) = facing.and_then(|f| {
                let one = add(click.pos, f.offset());
                let at = |p: [i32; 3]| {
                    let s = level.block_state(&*host, p).map_or(0, states::id_or_none);
                    super::super::client_table(&*host, |t| t.get(s).map(|(b, i)| (b, i.facing)))
                        .flatten()
                };
                match at(one)? {
                    (Block::LargeWaterWheel, _) => Some(one),
                    (Block::WaterWheelStructure, Some(g)) => {
                        let two = add(one, g.offset());
                        matches!(at(two), Some((Block::LargeWaterWheel, _))).then_some(two)
                    }
                    _ => None,
                }
            }) else {
                return Flow::Continue;
            };
            master
        }
        _ => return Flow::Continue,
    };
    let Some(player) = host.player(click.player) else {
        return Flow::Continue;
    };
    // The block's own use is skipped while sneaking with something in either hand.
    let bypassed = items::sneaking(&*host, player)
        && Hand::BOTH
            .iter()
            .any(|&h| items::held(&*host, player, h).is_some());
    if bypassed {
        return Flow::Continue;
    }
    let Some(wood) = click
        .stack
        .and_then(|s| wood_of_planks(&s.item().name(&*host)))
    else {
        return Flow::Continue;
    };
    let now = host
        .block_entity(level, master)
        .and_then(|e| e.data(&*host))
        .map_or(DEFAULT_WOOD, |d| wood_of(&d));
    if now == wood {
        return Flow::Continue;
    }
    *event.cancellation_result = InteractionResult::Success;
    Flow::Cancel
}

fn add(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// The wood a wheel's block entity data names (spruce when it names none, or one no wheel
/// takes).
pub fn wood_of(data: &Compound) -> &'static str {
    let Some(Tag::Compound(m)) = data.get(&MATERIAL.into()) else {
        return DEFAULT_WOOD;
    };
    match m.get(&"Name".into()) {
        Some(Tag::String(name)) => name
            .to_string()
            .ok()
            .and_then(|n| wood_of_planks(&n))
            .unwrap_or(DEFAULT_WOOD),
        _ => DEFAULT_WOOD,
    }
}

/// `WaterWheelBlock.canSurvive` as one is placed: a water wheel beside it must turn on the same
/// axis, and be beside it along that axis.
struct Spaced;

#[mod_api::horizon_part]
impl BlockPart for Spaced {
    fn can_survive(
        &self,
        level: &dyn mod_api::LevelHost,
        event: &mut CanSurviveEvent,
    ) -> Option<bool> {
        // Horizon passes no side here; treated as the server's view.
        let level = mod_api::LevelSide::Server(level);
        let (level, _) = states::level_view(level);
        let facing_of = |state: BlockState| match states::level_info(level, state)? {
            (Block::WaterWheel, info) => info.facing,
            _ => None,
        };
        let axis = facing_of(event.state)?.axis();
        let pos = [event.pos.x, event.pos.y, event.pos.z];
        for d in Dir::ALL {
            let at = add(pos, d.offset());
            let Some(other) = level.block_state(at).and_then(facing_of) else {
                continue;
            };
            if other.axis() != axis || axis != d.axis() {
                return Some(false);
            }
        }
        None
    }
}

/// `WaterWheelBlock`, `LargeWaterWheelBlock` and `WaterWheelStructuralBlock.useItemOn`: planks
/// of another wood become the wheel's material (`applyMaterialIfValid`).
struct Wheel;

#[mod_api::horizon_part]
impl BlockPart for Wheel {
    fn use_item_on(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseItemOnEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let dimension = click.dimension.key().id().to_owned();
        let item = click.stack.map(|s| s.item().name(&*host));
        let mut lv = ServerLevel::new(host, &dimension)?;
        let dim = lv.dim;
        let state = lv.block(click.pos);
        let block = with_world(|w| w.table.get(state).map(|(b, _)| b)).flatten()?;
        let master = match block {
            Block::WaterWheel | Block::LargeWaterWheel => click.pos,
            // `stillValid` and `getMaster`; a frame without its wheel fails the click.
            _ => match with_world(|w| w.wheel_master(dim, click.pos, state)).flatten() {
                Some(m) => m,
                None => return Some(InteractionResult::Fail),
            },
        };
        let wood = item.as_deref().and_then(wood_of_planks)?;
        let entity = lv.host.block_entity(lv.level, master)?;
        let now = entity.data(&*lv.host).map_or(DEFAULT_WOOD, |d| wood_of(&d));
        if now == wood {
            return None;
        }
        let name = format!("minecraft:{wood}_planks");
        let material = Compound::from([("Name".into(), Tag::String(name.as_str().into()))]);
        let data = Compound::from([(MATERIAL.into(), Tag::Compound(material))]);
        let _ = entity.merge_data(&mut *lv.host, data);
        // `level.levelEvent(PARTICLES_DESTROY_BLOCK, pos, Block.getId(material))`.
        break_effect(&mut lv, master, &name);
        Some(InteractionResult::Success)
    }
}

/// The planks' destroy-block level event at the wheel.
fn break_effect(lv: &mut ServerLevel<'_>, pos: [i32; 3], planks: &str) {
    if let Some(state) = lv
        .host
        .block_key(planks)
        .and_then(|k| BlockState::of(&lv.host.block_states(), k, &[]).ok())
    {
        lv.destroy_effect(pos, state);
    }
}

/// The partial of a wheel in `wood`: the small wheel, or the large one (its extension when it
/// reaches the next wheel along its axis).
fn partial(block: Block, extension: bool, wood: &str) -> Option<mod_api::BlockKey> {
    let wheel = match (block, extension) {
        (Block::WaterWheel, _) => "water_wheel",
        (_, false) => "large_water_wheel",
        (_, true) => "large_water_wheel_extension",
    };
    states::partial(&format!("part_{wheel}_{wood}"))
}

/// The facing a large wheel's partial is drawn in: its blockstate's turn for each axis.
fn large_facing(axis: Axis) -> Dir {
    match axis {
        Axis::X => Dir::East,
        Axis::Y => Dir::Up,
        Axis::Z => Dir::South,
    }
}

/// `WaterWheelRenderer`: the wheel in its material, turning on its axis.
struct Drawn;

#[mod_api::horizon_part]
impl BlockPart for Drawn {}

#[mod_api::horizon_part]
impl BlockEntityPart for Drawn {
    fn block_entity_submit(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::BlockEntitySubmitEvent<'_>,
    ) {
        let event = &mut crate::glue::Submit::of(event);
        let Some(id) = states::id(event.state) else {
            return;
        };
        let Some((block, info)) =
            super::super::client_table(host, |t| t.get(id).map(|(b, i)| (b, *i))).flatten()
        else {
            return;
        };
        if !matches!(block, Block::WaterWheel | Block::LargeWaterWheel) {
            return;
        }
        let speeds = kinetics::speeds_of(&event.entity.nbt);
        let wood = wood_of(&event.entity.nbt);
        let text = host.block_state_string(event.state).unwrap_or_default();
        let (_, own) = states::split(&text);
        let extension = own.contains(&("extension", "true"));
        for d in create_engine::client::draws(block, &info, event.pos, speeds) {
            let facing = match d.model {
                Model::WaterWheel(f) => f,
                Model::Own => large_facing(d.axis),
                _ => continue,
            };
            let Some(part) = partial(block, extension, wood) else {
                continue;
            };
            let draw = &mut *event.draw;
            draw.spin(axis_vector(d.axis), [0.5; 3], d.rpm * 0.3, d.phase);
            draw.block(part, &[("facing", kinetics::dir_name(facing))]);
            draw.still();
        }
        event.draw.keep();
    }
}

/// `WaterWheelBlockEntity.determineAndApplyFlowScore`: the flow at the cells a wheel turns on
/// `axis` reads (`getOffsetsToCheck`) sets its flow score, and it earns the water (or lava)
/// wheel advancement when the flow turns it.
pub fn determine_flow(lv: &mut ServerLevel<'_>, pos: [i32; 3], axis: Axis, large: bool) {
    let offsets = if large {
        create_engine::waterwheel::large_offsets(axis)
    } else {
        create_engine::waterwheel::small_offsets(axis).to_vec()
    };
    let samples: Vec<([i32; 3], [f64; 3])> = offsets
        .into_iter()
        .map(|o| (o, flow_at(lv, add(pos, o))))
        .collect();
    let score = create_engine::waterwheel::flow_score(axis, &samples);
    super::super::advancements::water_wheel(lv, pos, samples.iter().map(|s| s.0), score != 0);
    let dim = lv.dim;
    with_world(|w| w.set_wheel_flow(dim, pos, score));
}

/// The flow at `at` a wheel reads (`getFlowVectorAtPosition`): the fluid's, or a bubble
/// column's straight up or down (`DRAG_DOWN`).
pub fn flow_at(lv: &ServerLevel<'_>, at: [i32; 3]) -> [f64; 3] {
    if let Some(state) = lv.block_state(at)
        && lv.host.block_key("minecraft:bubble_column") == Some(state.block())
    {
        let down = state
            .property(&lv.host.block_states(), "drag")
            .ok()
            .flatten()
            == Some("true");
        return [0.0, if down { -1.0 } else { 1.0 }, 0.0];
    }
    lv.level
        .fluid_flow(&*lv.host, at)
        .map_or([0.0; 3], |v| [v.x, v.y, v.z])
}

/// `LargeWaterWheelBlockItem.place` with `LargeWaterWheelBlock.getStateForPlacement`: where a
/// large wheel clicked on face `face` of the block at `clicked` goes, its axis
/// (`RotatedPillarKineticBlock`'s rule), and whether the eight blocks around it in its plane are
/// free. Refused against a face across its axis, it tries once more a block further out.
pub(crate) fn large_wheel_target(
    lv: &ServerLevel<'_>,
    clicked: [i32; 3],
    face: Dir,
    ctx: create_engine::place::Context,
) -> Option<([i32; 3], Axis, bool)> {
    let facts = lv.host.block_states();
    let free = |p: [i32; 3]| {
        lv.block_state(p)
            .is_some_and(|s| facts.replaceable(s) == Some(true))
    };
    let add = |p: [i32; 3], d: Dir| {
        let o = d.offset();
        [p[0] + o[0], p[1] + o[1], p[2] + o[2]]
    };
    let info = |p: [i32; 3]| {
        let id = lv.block(p);
        (id != 0)
            .then(|| with_world(|w| w.table.get(id).map(|(b, i)| (b, *i))).flatten())
            .flatten()
    };
    // In a row: a large wheel (or one of its frame blocks) clicked on a face along its axis
    // lines the new wheel up with that wheel's centre, so their shafts meet.
    let master = match info(clicked) {
        Some((Block::LargeWaterWheel, i)) => Some((clicked, i.axis)),
        Some((Block::WaterWheelStructure, i)) => i.facing.and_then(|f| {
            let one = add(clicked, f);
            match info(one)? {
                (Block::LargeWaterWheel, w) => Some((one, w.axis)),
                (Block::WaterWheelStructure, g) => {
                    let two = add(one, g.facing?);
                    match info(two)? {
                        (Block::LargeWaterWheel, w) => Some((two, w.axis)),
                        _ => None,
                    }
                }
                _ => None,
            }
        }),
        _ => None,
    };
    // (An addition, while sneaking: Create places against the clicked face.)
    if let Some((centre, Some(axis))) = master
        && ctx.sneaking
        && face.axis() == axis
    {
        // Right against it on its axis, so the shafts join: the wheel behind is the one in the
        // row, not an overlap, so only the plane has to be free.
        let next = add(centre, face);
        let plane_free = free(next)
            && create_engine::waterwheel::plane(axis)
                .into_iter()
                .all(|o| free([next[0] + o[0], next[1] + o[1], next[2] + o[2]]));
        return Some((next, axis, plane_free));
    }
    let pos = if free(clicked) { clicked } else { add(clicked, face) };
    if !free(pos) {
        return None;
    }
    // A shaft (or cog, or wheel) beside it along the side's axis.
    let shaft = |side: Dir| {
        info(add(pos, side)).is_some_and(|(b, i)| {
            matches!(
                b,
                Block::Shaft
                    | Block::PoweredShaft
                    | Block::Cogwheel
                    | Block::LargeCogwheel
                    | Block::WaterWheel
                    | Block::LargeWaterWheel
            ) && i.axis == Some(side.axis())
        })
    };
    let near = create_engine::place::Nearby {
        large_cog_above: None,
        small_cog_clicked: None,
        controller_below: None,
    };
    let (axis, _) = create_engine::place::axis(Block::LargeWaterWheel, ctx, shaft, near)?;
    // `LargeWaterWheelBlock.getStateForPlacement`: only the plane around it must be free; a
    // large wheel behind it makes it that wheel's extension, not an obstacle.
    let fits = |at: [i32; 3]| {
        create_engine::waterwheel::plane(axis)
            .into_iter()
            .all(|o| free([at[0] + o[0], at[1] + o[1], at[2] + o[2]]))
    };
    crate::create_log!("[create] large wheel: clicked {clicked:?} face {face:?} pos {pos:?} axis {axis:?} fits {}", fits(pos));
    if fits(pos) {
        return Some((pos, axis, true));
    }
    let further = add(pos, face);
    if face.axis() != axis && free(further) && fits(further) {
        return Some((further, axis, true));
    }
    Some((pos, axis, false))
}

/// The large wheel item refused before it places (`LargeWaterWheelBlockItem.place` answering
/// FAIL with its message), so the stack never leaves the hand.
pub(crate) struct LargeWheelItem;

#[mod_api::horizon_part]
impl mod_api::ItemPart for LargeWheelItem {
    fn on_item_use_first(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::OnItemUseFirstEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        crate::create_log!("[create] large wheel item use first: {:?} {:?}", click.pos, click.hit.face);
        let player = host.players().acting_player()?;
        let dimension = click.dimension.key().id().to_owned();
        let mut lv = ServerLevel::new(host, &dimension)?;
        let face = Dir::from_offset(click.hit.face)?;
        let [yaw, pitch] = player.entity().rotation(&*lv.host)?;
        let ctx = create_engine::place::Context {
            yaw,
            pitch,
            sneaking: crate::glue::items::sneaking(&*lv.host, player),
            clicked_face: face,
        };
        let (at, axis, fits) = large_wheel_target(&lv, click.pos, face, ctx)?;
        crate::create_log!("[create] large wheel item: {at:?} {axis:?} fits {fits}");
        if fits {
            // Placed where the ghost shows (a row's spot is not the clicked face's).
            if !place_large_wheel(&mut lv, at, axis) {
                return None;
            }
            if !crate::glue::items::creative(&*lv.host, player)
                && let Some(living) = lv.host.living(player.entity())
            {
                let _ = living.set_hand_item(lv.host, click.hand, event.stack.clone().shrink(1));
            }
            let _ = living_swing(&mut lv, player, click.hand);
            return Some(InteractionResult::Success);
        }
        crate::glue::interaction::large_wheel_refused(&mut *lv.host, player, at, axis);
        // The client may have shown the stack used up: write it back at once.
        if let Some(living) = lv.host.living(player.entity()) {
            let _ = living.set_hand_item(lv.host, click.hand, Some(event.stack.clone()));
        }
        Some(InteractionResult::Fail)
    }
}

/// A crushing wheel clicked on the side of another, across its axis: the pair's spot two blocks
/// out, leaving the one-block gap the wheels crush through (`CrushingWheelBlock`'s controller
/// between them), on the same axis; whether both blocks are free.
pub(crate) fn crusher_target(
    lv: &ServerLevel<'_>,
    clicked: [i32; 3],
    face: Dir,
) -> Option<([i32; 3], Axis, bool)> {
    let id = lv.block(clicked);
    let (block, info) = (id != 0)
        .then(|| with_world(|w| w.table.get(id).map(|(b, i)| (b, *i))).flatten())
        .flatten()?;
    let axis = info.axis?;
    if block != Block::CrushingWheel || face.axis() == axis {
        return None;
    }
    let facts = lv.host.block_states();
    let free = |p: [i32; 3]| {
        lv.block_state(p)
            .is_some_and(|s| facts.replaceable(s) == Some(true))
    };
    let o = face.offset();
    let gap = [clicked[0] + o[0], clicked[1] + o[1], clicked[2] + o[2]];
    let at = [gap[0] + o[0], gap[1] + o[1], gap[2] + o[2]];
    Some((at, axis, free(gap) && free(at)))
}

/// The crushing wheel's pairing helper (an addition): placed at `crusher_target` when it fits
/// and the player sneaks, else the item's own placement.
pub(crate) struct CrusherItem;

#[mod_api::horizon_part]
impl mod_api::ItemPart for CrusherItem {
    fn on_item_use_first(
        &self,
        host: &mut dyn ServerHost,
        event: &mut mod_api::OnItemUseFirstEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let player = host.players().acting_player()?;
        if !items::sneaking(&*host, player) || player.may_build(&*host) != Some(true) {
            return None;
        }
        let dimension = click.dimension.key().id().to_owned();
        let mut lv = ServerLevel::new(host, &dimension)?;
        let face = Dir::from_offset(click.hit.face)?;
        let (at, axis, fits) = crusher_target(&lv, click.pos, face)?;
        if !fits {
            return None;
        }
        let name = match axis {
            Axis::X => "x",
            Axis::Y => "y",
            Axis::Z => "z",
        };
        let facts = lv.host.block_states();
        let state = lv
            .host
            .block_state_default(states::key(Block::CrushingWheel))?
            .with(&facts, "axis", name)
            .ok()?;
        lv.set_state(at, state, super::super::server::update_all());
        lv.place_sound(at);
        if !items::creative(&*lv.host, player)
            && let Some(living) = lv.host.living(player.entity())
        {
            let _ = living.set_hand_item(lv.host, click.hand, event.stack.clone().shrink(1));
        }
        Some(InteractionResult::Success)
    }
}

fn living_swing(lv: &mut ServerLevel<'_>, player: mod_api::PlayerRef, hand: mod_api::Hand) -> Option<()> {
    let living = lv.host.living(player.entity())?;
    living.swing(lv.host, hand, true);
    Some(())
}

/// A large wheel's state at `at`: its axis, and `extension` when a large wheel is right behind
/// it (`LargeWaterWheelBlock.getStateForPlacement`).
fn large_wheel_state(lv: &ServerLevel<'_>, at: [i32; 3], axis: Axis) -> Option<BlockState> {
    let behind = add(at, Dir::from_axis(axis, false).offset());
    let id = lv.block(behind);
    let ext = (id != 0)
        && with_world(|w| w.table.get(id).map(|(b, _)| b == Block::LargeWaterWheel))
            .flatten()
            .unwrap_or(false);
    let facts = lv.host.block_states();
    lv.host
        .block_state_default(states::key(Block::LargeWaterWheel))?
        .with(&facts, "axis", axis_name(axis))
        .ok()?
        .with(&facts, "extension", if ext { "true" } else { "false" })
        .ok()
}

/// Places a large wheel at `at`, and makes the one in front of it (if any) its extension.
fn place_large_wheel(lv: &mut ServerLevel<'_>, at: [i32; 3], axis: Axis) -> bool {
    let Some(state) = large_wheel_state(lv, at, axis) else {
        return false;
    };
    if !lv.set_state(at, state, super::super::server::update_all()) {
        return false;
    }
    lv.place_sound(at);
    let ahead = add(at, Dir::from_axis(axis, true).offset());
    let id = lv.block(ahead);
    let is_wheel = (id != 0)
        && with_world(|w| w.table.get(id).map(|(b, i)| b == Block::LargeWaterWheel && i.axis == Some(axis)))
            .flatten()
            .unwrap_or(false);
    if is_wheel && let Some(s) = large_wheel_state(lv, ahead, axis) {
        lv.set_state(ahead, s, super::super::server::update_all());
    }
    true
}

fn axis_name(a: Axis) -> &'static str {
    match a {
        Axis::X => "x",
        Axis::Y => "y",
        Axis::Z => "z",
    }
}
