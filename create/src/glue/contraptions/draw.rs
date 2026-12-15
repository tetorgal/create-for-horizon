//! Moving structures on clients. A structure travels in its anchor's block entity data
//! (`Contraption`), which the game sends to every client that sees the anchor (when its chunk
//! is sent and whenever it changes), and the anchor's block entity draws it: each block's model
//! (`BlockEntityDrawContext::block`) under a pose turning about the bearing's axis (`spin`, kept
//! between frames like the kinetic parts) or moved along its line each frame from the offset
//! and speed it was sent with. Elevators run their own ticks on the client, as Create's do.

use super::super::server::ServerLevel;
use super::super::states;
use super::super::subsystem::Subsystem;
use super::super::world::{level_index, with_world};
use super::actor_draw::{self, Frame, Motion};
use super::state_text;
use crate::glue::names::Named as _;
use create_engine::Block;
use create_engine::client::{self, Draw, Model};
use create_engine::contraption::Turn;
use create_engine::elevator::{ColumnKey, Elevator};
use create_engine::kinetics::{Axis, Dir};
use mod_api::{
    BlockEntityDrawContext, BlockEntityOnLoadEvent, BlockEntityPart,
    BlockEntityRenderBoundingBoxEvent, BlockEntityViewDistanceEvent, BlockKey, BlockPart,
    ClientHost, Compound, Host, LevelRef, Registrar, RegistrationContext, Tag,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI32, Ordering};

/// The key in the anchor's block entity data under which its structure is.
pub const KEY: &str = "Contraption";
/// A rope or elevator pulley's offset at rest, in its block entity's data: a rope pulley's
/// rope length, an elevator's -1 once it came apart (`ElevatorPulleyBlockEntity.disassemble`);
/// none for one never run (0).
pub const PULLEY_REST: &str = "PulleyRest";

const TURN: i32 = 0;
const GLIDE: i32 = 1;
const CLOCK: i32 = 2;
const ELEVATOR: i32 = 3;

/// How far from the camera anchors draw their structures, in blocks.
const VIEW_DISTANCE: f64 = 256.0;

/// Each structure written gets a new number, so a client knows it changed.
static REVISION: AtomicI32 = AtomicI32::new(1);

/// The drawing of moving structures: its part on the kinetic block entity type, and the
/// client's elevators. After `Kinetics` in `SUBSYSTEMS`, which declares the type.
pub struct Drawing;

impl Subsystem for Drawing {
    fn synced_keys(&self) -> &'static [&'static str] {
        &[
            KEY,
            PULLEY_REST,
            super::LAST_EXCEPTION,
            actor_draw::ACTORS,
            actor_draw::PSI,
            actor_draw::CONTROLS_OFF,
            super::lifts::FLOORS,
        ]
    }

    fn draws_itself(&self, _block: Block, part: &Draw) -> bool {
        matches!(part.model, Model::BearingTop(_) | Model::BearingTopMetal(_))
    }

    fn animated(&self, block: Block, _pos: [i32; 3], entity: &mod_api::ModBlockEntity) -> bool {
        redraws_each_frame(&entity.nbt)
            || (holds_structure(&entity.nbt) && actor_draw::view(&entity.nbt).is_some())
            || actor_draw::animated(block, entity)
    }

    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        let Some(kind) = super::super::kinetics::kind() else {
            crate::create_log!(
                "[create] contraptions: the kinetic block entity type is not registered yet"
            );
            return;
        };
        if let Err(e) = crate::glue::drawing_part(r, &kind, || StructurePart) {
            crate::create_log!("[create] the contraption drawing part was refused: {e:?}");
        }
        if let Err(e) = crate::glue::drawing_part(r, &kind, || actor_draw::PlacedActors) {
            crate::create_log!("[create] the actors' drawing part was refused: {e:?}");
        }
    }

    fn world_closed(&self) {
        LOADED.with_borrow_mut(Vec::clear);
        POSED_SENT.with_borrow_mut(std::collections::HashSet::clear);
        actor_draw::forget();
    }

    /// Anchors that came back with a structure in their data that is not running (one that
    /// stopped after its column was last written): they draw nothing.
    fn level_tick(&self, lv: &mut ServerLevel<'_>) {
        let dim = lv.dim;
        let loaded: Vec<[i32; 3]> = LOADED.with_borrow_mut(|l| {
            if l.is_empty() {
                return Vec::new();
            }
            let mine = l.iter().filter(|e| e.0 == dim).map(|e| e.1).collect();
            l.retain(|e| e.0 != dim);
            mine
        });
        for pos in loaded {
            if !anchors(dim, pos) {
                hide(lv, pos);
            }
        }
        send_posed_controls(lv);
    }

    fn client_tick(&self, host: &mut dyn ClientHost) {
        client_tick(host);
    }

    /// The contraption controls on the carts and train carriages near the player
    /// ([`POSED_CHANNEL`]).
    fn server_message(&self, _host: &mut dyn ClientHost, channel: &str, data: &[u8]) -> bool {
        if channel != POSED_CHANNEL {
            return false;
        }
        if let Some(all) = create_engine::actors::PosedControls::decode_all(data) {
            POSED.with_borrow_mut(|p| *p = all);
        }
        true
    }

    fn client_reset(&self) {
        client_reset();
    }

    fn models_baked(&self, host: &mut dyn ClientHost) {
        super::vanilla_draw::models_baked(host);
    }
}

thread_local! {
    /// Anchors loaded with a structure in their data (dimension, position), for the level tick.
    static LOADED: RefCell<Vec<(usize, [i32; 3])>> = const { RefCell::new(Vec::new()) };
}

/// Whether the block at `pos` anchors a running structure.
fn anchors(dim: usize, pos: [i32; 3]) -> bool {
    with_world(|w| {
        let d = &w.dims[dim];
        let l = &d.lifts;
        d.windmills.contains_key(&pos)
            || d.pistons.contains_key(&pos)
            || l.clocks.contains_key(&pos)
            || l.pulleys.contains_key(&pos)
            || l.elevators.contains_key(&pos)
            || d.gantries.iter().any(|g| {
                let o = g.carriage_facing.opposite().offset();
                [0, 1, 2].map(|i| g.start[i] + o[i]) == pos
            })
    })
    .unwrap_or(false)
        || super::lifts::mirroring(dim, pos)
}

/// Linear motion and limited turns need a new pose every frame: `spin` cannot stop at a limit.
fn redraws_each_frame(data: &Compound) -> bool {
    let Some(Tag::Compound(c)) = data.get(&KEY.into()) else {
        return false;
    };
    match int(c, "Kind") {
        Some(GLIDE | ELEVATOR) => true,
        // A sequenced turn, or one carrying stabilized structures (drawn where they hang).
        Some(TURN) => {
            get_float(c, "Limit").is_some()
                || c.contains_key(&"Subs".into())
                || c.contains_key(&"Still".into())
        }
        Some(CLOCK) => c.contains_key(&"Subs".into()) || c.contains_key(&"Still".into()),
        _ => false,
    }
}

/// Whether `data` holds a structure (a key taken away reaches clients as absent:
/// `kinetics::synced`).
fn holds_structure(data: &Compound) -> bool {
    matches!(
        super::super::kinetics::synced(data, KEY),
        Some(Tag::Compound(_))
    )
}

// ---------------------------------------------------------------------------------------------
// Server: writing a structure into its anchor

/// `blocks` (offsets in whole blocks from the anchor) with their states, and what the block
/// entity of each shows (`Contraption.updateTags`: what contraption `key` carries for it, by the
/// same offset). Clients light them where they are drawn.
fn blocks_tags(
    c: &mut Compound,
    suffix: &str,
    lv: &ServerLevel<'_>,
    key: [i32; 3],
    blocks: &[([i32; 3], u32)],
) {
    let host = &*lv.host;
    let mut entities = super::actors::shown_entities(lv, key);
    if !entities.is_empty() {
        c.insert(
            format!("Entities{suffix}").as_str().into(),
            Tag::List(
                blocks
                    .iter()
                    .map(|(o, _)| Tag::Compound(entities.remove(o).unwrap_or_default()))
                    .collect(),
            ),
        );
    }
    c.insert(
        format!("Blocks{suffix}").as_str().into(),
        Tag::IntArray(blocks.iter().flat_map(|(o, _)| *o).collect()),
    );
    c.insert(
        format!("States{suffix}").as_str().into(),
        Tag::List(
            blocks
                .iter()
                .map(|(_, s)| Tag::String(state_text(host, *s).unwrap_or_default().as_str().into()))
                .collect(),
        ),
    );
}

fn float(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

fn axis_index(a: Axis) -> i32 {
    match a {
        Axis::X => 0,
        Axis::Y => 1,
        Axis::Z => 2,
    }
}

/// Puts `c` (none: takes it away) in the data of the block entity at `anchor`, which sends it
/// to the clients that see it.
fn write(lv: &mut ServerLevel<'_>, anchor: [i32; 3], c: Option<Compound>) {
    let Some(entity) = lv.host.block_entity(lv.level, anchor) else {
        return;
    };
    let Some(mut data) = entity.data(&*lv.host) else {
        return;
    };
    match c {
        Some(mut c) => {
            c.insert(
                "Rev".into(),
                Tag::Int(REVISION.fetch_add(1, Ordering::Relaxed)),
            );
            c.insert("Since".into(), Tag::Long(lv.game_time()));
            data.insert(KEY.into(), Tag::Compound(c));
        }
        None => {
            if data.remove(&KEY.into()).is_none() {
                return;
            }
        }
    }
    let _ = entity.replace_data(&mut *lv.host, data);
}

/// The pulley at `pos` came to rest `offset` blocks out (see `PULLEY_REST`).
pub(super) fn set_pulley_rest(lv: &mut ServerLevel<'_>, pos: [i32; 3], offset: i32) {
    if let Some(entity) = lv.host.block_entity(lv.level, pos) {
        let data = Compound::from([(PULLEY_REST.into(), Tag::Int(offset))]);
        let _ = entity.merge_data(&mut *lv.host, data);
    }
}

/// The anchor at `anchor` draws nothing (its structure stopped or came apart).
pub(super) fn hide(lv: &mut ServerLevel<'_>, anchor: [i32; 3]) {
    write(lv, anchor, None);
    actor_draw::hide_actors(lv, anchor);
}

/// A bearing's structure (offsets from the bearing) turning about its axis through the
/// bearing's middle: from `turn`'s angle now at its speed (`MechanicalBearingBlockEntity.angle`
/// and `getAngularSpeed`).
pub(super) fn show_turn(
    lv: &mut ServerLevel<'_>,
    anchor: [i32; 3],
    blocks: &[([i32; 3], u32)],
    subs: &[create_engine::contraption::Stabilized],
    still: &[[i32; 3]],
    axis: Axis,
    turn: Turn,
) {
    let mut c = Compound::new();
    c.insert("Kind".into(), Tag::Int(TURN));
    blocks_tags(&mut c, "", lv, anchor, blocks);
    subs_tags(&mut c, lv, anchor, subs.iter().map(|s| (0, s)));
    still_tag(&mut c, still);
    c.insert("Axis".into(), Tag::Int(axis_index(axis)));
    let now = lv.game_time();
    c.insert("Angle".into(), float(turn.angle_at(now)));
    c.insert("Rpm".into(), float(turn.rpm));
    // What is left of a sequenced turn from now.
    if let Some(l) = turn.limit {
        let left = (l - (turn.angle_at(now) - turn.angle).abs()).max(0.0);
        c.insert("Limit".into(), float(left));
    }
    write(lv, anchor, Some(c));
}

/// The mechanical bearings of a turning structure whose tops turn back against it
/// (`StabilizedBearingMovementBehaviour`), for its clients.
fn still_tag(c: &mut Compound, still: &[[i32; 3]]) {
    if !still.is_empty() {
        c.insert("Still".into(), Tag::IntArray(still.iter().flatten().copied().collect()));
    }
}

/// The stabilized structures riding a turning structure, for its clients: each one's bearing,
/// facing and the part it rides (a clock's hand), and its blocks.
fn subs_tags<'a>(
    c: &mut Compound,
    lv: &ServerLevel<'_>,
    anchor: [i32; 3],
    subs: impl Iterator<Item = (u8, &'a create_engine::contraption::Stabilized)>,
) {
    let mut heads = Vec::new();
    for (i, (hand, sub)) in subs.enumerate() {
        heads.extend(sub.bearing);
        heads.push(Dir::ALL.iter().position(|d| *d == sub.facing).unwrap_or(0) as i32);
        heads.push(i32::from(hand));
        let key = create_engine::contraption::sub_key(anchor, i);
        blocks_tags(c, &format!("S{i}"), lv, key, &sub.blocks);
    }
    if !heads.is_empty() {
        c.insert("Subs".into(), Tag::IntArray(heads));
    }
}

/// A structure moving along a line: its blocks (offsets from `origin`, itself from the anchor)
/// at `origin + dir × offset` now, moving `per_tick` blocks a tick, within `clamp`; `rope`: a
/// rope pulley's, with rope down to its magnet.
pub(super) struct Glide<'a> {
    /// The contraption whose carried block entities it shows (`actors`' key).
    pub key: [i32; 3],
    pub origin: [i32; 3],
    pub blocks: &'a [([i32; 3], u32)],
    pub dir: [i32; 3],
    pub offset: f32,
    pub per_tick: f32,
    pub clamp: Option<(f32, f32)>,
    pub rope: bool,
}

pub(super) fn show_glide(lv: &mut ServerLevel<'_>, anchor: [i32; 3], g: Glide<'_>) {
    let mut c = Compound::new();
    c.insert("Kind".into(), Tag::Int(GLIDE));
    blocks_tags(&mut c, "", lv, g.key, g.blocks);
    c.insert("Origin".into(), Tag::IntArray(g.origin.to_vec()));
    c.insert("Dir".into(), Tag::IntArray(g.dir.to_vec()));
    c.insert("Offset".into(), float(g.offset));
    c.insert("PerTick".into(), float(g.per_tick));
    if let Some((lo, hi)) = g.clamp {
        c.insert("Min".into(), float(lo));
        c.insert("Max".into(), float(hi));
    }
    if g.rope {
        c.insert("Rope".into(), Tag::Byte(1));
    }
    write(lv, anchor, Some(c));
}

/// A clockwork bearing's hands (offsets from the bearing), each turning about its axis from its
/// angle now at its degrees a tick.
pub(super) struct Hands<'a> {
    pub hour: &'a [([i32; 3], u32)],
    pub minute: &'a [([i32; 3], u32)],
    pub axis: Axis,
    pub angles: (f32, f32),
    pub speeds: (f32, f32),
    /// The stabilized structures riding the hands (0 the hour's, 1 the minute's).
    pub subs: &'a [(u8, create_engine::contraption::Stabilized)],
    /// The mechanical bearings on them whose tops turn back against them.
    pub still: &'a [[i32; 3]],
}

pub(super) fn show_clock(lv: &mut ServerLevel<'_>, anchor: [i32; 3], h: Hands<'_>) {
    let mut c = Compound::new();
    c.insert("Kind".into(), Tag::Int(CLOCK));
    blocks_tags(&mut c, "", lv, anchor, h.hour);
    blocks_tags(&mut c, "2", lv, anchor, h.minute);
    subs_tags(&mut c, lv, anchor, h.subs.iter().map(|(hand, s)| (*hand, s)));
    still_tag(&mut c, h.still);
    c.insert("Axis".into(), Tag::Int(axis_index(h.axis)));
    c.insert("Angle".into(), float(h.angles.0));
    c.insert("Angle2".into(), float(h.angles.1));
    c.insert("Speed".into(), float(h.speeds.0));
    c.insert("Speed2".into(), float(h.speeds.1));
    write(lv, anchor, Some(c));
}

/// An elevator: where it is, its speed, the floor it is called to, its anchor, column and
/// blocks. The client runs its ticks on from there.
pub(super) fn show_elevator(
    lv: &mut ServerLevel<'_>,
    anchor: [i32; 3],
    e: &Elevator,
    rpm: f32,
    target: Option<i32>,
) {
    let mut c = Compound::new();
    c.insert("Kind".into(), Tag::Int(ELEVATOR));
    blocks_tags(&mut c, "", lv, anchor, &e.blocks);
    let y = e.y.to_bits();
    let nums = vec![
        e.anchor[0],
        e.anchor[1],
        e.anchor[2],
        e.initial,
        e.offset.to_bits() as i32,
        (y >> 32) as i32,
        y as i32,
        e.prev.to_bits() as i32,
        i32::from(e.arrived),
        e.range,
        e.column.x,
        e.column.z,
        e.column.side as i32,
        e.contact_y,
        e.min_contact,
        e.max_contact,
        i32::from(target.is_some()),
        target.unwrap_or(0),
        rpm.to_bits() as i32,
    ];
    c.insert("Nums".into(), Tag::IntArray(nums));
    write(lv, anchor, Some(c));
}

// ---------------------------------------------------------------------------------------------
// Reading it back

fn int(c: &Compound, key: &str) -> Option<i32> {
    match c.get(&key.into()) {
        Some(Tag::Int(v)) => Some(*v),
        _ => None,
    }
}

fn get_float(c: &Compound, key: &str) -> Option<f32> {
    match c.get(&key.into()) {
        Some(Tag::Float(v)) => Some(f32::from_bits(*v)),
        _ => None,
    }
}

fn ints<'a>(c: &'a Compound, key: &str) -> &'a [i32] {
    match c.get(&key.into()) {
        Some(Tag::IntArray(v)) => v,
        _ => &[],
    }
}

fn vec3(v: &[i32]) -> [i32; 3] {
    [0, 1, 2].map(|i| v.get(i).copied().unwrap_or(0))
}

/// A block of a structure as the client draws it: its offset, block and properties.
struct Drawn {
    at: [f32; 3],
    state: mod_api::BlockState,
    /// What its block entity showed when the structure took it (`Contraption.updateTags`).
    entity: Option<mod_api::ModBlockEntity>,
    block: BlockKey,
    props: Vec<(String, String)>,
    /// The Create block and facts of its state.
    create: Option<(create_engine::Block, create_engine::parts::StateInfo)>,
    /// A mechanical bearing whose top turns back against the structure carrying it
    /// (`StabilizedBearingMovementBehaviour`): drawn apart, still.
    stabilizing: bool,
}

/// A stabilized structure riding a turning one, as its client draws it: its bearing (offset from
/// the anchor), that bearing's facing and its blocks.
struct SubDrawn {
    bearing: [i32; 3],
    facing: Dir,
    /// The part it rides: 0, or a clock's minute hand 1.
    hand: u8,
    blocks: Vec<Drawn>,
}

/// The stabilized structures of a structure's data (`subs_tags`), and its blocks (`parts`, one
/// list a part it turns) told which bearings' tops turn back against it (`still_tag`).
fn drawn_subs(host: &dyn Host, c: &Compound, parts: &mut [&mut Vec<Drawn>]) -> Vec<SubDrawn> {
    let still: Vec<[i32; 3]> = ints(c, "Still")
        .as_chunks::<3>()
        .0
        .iter()
        .map(|v| [v[0], v[1], v[2]])
        .collect();
    let subs: Vec<SubDrawn> = ints(c, "Subs")
        .as_chunks::<5>()
        .0
        .iter()
        .enumerate()
        .map(|(i, h)| SubDrawn {
            bearing: [h[0], h[1], h[2]],
            facing: Dir::ALL[h[3].clamp(0, 5) as usize],
            hand: h[4].clamp(0, 1) as u8,
            blocks: drawn_blocks(host, c, &format!("S{i}")),
        })
        .collect();
    for part in parts.iter_mut() {
        for b in part.iter_mut() {
            b.stabilizing = still.contains(&b.at.map(|v| v.round() as i32));
        }
    }
    subs
}

fn drawn_blocks(host: &dyn Host, c: &Compound, suffix: &str) -> Vec<Drawn> {
    let offsets = ints(c, &format!("Blocks{suffix}"));
    let entities = match c.get(&format!("Entities{suffix}").as_str().into()) {
        Some(Tag::List(l)) => l.as_slice(),
        _ => &[],
    };
    let Some(Tag::List(texts)) = c.get(&format!("States{suffix}").as_str().into()) else {
        return Vec::new();
    };
    offsets
        .as_chunks::<3>()
        .0
        .iter()
        .zip(texts)
        .enumerate()
        .filter_map(|(i, (o, t))| {
            let Tag::String(t) = t else { return None };
            let text = t.to_string_lossy();
            let state = host.block_state_id(&text)?;
            let (_, props) = states::split(&text);
            let create = states::id(state).and_then(|id| {
                super::super::client_table(host, |t| t.get(id).map(|(b, i)| (b, *i))).flatten()
            });
            let entity = match entities.get(i) {
                Some(Tag::Compound(e)) if !e.is_empty() => {
                    let mut entity = mod_api::ModBlockEntity::default();
                    entity.nbt = e.clone();
                    Some(entity)
                }
                _ => None,
            };
            Some(Drawn {
                stabilizing: false,
                at: o.map(|v| v as f32),
                state,
                entity,
                block: state.block(),
                create,
                props: props
                    .into_iter()
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .collect(),
            })
        })
        .collect()
}

enum Shape {
    Turn {
        blocks: Vec<Drawn>,
        axis: [f32; 3],
        /// The angle at `since`, and the speed from then.
        angle: f32,
        since: f64,
        rpm: f32,
        /// The degrees a sequenced turn may still go from `since`.
        limit: Option<f32>,
        subs: Vec<SubDrawn>,
    },
    Glide {
        blocks: Vec<Drawn>,
        origin: [f32; 3],
        dir: [f32; 3],
        offset: f32,
        per_tick: f32,
        since: f64,
        clamp: Option<(f32, f32)>,
        rope: bool,
    },
    Clock {
        hour: Vec<Drawn>,
        minute: Vec<Drawn>,
        axis: [f32; 3],
        angles: (f32, f32),
        speeds: (f32, f32),
        since: f64,
        subs: Vec<SubDrawn>,
    },
    Elevator {
        blocks: Vec<Drawn>,
        e: Elevator,
        rpm: f32,
        target: Option<i32>,
        /// Its height a tick before, to draw between ticks.
        prev_y: f64,
    },
}

/// The axis `v` (a unit axis vector) lies along.
fn axis_enum(v: [f32; 3]) -> Axis {
    if v[0] != 0.0 {
        Axis::X
    } else if v[2] != 0.0 {
        Axis::Z
    } else {
        Axis::Y
    }
}

fn axis_vector(i: i32) -> [f32; 3] {
    match i {
        0 => [1.0, 0.0, 0.0],
        2 => [0.0, 0.0, 1.0],
        _ => [0.0, 1.0, 0.0],
    }
}

fn parse(host: &dyn Host, c: &Compound) -> Option<Shape> {
    let since = match c.get(&"Since".into()) {
        Some(Tag::Long(t)) => *t as f64,
        _ => 0.0,
    };
    Some(match int(c, "Kind")? {
        TURN => {
            let mut blocks = drawn_blocks(host, c, "");
            let subs = drawn_subs(host, c, &mut [&mut blocks]);
            Shape::Turn {
                blocks,
                axis: axis_vector(int(c, "Axis")?),
                angle: get_float(c, "Angle").unwrap_or(0.0),
                since,
                rpm: get_float(c, "Rpm").unwrap_or(0.0),
                limit: get_float(c, "Limit"),
                subs,
            }
        }
        GLIDE => Shape::Glide {
            blocks: drawn_blocks(host, c, ""),
            origin: vec3(ints(c, "Origin")).map(|v| v as f32),
            dir: vec3(ints(c, "Dir")).map(|v| v as f32),
            offset: get_float(c, "Offset").unwrap_or(0.0),
            per_tick: get_float(c, "PerTick").unwrap_or(0.0),
            since,
            clamp: get_float(c, "Min").zip(get_float(c, "Max")),
            rope: c.get(&"Rope".into()).is_some(),
        },
        CLOCK => {
            let (mut hour, mut minute) = (drawn_blocks(host, c, ""), drawn_blocks(host, c, "2"));
            let subs = drawn_subs(host, c, &mut [&mut hour, &mut minute]);
            Shape::Clock {
                hour,
                minute,
                axis: axis_vector(int(c, "Axis")?),
                angles: (get_float(c, "Angle")?, get_float(c, "Angle2")?),
                speeds: (get_float(c, "Speed")?, get_float(c, "Speed2")?),
                since,
                subs,
            }
        }
        ELEVATOR => {
            let n = ints(c, "Nums");
            let at = |i: usize| n.get(i).copied();
            let f = |i: usize| at(i).map(|v| f32::from_bits(v as u32));
            let y = f64::from_bits((at(5)? as u32 as u64) << 32 | at(6)? as u32 as u64);
            let e = Elevator {
                anchor: [at(0)?, at(1)?, at(2)?],
                initial: at(3)?,
                offset: f(4)?,
                y,
                prev: f(7)?,
                arrived: at(8)? != 0,
                range: at(9)?,
                column: ColumnKey {
                    x: at(10)?,
                    z: at(11)?,
                    side: Dir::ALL[at(12)?.clamp(0, 5) as usize],
                },
                contact_y: at(13)?,
                min_contact: at(14)?,
                max_contact: at(15)?,
                blocks: Vec::new(),
            };
            Shape::Elevator {
                blocks: drawn_blocks(host, c, ""),
                rpm: f(18)?,
                target: (at(16)? != 0).then_some(at(17)?),
                prev_y: y,
                e,
            }
        }
        _ => return None,
    })
}

// ---------------------------------------------------------------------------------------------
// Client

/// How a structure's blocks are lit as they are drawn (`ContraptionMatrices.getLight`: the world's
/// light where each block is now).
#[derive(Clone, Copy)]
enum Lighting {
    /// Drawn spinning (`spin`): the level lights each block where it turns to, each frame
    /// (`level_light`).
    Host,
    /// Drawn where `WorldPose` puts it this frame: each block reads the light at its cell.
    Sampled(WorldPose),
}

/// Where a structure's blocks are this frame: the anchor, and a transform from block-local to
/// anchor-relative coordinates (relative, so `f32` keeps its precision far from the origin).
#[derive(Clone, Copy)]
struct WorldPose {
    anchor: [i32; 3],
    local: create_engine::math::Mat4,
}

impl WorldPose {
    fn translated(anchor: [i32; 3], shift: [f32; 3]) -> Self {
        use create_engine::math::{Mat4, Vec3};
        Self {
            anchor,
            local: Mat4::from_translation(Vec3::new(shift[0], shift[1], shift[2])),
        }
    }

    fn turned(anchor: [i32; 3], axis: [f32; 3], degrees: f32) -> Self {
        use create_engine::math::{Mat4, Vec3};
        let centre = Vec3::splat(0.5);
        let turn = match axis_enum(axis) {
            Axis::X => Mat4::from_rotation_x(degrees.to_radians()),
            Axis::Y => Mat4::from_rotation_y(degrees.to_radians()),
            Axis::Z => Mat4::from_rotation_z(degrees.to_radians()),
        };
        Self {
            anchor,
            local: Mat4::from_translation(centre) * turn * Mat4::from_translation(-centre),
        }
    }

    /// The world cell the block at `local` (its corner, in blocks from the anchor) has its
    /// centre in.
    fn cell(self, local: [f32; 3]) -> [i32; 3] {
        use create_engine::math::Vec3;
        let at = self
            .local
            .transform_point3(Vec3::new(local[0], local[1], local[2]) + Vec3::splat(0.5))
            .to_array();
        [0, 1, 2].map(|i| self.anchor[i] + at[i].floor() as i32)
    }

    /// The packed light at the block at `local`'s cell (16 times sky light in bits 0..8, 16 times
    /// block light in bits 8..16, as the draw context takes it), the cell found as
    /// `BlockEntityRenderHelper.getLightPos` does. A cell the client holds no chunk for reads as
    /// the game's light query does there: full sky, no block light.
    fn light(self, host: &dyn ClientHost, level: Option<&LevelRef>, local: [f32; 3]) -> u32 {
        let at = self.cell(local);
        let read = |layer, unloaded: i32| {
            let v = level.and_then(|l| l.brightness(host, layer, at));
            v.unwrap_or(unloaded).clamp(0, 15) as u32 * 16
        };
        read(mod_api::LightLayer::Sky, 15) | read(mod_api::LightLayer::Block, 0) << 8
    }
}

struct Shown {
    rev: i32,
    shape: Shape,
    /// Where offset 0 of a gliding structure was last drawn, in the world (for clicks).
    drawn_at: Option<[f64; 3]>,
    /// The axis and angle a turning structure with actors or controls was last drawn at (for
    /// clicks).
    turned: Option<(Axis, f32)>,
    /// An elevator's column's floors (`namesList`), and the call and floors its controls were
    /// last set to show (`syncControlDisplays`).
    floors: Vec<create_engine::elevator::Floor>,
    synced: Option<(i32, Vec<create_engine::elevator::Floor>)>,
}

thread_local! {
    /// The structures this client draws, by their anchor.
    static SHOWN: RefCell<HashMap<[i32; 3], Shown>> = RefCell::new(HashMap::new());
}

fn client_reset() {
    SHOWN.with_borrow_mut(HashMap::clear);
    POSED.with_borrow_mut(Vec::clear);
    actor_draw::client_reset();
}

/// Each client tick: elevators run on as the server runs them, and the contraption controls on
/// moving structures run their animations (`ContraptionControlsMovement.tick`): on an elevator
/// the floor they show (`tickFloorSelection`, set to the floor called when the floors or the
/// call change, `syncControlDisplays`) and the indicator toward the floor called.
fn client_tick(_host: &mut dyn ClientHost) {
    SHOWN.with_borrow_mut(|s| {
        for (pos, shown) in s.iter_mut() {
            if let Shape::Elevator {
                e,
                rpm,
                target,
                prev_y,
                ..
            } = &mut shown.shape
            {
                *prev_y = e.y;
                if !e.settled(*target) {
                    e.tick(pos[1], *rpm, *target);
                }
            }
            let controls: Vec<[i32; 3]> = shape_blocks(&shown.shape)
                .iter()
                .filter(|b| is_controls(b))
                .map(|b| b.at.map(|v| v.round() as i32))
                .collect();
            if controls.is_empty() {
                continue;
            }
            let Shape::Elevator { e, target, .. } = &shown.shape else {
                for local in controls {
                    actor_draw::with_controls(*pos, local, |a| a.tick());
                }
                continue;
            };
            let current = (e.y + f64::from(e.contact_y)).round() as i32;
            let client_target = target.unwrap_or(current);
            let sync = (client_target, shown.floors.clone());
            let resync = shown.synced.as_ref() != Some(&sync);
            let index = create_engine::elevator::floor_index(&shown.floors, client_target);
            let view = actor_draw::ElevatorView {
                floors: &shown.floors,
                target: client_target,
                min_contact: e.min_contact,
                max_contact: e.max_contact,
            };
            for local in controls {
                actor_draw::with_controls(*pos, local, |a| {
                    if resync && let Some(i) = index {
                        a.index = i;
                    }
                    view.select(&mut a.index);
                    a.tick_elevator(client_target, current);
                });
            }
            if resync {
                shown.synced = Some(sync);
            }
        }
    });
}

/// The blocks a structure draws (a clock's hour hand's and minute hand's).
fn shape_blocks(shape: &Shape) -> Vec<&Drawn> {
    match shape {
        Shape::Turn { blocks, .. }
        | Shape::Glide { blocks, .. }
        | Shape::Elevator { blocks, .. } => blocks.iter().collect(),
        Shape::Clock { hour, minute, .. } => hour.iter().chain(minute).collect(),
    }
}

fn is_controls(b: &Drawn) -> bool {
    matches!(
        b.create,
        Some((create_engine::Block::ContraptionControls, _))
    )
}

/// Draws a structure's blocks; `actors`: its actors' moving parts this frame (none: at rest).
fn draw_blocks(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    anchor: [i32; 3],
    blocks: &[Drawn],
    actors: Option<&Frame<'_>>,
    lighting: Lighting,
) {
    let own = draw.light();
    // The level once for the whole structure: each block reads its light from it.
    let level = matches!(lighting, Lighting::Sampled(_))
        .then(|| host.level(host.dimension()))
        .flatten();
    // Horizon: no switch to the level's light for a whole structure; the draw's own light.
    let _ = matches!(lighting, Lighting::Host);
    for b in blocks {
        let props: Vec<(&str, &str)> = b
            .props
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        if let Lighting::Sampled(pose) = lighting {
            draw.set_light(pose.light(host, level.as_ref(), b.at));
        }
        draw.push();
        draw.translate(b.at);
        // What its block entity holds first: a translucent model (a nixie tube's glass) then
        // blends over it rather than hiding it.
        if let (Some((block, _)), Some(entity)) = (b.create, &b.entity) {
            draw_carried(host, draw, anchor, b, block, entity);
        }
        draw.block(b.block, &props);
        // A sliding door rides hidden (`Contraption.capture`), so its block above draws
        // nothing: its block entity's renderer draws the panel (`SlidingDoorRenderer`).
        if let Some((block, _)) = b.create
            && create_engine::dye::is_sliding_door(block)
        {
            let local = b.at.map(|v| v.round() as i32);
            crate::glue::decor::doors::draw_riding(draw, anchor, local, b.block, &props);
        }
        if let Some((block, info)) = b.create {
            let actor = actors.filter(|_| actor_draw::draws(block));
            draw_parts(draw, block, &info, &props, actor.is_some(), b.stabilizing);
            match actor {
                Some(frame) => {
                    let local = b.at.map(|v| v.round() as i32);
                    actor_draw::draw_moving(draw, frame, block, &info, local);
                }
                // No word of its actors yet (or a clock's hands): at rest.
                None if actor_draw::draws(block)
                    && block != create_engine::Block::MechanicalDrill =>
                {
                    let rest = actor_draw::Doing {
                        lit: true,
                        ..actor_draw::Doing::default()
                    };
                    actor_draw::actor_parts(&mut actor_draw::Drawing(draw), block, &info, &rest);
                }
                None => {}
            }
        } else {
            draw_entity_block(host, draw, b.block, &props);
            if let Some(entity) = &b.entity {
                let id = b.block.name(host);
                if super::vanilla_draw::draws(&id) {
                    super::vanilla_draw::draw(host, draw, &id, &props, &entity.nbt);
                }
            }
        }
        // `BlazeBurnerMovementBehaviour.renderInContraption`: a carried burner's blaze.
        if b.block == states::key(create_engine::Block::BlazeBurner) {
            let prop = |k: &str| props.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
            let heat = match prop("blaze") {
                Some("smouldering") => create_engine::fan::Heat::Smouldering,
                Some("fading") => create_engine::fan::Heat::Fading,
                Some("kindled") => create_engine::fan::Heat::Kindled,
                Some("seething") => create_engine::fan::Heat::Seething,
                _ => create_engine::fan::Heat::None,
            };
            let facing = prop("facing")
                .and_then(|f| {
                    create_engine::kinetics::Dir::ALL
                        .into_iter()
                        .find(|d| crate::glue::kinetics::dir_name(*d) == f)
                })
                .unwrap_or(create_engine::kinetics::Dir::South);
            let hash = (b.at[0] as i32 * 31 + b.at[1] as i32) * 31 + b.at[2] as i32;
            crate::glue::processing::burner_draw::draw_moving(draw, heat, facing, hash);
        }
        draw.pop();
    }
    draw.set_light(own);
}

/// A vanilla block whose block entity draws all of it (`RenderShape.ENTITYBLOCK_ANIMATED`: a
/// chest, an ender chest, a shulker box), as `renderBlockEntities` draws it riding: its item's
/// model as authored (the same special renderer), turned to the block's facing as
/// `ChestRenderer` turns it (`-facing.toYRot()` about its middle), closed.
pub(crate) fn draw_entity_block(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    block: BlockKey,
    props: &[(&str, &str)],
) {
    let id = block.name(host);
    let drawn = matches!(
        id.as_str(),
        "minecraft:chest" | "minecraft:trapped_chest" | "minecraft:ender_chest"
    ) || id.ends_with("shulker_box");
    if !drawn {
        return;
    }
    let Some(stack) = host
        .block_item(block)
        .and_then(|i| mod_api::ItemStack::new(i, 1))
    else {
        return;
    };
    let prop = |k: &str| props.iter().find(|(n, _)| *n == k).map(|(_, v)| *v);
    let y_rot = match prop("facing") {
        Some("west") => 90.0,
        Some("north") => 180.0,
        Some("east") => 270.0,
        _ => 0.0,
    };
    draw.push();
    if let Some(f) = prop("facing").filter(|_| id.ends_with("shulker_box")) {
        // `ShulkerBoxRenderer`: the box turned from up to its facing.
        let (axis, deg) = match f {
            "down" => ([1.0, 0.0, 0.0], 180.0),
            "north" => ([1.0, 0.0, 0.0], -90.0),
            "south" => ([1.0, 0.0, 0.0], 90.0),
            "west" => ([0.0, 0.0, 1.0], 90.0),
            "east" => ([0.0, 0.0, 1.0], -90.0),
            _ => ([1.0, 0.0, 0.0], 0.0),
        };
        draw.rotate_about(axis, deg, [0.5; 3]);
    } else {
        draw.rotate_about([0.0, 1.0, 0.0], -y_rot, [0.5; 3]);
    }
    draw.translate([0.5; 3]);
    draw.item(&stack, mod_api::ItemDisplayContext::None, None, 0);
    draw.pop();
}

/// Blocks whose block entity is not drawn while it rides (`MovementBehaviour
/// .disableBlockEntityRendering`): their movement draws them (`renderInContraption`).
fn drawn_by_movement(block: create_engine::Block) -> bool {
    use create_engine::Block as B;
    matches!(
        block,
        B::Deployer
            | B::MechanicalDrill
            | B::MechanicalSaw
            | B::MechanicalHarvester
            | B::MechanicalRoller
            | B::PortableStorageInterface
            | B::PortableFluidInterface
            | B::BlazeBurner
            | B::MechanicalBearing
    )
}

/// `BlockEntityRenderHelper.renderBlockEntities` for one block of a structure: what its block
/// entity held, drawn by each subsystem as its renderer draws it (`Subsystem::draw_carried`),
/// for a position of its own far from the world's blocks (`anchor`, the block's offset, and
/// far up), with the structure keeping what it draws.
fn draw_carried(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    anchor: [i32; 3],
    b: &Drawn,
    block: create_engine::Block,
    entity: &mod_api::ModBlockEntity,
) {
    if drawn_by_movement(block) {
        return;
    }
    let pos = [
        anchor[0] + b.at[0] as i32,
        anchor[1] + b.at[1] as i32 + CARRIED_UP,
        anchor[2] + b.at[2] as i32,
    ];
    let name = format!("create:{}", block.name());
    let mut inner = Unkept::new(draw);
    let mut event = crate::glue::Submit {
        pos,
        block: &name,
        state: b.state,
        entity,
        draw: &mut inner,
    };
    for s in super::super::SUBSYSTEMS {
        s.draw_carried(host, block, &mut event);
    }
}

/// How far up a riding block entity's stand-in position is ([`draw_carried`]): above any level.
const CARRIED_UP: i32 = 1 << 20;

/// A draw context whose `keep` does nothing: the structure keeps what is drawn, or not. A
/// part a block entity turns (`spin`) is drawn at its phase, still: the structure's own turn is
/// the draw's spin, which a spin inside it would replace (and a riding block entity's kinetic
/// parts stand still, as its speed is not carried).
pub(crate) struct Unkept<'a> {
    draw: &'a mut dyn BlockEntityDrawContext,
    turned: bool,
    /// A screen scene's clock in ticks, in place of the game's: turning parts are drawn where it
    /// has turned them to.
    scene: Option<(&'a dyn ClientHost, f64)>,
}

impl<'a> Unkept<'a> {
    fn new(draw: &'a mut dyn BlockEntityDrawContext) -> Self {
        Unkept {
            draw,
            turned: false,
            scene: None,
        }
    }

    /// For a scene on a screen, at `clock` ticks.
    pub(crate) fn in_scene(
        draw: &'a mut dyn BlockEntityDrawContext,
        host: &'a dyn ClientHost,
        clock: f64,
    ) -> Self {
        Unkept {
            draw,
            turned: false,
            scene: Some((host, clock)),
        }
    }

    fn clock(&self) -> Option<f64> {
        self.scene.map(|(_, clock)| clock)
    }
}

impl Drop for Unkept<'_> {
    fn drop(&mut self) {
        if self.turned {
            self.draw.pop();
        }
    }
}

impl BlockEntityDrawContext for Unkept<'_> {
    fn push(&mut self) {
        self.draw.push();
    }
    fn pop(&mut self) {
        self.draw.pop();
    }
    fn translate(&mut self, by: [f32; 3]) {
        self.draw.translate(by);
    }
    fn rotate_about(&mut self, axis: [f32; 3], degrees: f32, pivot: [f32; 3]) {
        self.draw.rotate_about(axis, degrees, pivot);
    }
    fn scale(&mut self, by: [f32; 3]) {
        self.draw.scale(by);
    }
    fn keep(&mut self) {}
    fn partial(&self) -> f32 {
        self.clock()
            .map_or_else(|| self.draw.partial(), |t| t.rem_euclid(1.0) as f32)
    }
    fn game_time(&self) -> i64 {
        self.clock()
            .map_or_else(|| self.draw.game_time(), |t| t.floor() as i64)
    }
    fn animation_time(&self) -> f64 {
        self.clock().unwrap_or_else(|| self.draw.animation_time())
    }
    fn light(&self) -> u32 {
        self.draw.light()
    }
    fn set_light(&mut self, light: u32) {
        self.draw.set_light(light);
    }
    fn quad(&mut self, sprite: &str, corners: [[f32; 3]; 4], uv: [f32; 4], tint: u32) -> bool {
        self.draw.quad(sprite, corners, uv, tint)
    }
    fn cube(
        &mut self,
        from: [f32; 3],
        to: [f32; 3],
        faces: [Option<mod_api::CubeFace<'_>>; 6],
        tint: u32,
    ) -> bool {
        self.draw.cube(from, to, faces, tint)
    }
    fn block(&mut self, block: BlockKey, properties: &[(&str, &str)]) -> bool {
        self.draw.block(block, properties)
    }
    fn item(
        &mut self,
        stack: &mod_api::ItemStack,
        display: mod_api::ItemDisplayContext,
        owner_yaw: Option<f32>,
        seed: i32,
    ) -> bool {
        self.draw.item(stack, display, owner_yaw, seed)
    }
    fn spin(&mut self, axis: [f32; 3], pivot: [f32; 3], degrees_per_tick: f32, phase: f32) {
        if self.turned {
            self.draw.pop();
        }
        self.draw.push();
        let turned = f64::from(degrees_per_tick) * self.clock().unwrap_or(0.0);
        let degrees = (turned + f64::from(phase)).rem_euclid(360.0);
        self.draw.rotate_about(axis, degrees as f32, pivot);
        self.turned = true;
    }
    fn still(&mut self) {
        if self.turned {
            self.draw.pop();
            self.turned = false;
        }
    }
    fn model(&mut self, model: mod_api::ModelRef, tint: u32) -> Result<(), mod_api::ModelError> {
        self.draw.model(model, tint)
    }
    fn terrain_model(
        &mut self,
        model: mod_api::ModelRef,
        options: mod_api::TerrainModelOptions<'_>,
    ) -> Result<(), mod_api::TerrainModelError> {
        // A screen's scene samples the terrain's materials from the wrong places of their
        // sprites: there a model is drawn in the block entities' own.
        let Some((host, _)) = self.scene else {
            return self.draw.terrain_model(model, options);
        };
        match options
            .uv_shift
            .and_then(|_| crate::glue::models::of(host, model))
        {
            Some(elements) => {
                crate::glue::models::shifted(self, &elements, options.tint, options.uv_shift);
                Ok(())
            }
            None => self
                .draw
                .model(model, 0xFF00_0000 | options.tint)
                .map_err(mod_api::TerrainModelError::Model),
        }
    }
    fn text(
        &mut self,
        text: &mod_api::Text,
        at: [f32; 2],
        color: u32,
        glowing: bool,
        outline: Option<u32>,
    ) -> Result<f32, mod_api::TextFormError> {
        self.draw.text(text, at, color, glowing, outline)
    }
    fn text_width(&self, text: &mod_api::Text) -> Result<f32, mod_api::TextFormError> {
        self.draw.text_width(text)
    }
    fn model_part(&mut self, part: &mod_api::ModelPart, sprite: &str, tint: u32) -> bool {
        self.draw.model_part(part, sprite, tint)
    }
    fn fluid_box(
        &mut self,
        stack: &mod_api::FluidStack,
        bounds: [f32; 6],
        options: mod_api::FluidBoxOptions,
    ) -> Result<(), mod_api::FluidBoxError> {
        self.draw.fluid_box(stack, bounds, options)
    }
}

/// Blocks whose model is the whole block, drawn by its block entity in the world
/// (`RenderShape.ENTITYBLOCK_ANIMATED`): shafts, cogs, cranks and valve handles, the gantry
/// shaft, crushing wheels, flywheels, large water wheels, turntables, belts and copycats.
pub(crate) fn whole_model(block: create_engine::Block) -> bool {
    use create_engine::Block as B;
    create_engine::dye::is_valve_handle(block)
        || matches!(
            block,
            B::Shaft
                | B::PoweredShaft
                | B::Cogwheel
                | B::LargeCogwheel
                | B::GantryShaft
                | B::CrushingWheel
                | B::Flywheel
                | B::LargeWaterWheel
                | B::HandCrank
                | B::Turntable
                | B::Belt
                | B::CopycatPanel
                | B::CopycatStep
        )
}

/// A moving block's kinetic parts at rest (`ContraptionKineticRenderer`: what its block
/// entity's visual draws in the world, its shafts, cogs, drill head or fan blades), over its
/// block model; none for a block whose model is already all of it. An actor drawn moving
/// (`actor`) draws its own drill head.
fn draw_parts(
    draw: &mut dyn BlockEntityDrawContext,
    block: create_engine::Block,
    info: &create_engine::parts::StateInfo,
    props: &[(&str, &str)],
    actor: bool,
    stabilizing: bool,
) {
    for (model, prop, axis, phase) in carried_parts(block, info, actor, stabilizing) {
        draw.push();
        if phase != 0.0 {
            draw.rotate_about(axis, phase, [0.5; 3]);
        }
        match prop {
            Some(p) => draw.block(model, &[p]),
            None => draw.block(model, props),
        };
        draw.pop();
    }
}

/// `ContraptionRenderInfo.renderBlockEntities` for a block a moving structure carries: the
/// partial models its block entity's renderer draws besides its block model, each its model
/// block, the property it takes (none: the block's own), and the axis (a unit vector) and
/// degrees it is turned about its block's centre; a kinetic block's parts at rest. An actor's
/// head (`actor`: drawn as it works) and a stabilizing bearing's top (`stabilizing`: drawn
/// turned back against its carrier) are left out, and a mechanical bearing draws only its top
/// (`StabilizedBearingMovementBehaviour.disableBlockEntityRendering`).
pub(crate) fn carried_parts(
    block: create_engine::Block,
    info: &create_engine::parts::StateInfo,
    actor: bool,
    stabilizing: bool,
) -> Vec<(BlockKey, Option<(&'static str, &'static str)>, [f32; 3], f32)> {
    use create_engine::client::{Model, draws};
    if whole_model(block) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for d in draws(block, info, [0; 3], [0.0; 2]) {
        if d.model == Model::Own || (actor && matches!(d.model, Model::DrillHead(_))) {
            continue;
        }
        if block == create_engine::Block::MechanicalBearing
            && (!matches!(d.model, Model::BearingTopMetal(_)) || stabilizing)
        {
            continue;
        }
        let Some((model, prop)) = super::super::kinetics::part_model(block, d.model) else {
            continue;
        };
        let axis = match d.axis {
            Axis::X => [1.0, 0.0, 0.0],
            Axis::Y => [0.0, 1.0, 0.0],
            Axis::Z => [0.0, 0.0, 1.0],
        };
        out.push((model, prop, axis, d.phase));
    }
    out
}

/// A stabilized structure riding a structure turned `here` degrees about `axis` (`rate` a tick)
/// through its anchor's centre (`OrientedContraptionEntity.applyLocalTransforms` riding a
/// `ControlledContraptionEntity`: `repositionOnContraption`, its own yaw its initial one): its
/// blocks where its bearing's front has turned to, upright, and its bearing's top with them
/// (`StabilizedBearingMovementBehaviour`: turned back by the carrier's angle).
#[allow(clippy::too_many_arguments)]
fn draw_stabilized(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    pos: [i32; 3],
    sub: &SubDrawn,
    axis: [f32; 3],
    here: f32,
    rate: f32,
    view: Option<&actor_draw::View>,
    now: f64,
    partial: f32,
    camera: Option<[f64; 3]>,
) {
    let front = add_i(sub.bearing, sub.facing.offset()).map(f64::from);
    let shift_at = |deg: f32| {
        let r = create_engine::actors::turn_vec(front, axis_enum(axis), f64::from(deg));
        [0, 1, 2].map(|i| (r[i] - front[i]) as f32)
    };
    let shift = shift_at(here);
    let next = shift_at(here + rate);
    let frame = view.map(|view| Frame {
        anchor: pos,
        view,
        motion: Motion::Glide {
            shift,
            velocity: [0, 1, 2].map(|i| next[i] - shift[i]),
        },
        now,
        partial,
        camera,
        elevator: None,
    });
    let pose = WorldPose::translated(pos, shift);
    draw.push();
    draw.translate(shift);
    draw_blocks(host, draw, pos, &sub.blocks, frame.as_ref(), Lighting::Sampled(pose));
    draw.pop();
}

/// `StabilizedBearingMovementBehaviour.renderInContraption` for a mechanical bearing `b` of a
/// structure turned `here` degrees about `axis` through its anchor's centre, whose carrier can
/// stabilize it: its top turned back by the carrier's angle, so it stays as placed where the
/// bearing has turned to (its stabilized structure, if any, hangs from it).
fn draw_still_top(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    pos: [i32; 3],
    b: &Drawn,
    axis: [f32; 3],
    here: f32,
) {
    let Some(facing) = b.create.and_then(|(_, i)| i.facing) else {
        return;
    };
    let at = b.at.map(f64::from);
    let r = create_engine::actors::turn_vec(at, axis_enum(axis), f64::from(here));
    let corner = [0, 1, 2].map(|i| r[i] as f32);
    let pose = WorldPose::translated(pos, [0.0; 3]);
    let level = host.level(host.dimension());
    let own = draw.light();
    draw.set_light(pose.light(host, level.as_ref(), corner));
    draw.push();
    draw.translate(corner);
    let top = client::bearing_top(Block::MechanicalBearing, facing);
    draw_bearing_top(draw, top.map(|m| (Block::MechanicalBearing, m)));
    draw.pop();
    draw.set_light(own);
}

fn add_i(a: [i32; 3], b: [i32; 3]) -> [i32; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// The bearing's separate top model, drawn under the same pose as its structure.
fn draw_bearing_top(draw: &mut dyn BlockEntityDrawContext, top: Option<(Block, Model)>) {
    if let Some((block, model)) = top
        && let Some((part, Some(facing))) = super::super::kinetics::part_model(block, model)
    {
        let turned = crate::glue::ponder::posed::posed().map_or(0.0, |scene| scene.animated);
        let axis = match facing.1 {
            "down" | "up" => [0.0, 1.0, 0.0],
            "north" | "south" => [0.0, 0.0, 1.0],
            _ => [1.0, 0.0, 0.0],
        };
        draw.push();
        draw.rotate_about(axis, turned, [0.5; 3]);
        draw.block(part, &[facing]);
        draw.pop();
    }
}

/// Draws the anchor's structure and its bearing top, if it has one.
fn submit(
    host: &dyn ClientHost,
    event: &mut crate::glue::Submit<'_>,
    c: &Compound,
    top: Option<(Block, Model)>,
) {
    let pos = event.pos;
    let data = &event.entity.nbt;
    let draw = &mut *event.draw;
    let rev = int(c, "Rev").unwrap_or(0);
    let fresh = SHOWN.with_borrow(|s| s.get(&pos).is_none_or(|x| x.rev != rev));
    if fresh {
        let Some(shape) = parse(host, c) else {
            draw_bearing_top(draw, top);
            return;
        };
        SHOWN.with_borrow_mut(|s| {
            s.insert(
                pos,
                Shown {
                    rev,
                    shape,
                    drawn_at: None,
                    turned: None,
                    floors: Vec::new(),
                    synced: None,
                },
            )
        });
    }
    let now = draw.game_time() as f64 + f64::from(draw.partial());
    let partial = draw.partial();
    let camera = host.camera().map(|c| c.position);
    let anim = draw.animation_time();
    let view = actor_draw::view(data);
    SHOWN.with_borrow_mut(|s| {
        let Some(shown) = s.get_mut(&pos) else {
            return;
        };
        let shown = &mut *shown;
        match &shown.shape {
            Shape::Turn {
                blocks,
                axis,
                angle,
                since,
                rpm,
                limit,
                subs,
            } => {
                let rate = rpm * 0.3;
                let turned = rate * (now - since) as f32;
                // A sequenced turn is held where its limit runs out.
                let held = limit.map(|l| turned.clamp(-l, l));
                let here = (angle + held.unwrap_or(turned)) % 360.0;
                let world_pose = WorldPose::turned(pos, *axis, here);
                let still = blocks.iter().any(|b| b.stabilizing);
                if view.is_some() || held.is_some() || !subs.is_empty() || still {
                    // Actors and sequenced turns need a fresh pose every frame.
                    let frame = if let Some(view) = &view {
                        let axis = axis_enum(*axis);
                        let stopped = held.is_some_and(|h| h != turned);
                        shown.turned = Some((axis, here));
                        Some(Frame {
                            anchor: pos,
                            view,
                            motion: Motion::Turn {
                                axis,
                                angle: here,
                                rate: if stopped { 0.0 } else { rate },
                            },
                            now,
                            partial,
                            camera,
                            elevator: None,
                        })
                    } else {
                        None
                    };
                    draw.push();
                    draw.rotate_about(*axis, here, [0.5; 3]);
                    draw_bearing_top(draw, top);
                    draw_blocks(
                        host,
                        draw,
                        pos,
                        blocks,
                        frame.as_ref(),
                        Lighting::Sampled(world_pose),
                    );
                    draw.pop();
                    for b in blocks.iter().filter(|b| b.stabilizing) {
                        draw_still_top(host, draw, pos, b, *axis, here);
                    }
                    let stopped = held.is_some_and(|h| h != turned);
                    let step = if stopped { 0.0 } else { rate };
                    for sub in subs {
                        draw_stabilized(
                            host,
                            draw,
                            pos,
                            sub,
                            *axis,
                            here,
                            step,
                            view.as_ref(),
                            now,
                            partial,
                            camera,
                        );
                    }
                } else {
                    // A steady turn is kept and spun by the game, which lights it where it turns.
                    let phase = (f64::from(here) - anim * f64::from(rate)) % 360.0;
                    draw.spin(*axis, [0.5; 3], rate, phase as f32);
                    draw_bearing_top(draw, top);
                    draw_blocks(host, draw, pos, blocks, None, Lighting::Host);
                    draw.still();
                    draw.keep();
                }
            }
            Shape::Clock {
                hour,
                minute,
                axis,
                angles,
                speeds,
                since,
                subs,
            } if !subs.is_empty()
                || view.is_some()
                || hour.iter().chain(minute).any(|b| b.stabilizing) =>
            {
                // With stabilized structures riding them, the hands are posed each frame.
                for (hand, blocks, angle, rate) in [
                    (0, hour, angles.0, speeds.0),
                    (1, minute, angles.1, speeds.1),
                ] {
                    let here = angle + rate * (now - since) as f32;
                    draw.push();
                    draw.rotate_about(*axis, here, [0.5; 3]);
                    if hand == 0 {
                        draw_bearing_top(draw, top);
                    }
                    let pose = Lighting::Sampled(WorldPose::turned(pos, *axis, here));
                    // Its actors work where the hand has turned to.
                    let frame = view.as_ref().map(|view| Frame {
                        anchor: pos,
                        view,
                        motion: Motion::Turn {
                            axis: axis_enum(*axis),
                            angle: here,
                            rate,
                        },
                        now,
                        partial,
                        camera,
                        elevator: None,
                    });
                    draw_blocks(host, draw, pos, blocks, frame.as_ref(), pose);
                    draw.pop();
                    for b in blocks.iter().filter(|b| b.stabilizing) {
                        draw_still_top(host, draw, pos, b, *axis, here);
                    }
                    for sub in subs.iter().filter(|s| s.hand == hand) {
                        draw_stabilized(
                            host,
                            draw,
                            pos,
                            sub,
                            *axis,
                            here,
                            rate,
                            view.as_ref(),
                            now,
                            partial,
                            camera,
                        );
                    }
                }
            }
            Shape::Clock {
                hour,
                minute,
                axis,
                angles,
                speeds,
                since,
                ..
            } => {
                for (is_hour, blocks, angle, rate) in [
                    (true, hour, angles.0, speeds.0),
                    (false, minute, angles.1, speeds.1),
                ] {
                    let here = angle + rate * (now - since) as f32;
                    let phase = (f64::from(here) - anim * f64::from(rate)) % 360.0;
                    draw.spin(*axis, [0.5; 3], rate, phase as f32);
                    if is_hour {
                        draw_bearing_top(draw, top);
                    }
                    draw_blocks(host, draw, pos, blocks, None, Lighting::Host);
                    draw.still();
                }
                draw.keep();
            }
            Shape::Glide {
                blocks,
                origin,
                dir,
                offset,
                per_tick,
                since,
                clamp,
                rope,
            } => {
                let free = offset + per_tick * (now - since) as f32;
                let mut at = free;
                if let Some((lo, hi)) = clamp {
                    at = at.clamp(*lo, *hi);
                }
                let shift = [0, 1, 2].map(|i| origin[i] + dir[i] * at);
                shown.drawn_at = Some([0, 1, 2].map(|i| f64::from(pos[i]) + f64::from(shift[i])));
                // Held at an end of its range, it doesn't move.
                let step = if at == free { *per_tick } else { 0.0 };
                let frame = view.as_ref().map(|view| Frame {
                    anchor: pos,
                    view,
                    motion: Motion::Glide {
                        shift,
                        velocity: dir.map(|d| d * step),
                    },
                    now,
                    partial,
                    camera,
                    elevator: None,
                });
                draw.push();
                draw.translate(shift);
                draw_blocks(
                    host,
                    draw,
                    pos,
                    blocks,
                    frame.as_ref(),
                    Lighting::Sampled(WorldPose::translated(pos, shift)),
                );
                draw.pop();
                // The magnet and rope down to it.
                if *rope {
                    draw_hanging(host, draw, None, at, true);
                }
            }
            Shape::Elevator {
                blocks,
                e,
                prev_y,
                target,
                ..
            } => {
                let y = prev_y + (e.y - prev_y) * f64::from(draw.partial());
                let origin = [
                    (e.anchor[0] - pos[0]) as f32,
                    (y - f64::from(pos[1])) as f32,
                    (e.anchor[2] - pos[2]) as f32,
                ];
                shown.drawn_at = Some([0, 1, 2].map(|i| f64::from(pos[i]) + f64::from(origin[i])));
                let floors = super::lifts::floors_of(data);
                if floors != shown.floors {
                    shown.floors = floors;
                }
                let current = (e.y + f64::from(e.contact_y)).round() as i32;
                let elevator = actor_draw::ElevatorView {
                    floors: &shown.floors,
                    target: target.unwrap_or(current),
                    min_contact: e.min_contact,
                    max_contact: e.max_contact,
                };
                let frame = view.as_ref().map(|view| Frame {
                    anchor: pos,
                    view,
                    motion: Motion::Glide {
                        shift: origin,
                        velocity: [0.0, (e.y - prev_y) as f32, 0.0],
                    },
                    now,
                    partial,
                    camera,
                    elevator: Some(elevator),
                });
                draw.push();
                draw.translate(origin);
                draw_blocks(
                    host,
                    draw,
                    pos,
                    blocks,
                    frame.as_ref(),
                    Lighting::Sampled(WorldPose::translated(pos, origin)),
                );
                draw.pop();
                // The magnet a block over its anchor, and the belt up to the pulley.
                let offset = (f64::from(pos[1]) - y - 1.0) as f32;
                let turn = if event.block == "create:elevator_pulley" {
                    facing_turn(host, event.state)
                } else {
                    180.0
                };
                draw_hanging(host, draw, Some(turn), offset, true);
            }
        }
    });
}

/// The channel a client's click on contraption controls riding a moving structure goes to
/// the server on: the structure's anchor and the block's offset in it, six ints, and on an
/// elevator the height of the floor its controls show when it is not the one called
/// (`ElevatorTargetFloorPacket`).
pub const CONTROLS_CHANNEL: &str = "create:contraption_controls";

/// The channel the server tells a client on of the contraption controls on the carts, what
/// rides them on bearings, and the train carriages near its player, and where those structures
/// stand (`actors::PosedControls`): every tick while there are any, once more with none when
/// they are gone. Their blocks are block displays the server moves, so the client finds them
/// with its ray from this (`ContraptionHandlerClient.rayTraceContraption`).
pub const POSED_CHANNEL: &str = "create:posed_controls";

/// How near a player (to any of them) a structure's contraption controls are sent to its
/// client: well past the reach of a click.
const POSED_RANGE: f64 = 16.0;

thread_local! {
    /// Server: the players whose clients were last sent some posed controls.
    static POSED_SENT: RefCell<std::collections::HashSet<u128>> =
        RefCell::new(std::collections::HashSet::new());
    /// Client: the posed controls the server last sent.
    static POSED: RefCell<Vec<create_engine::actors::PosedControls>> =
        const { RefCell::new(Vec::new()) };
}

/// Sends each player of `lv` the contraption controls on the carts and carriages near them.
fn send_posed_controls(lv: &mut ServerLevel<'_>) {
    use create_engine::actors::PosedControls;
    let players = lv.players();
    if players.is_empty() {
        return;
    }
    let all = crate::glue::trains::posed_controls(lv);
    if all.is_empty() && POSED_SENT.with_borrow(std::collections::HashSet::is_empty) {
        return;
    }
    for p in players {
        let Some(at) = p.entity().position(&*lv.host) else {
            continue;
        };
        let near: Vec<PosedControls> = all
            .iter()
            .filter(|c| {
                c.controls.iter().any(|o| {
                    let w = c.pose.to_world(o.map(|v| f64::from(v) + 0.5));
                    (0..3).map(|i| (w[i] - at[i]).powi(2)).sum::<f64>() <= POSED_RANGE.powi(2)
                })
            })
            .cloned()
            .collect();
        let uuid = p.uuid();
        let was = POSED_SENT.with_borrow(|s| s.contains(&uuid));
        if near.is_empty() && !was {
            continue;
        }
        super::super::net::send_to_player(
            lv.host,
            p,
            POSED_CHANNEL,
            &PosedControls::encode_all(&near),
        );
        POSED_SENT.with_borrow_mut(|s| {
            if near.is_empty() {
                s.remove(&uuid);
            } else {
                s.insert(uuid);
            }
        });
    }
}

/// Reads a click sent on [`CONTROLS_CHANNEL`].
pub fn decode_click(data: &[u8]) -> Option<([i32; 3], [i32; 3], Option<i32>)> {
    let v: Vec<i32> = data
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| i32::from_le_bytes(*b))
        .collect();
    match v[..] {
        [a, b, c, x, y, z] => Some(([a, b, c], [x, y, z], None)),
        [a, b, c, x, y, z, t] => Some(([a, b, c], [x, y, z], Some(t))),
        _ => None,
    }
}

/// Where a ray from `eye` to `target` enters the unit box at `min`, as a fraction of the ray.
fn ray_box(eye: [f64; 3], target: [f64; 3], min: [f64; 3]) -> Option<f64> {
    create_engine::actors::ray_unit_box(eye, target, min)
}

/// A contraption controls block a client's ray meets on a structure it draws.
struct Picked {
    /// The key of the structure it is on, as the server names it.
    anchor: [i32; 3],
    /// The anchor whose drawing shows it (its button pressed there).
    drawn: [i32; 3],
    local: [i32; 3],
    /// Where the ray meets it, from the block's corner in the structure's own frame.
    hit: [f64; 3],
}

/// `ContraptionHandlerClient.getRayInputs` and `rayTraceContraption` for contraption controls:
/// the nearest contraption controls block on a structure this client draws (gliding, turning
/// or an elevator), or on a cart or train carriage the server told it of ([`POSED_CHANNEL`]),
/// that the player's ray (as far as they reach, or to what the crosshair is on) meets, its ray
/// turned back into the structure's own frame.
fn pick_controls(host: &dyn ClientHost) -> Option<Picked> {
    use mod_api::CrosshairTarget;
    if SHOWN.with_borrow(HashMap::is_empty) && POSED.with_borrow(Vec::is_empty) {
        return None;
    }
    let (player, camera) = (host.local_player()?, host.camera()?);
    if player.is_spectator(host) == Some(true) {
        return None;
    }
    let eye = camera.position;
    let (yaw, pitch) = (camera.yaw.to_radians(), camera.pitch.to_radians());
    let look = [
        f64::from(-yaw.sin() * pitch.cos()),
        f64::from(-pitch.sin()),
        f64::from(yaw.cos() * pitch.cos()),
    ];
    let mut reach: f64 = if player.is_creative(host) == Some(true) {
        5.0
    } else {
        4.5
    };
    let point = match host.crosshair_target() {
        Some(CrosshairTarget::Block { hit, .. }) => Some(hit.point),
        Some(CrosshairTarget::Entity { point, .. }) => Some(point),
        _ => None,
    };
    if let Some(point) = point {
        let d: f64 = (0..3).map(|i| (point[i] - eye[i]).powi(2)).sum();
        reach = d.sqrt().min(reach);
    }
    let target: [f64; 3] = std::array::from_fn(|i| eye[i] + look[i] * reach);
    // A cart's or carriage's, where the server last said it stands.
    let posed = POSED.with_borrow(|all| {
        let mut best: Option<(f64, Picked)> = None;
        for p in all {
            if let Some((t, local, hit)) = p.pick(eye, target)
                && best.as_ref().is_none_or(|b| t < b.0)
            {
                let anchor = p.key;
                let drawn = anchor;
                best = Some((
                    t,
                    Picked {
                        anchor,
                        drawn,
                        local,
                        hit,
                    },
                ));
            }
        }
        best
    });
    // The game time, for where a clock's hands have turned to.
    let now = host
        .level(host.dimension())
        .and_then(|l| l.game_time(host))
        .map_or(0.0, |t| t as f64);
    SHOWN.with_borrow(|s| {
        let mut best: Option<(f64, Picked)> = posed;
        for (anchor, shown) in s {
            // Each structure's key, offset 0 of it in the world, and the ray in its own frame; a
            // stabilized structure riding a turning one (where it hangs, upright) by its key, a
            // clock's minute hand by its own.
            let mut parts: Vec<([i32; 3], &Vec<Drawn>, [f64; 3], ([f64; 3], [f64; 3]))> =
                Vec::new();
            match (&shown.shape, shown.drawn_at, shown.turned) {
                (Shape::Glide { blocks, .. } | Shape::Elevator { blocks, .. }, Some(at), _) => {
                    parts.push((*anchor, blocks, at, (eye, target)));
                }
                (Shape::Turn { blocks, subs, .. }, _, Some((axis, angle))) => {
                    let c = anchor.map(|v| f64::from(v) + 0.5);
                    let back = |p: [f64; 3]| {
                        let r = [0, 1, 2].map(|i| p[i] - c[i]);
                        let t = create_engine::actors::turn_vec(r, axis, -f64::from(angle));
                        [0, 1, 2].map(|i| t[i] + c[i])
                    };
                    parts.push((*anchor, blocks, anchor.map(f64::from), (back(eye), back(target))));
                    for (i, sub) in subs.iter().enumerate() {
                        let front = add_i(sub.bearing, sub.facing.offset()).map(f64::from);
                        let r = create_engine::actors::turn_vec(front, axis, f64::from(angle));
                        let at = [0, 1, 2].map(|k| f64::from(anchor[k]) + r[k] - front[k]);
                        let key = create_engine::contraption::sub_key(*anchor, i);
                        parts.push((key, &sub.blocks, at, (eye, target)));
                    }
                }
                // A clock's hands where they have turned to, and what hangs from them, each a
                // structure with its own controls.
                (
                    Shape::Clock {
                        hour,
                        minute,
                        axis,
                        angles,
                        speeds,
                        since,
                        subs,
                    },
                    _,
                    _,
                ) => {
                    let c = anchor.map(|v| f64::from(v) + 0.5);
                    let ax = axis_enum(*axis);
                    let keys = [*anchor, create_engine::clock::minute_key(*anchor)];
                    for (hand, blocks, angle, rate) in [
                        (0, hour, angles.0, speeds.0),
                        (1, minute, angles.1, speeds.1),
                    ] {
                        let here = f64::from(angle) + f64::from(rate) * (now - since);
                        let back = |p: [f64; 3]| {
                            let r = [0, 1, 2].map(|i| p[i] - c[i]);
                            let t = create_engine::actors::turn_vec(r, ax, -here);
                            [0, 1, 2].map(|i| t[i] + c[i])
                        };
                        let ray = (back(eye), back(target));
                        parts.push((keys[usize::from(hand)], blocks, anchor.map(f64::from), ray));
                        for (i, sub) in subs.iter().enumerate().filter(|(_, s)| s.hand == hand) {
                            let front = add_i(sub.bearing, sub.facing.offset()).map(f64::from);
                            let r = create_engine::actors::turn_vec(front, ax, here);
                            let at = [0, 1, 2].map(|k| f64::from(anchor[k]) + r[k] - front[k]);
                            let key = create_engine::contraption::sub_key(*anchor, i);
                            parts.push((key, &sub.blocks, at, (eye, target)));
                        }
                    }
                }
                _ => continue,
            }
            let drawn = *anchor;
            for (anchor, blocks, at, ray) in parts {
                for b in blocks.iter().filter(|b| is_controls(b)) {
                    let min = [0, 1, 2].map(|i| at[i] + f64::from(b.at[i]));
                    if let Some(t) = ray_box(ray.0, ray.1, min)
                        && best.as_ref().is_none_or(|x| t < x.0)
                    {
                        let hit =
                            [0, 1, 2].map(|i| ray.0[i] + (ray.1[i] - ray.0[i]) * t - min[i]);
                        let local = b.at.map(|v| v.round() as i32);
                        best = Some((
                            t,
                            Picked {
                                anchor,
                                drawn,
                                local,
                                hit,
                            },
                        ));
                    }
                }
            }
        }
        best.map(|b| b.1)
    })
}

/// The elevator drawn by `anchor`: its floors, the floor it is called to and the contacts it
/// reaches, and where its contact is now; None for any other structure.
fn elevator_of<R>(
    anchor: [i32; 3],
    f: impl FnOnce(actor_draw::ElevatorView<'_>, i32) -> R,
) -> Option<R> {
    SHOWN.with_borrow(|s| {
        let shown = s.get(&anchor)?;
        let Shape::Elevator { e, target, .. } = &shown.shape else {
            return None;
        };
        let current = (e.y + f64::from(e.contact_y)).round() as i32;
        let view = actor_draw::ElevatorView {
            floors: &shown.floors,
            target: target.unwrap_or(current),
            min_contact: e.min_contact,
            max_contact: e.max_contact,
        };
        Some(f(view, current))
    })
}

/// `ContraptionHandlerClient.rightClickingOnContraptionsGetsHandledLocally` for contraption
/// controls: a use click whose ray meets a contraption controls block of a structure this
/// client draws presses its button and goes to the server as a click on it, and nothing else
/// happens (`ContraptionControlsMovingInteraction`). On an elevator it asks for the floor the
/// controls show when that is not the one called (`elevatorInteraction`: the button pressed only
/// then).
pub fn use_key(
    host: &mut dyn ClientHost,
    event: &mut mod_api::InteractionKeyMappingTriggeredEvent,
) -> mod_api::Flow {
    use mod_api::{Flow, Hand, InteractionKey};
    if event.key != InteractionKey::Use || event.hand != Hand::Main || event.cancelled {
        return Flow::Continue;
    }
    let Some(p) = pick_controls(&*host) else {
        return Flow::Continue;
    };
    let mut ints: Vec<i32> = p.anchor.iter().chain(&p.local).copied().collect();
    let elevator = elevator_of(p.drawn, |view, _| {
        actor_draw::with_controls(p.drawn, p.local, |a| {
            let sel = view.select(&mut a.index);
            (sel.target_y != view.target).then(|| {
                a.press();
                sel.target_y
            })
        })
    });
    match elevator {
        Some(Some(y)) => ints.push(y),
        Some(None) => {}
        None => actor_draw::with_controls(p.drawn, p.local, |a| a.press()),
    }
    let data: Vec<u8> = ints.iter().flat_map(|v| v.to_le_bytes()).collect();
    super::super::net::send_to_server(host, CONTROLS_CHANNEL, &data);
    event.cancelled = true;
    event.swing_hand = true;
    Flow::Cancel
}

/// `ElevatorControlsHandler.onScroll`: scrolling while the player's ray meets the button of an
/// elevator's contraption controls (`ElevatorControlsSlot.testHit`: within .85 of the slot's
/// scale of the button's middle) picks the floor above or below for them to show (a click
/// calls it), with the value scroll's click, higher toward the top floor.
pub fn scroll(host: &mut dyn ClientHost, delta: f64) -> bool {
    if delta == 0.0 {
        return false;
    }
    let Some(p) = pick_controls(&*host) else {
        return false;
    };
    let Some(facing) = SHOWN.with_borrow(|s| {
        let shown = s.get(&p.anchor)?;
        let Shape::Elevator { blocks, .. } = &shown.shape else {
            return None;
        };
        blocks
            .iter()
            .find(|b| is_controls(b) && b.at.map(|v| v.round() as i32) == p.local)
            .and_then(|b| b.create.and_then(|(_, i)| i.facing))
    }) else {
        return false;
    };
    // `ControlsSlot.getLocalOffset`: (8, 14, 5.5) px turned to the controls' facing.
    let yaw = f64::from(create_engine::display::horizontal_angle(facing));
    let v =
        create_engine::actors::turn_vec([0.0, 14.0 / 16.0 - 0.5, 5.5 / 16.0 - 0.5], Axis::Y, yaw);
    let offset = [v[0] + 0.5, v[1] + 0.5, v[2] + 0.5];
    let d: f64 = (0..3).map(|i| (p.hit[i] - offset[i]).powi(2)).sum();
    if d.sqrt() >= 0.508 * 0.85 {
        return false;
    }
    let step = if delta > 0.0 {
        delta.ceil()
    } else {
        delta.floor()
    } as i32;
    let moved = elevator_of(p.anchor, |view, _| {
        actor_draw::with_controls(p.anchor, p.local, |a| {
            let prev = a.index;
            a.index += step;
            view.select(&mut a.index);
            (prev != a.index && !view.floors.is_empty())
                .then(|| a.index as f32 / view.floors.len() as f32)
        })
    })
    .flatten();
    if let Some(f) = moved {
        let pitch = 1.0 + (1.5 - 1.0) * f;
        let at = SHOWN.with_borrow(|s| s.get(&p.anchor).and_then(|x| x.drawn_at));
        if let Some(at) = at {
            let point = [0, 1, 2].map(|i| (at[i] + f64::from(p.local[i]) + p.hit[i]).floor() + 0.5);
            let sound =
                mod_api::SoundPlay::at("create:scroll_value", mod_api::SoundSource::Players, point)
                    .with_pitch(pitch);
            host.play_local_sound(&sound, 0);
        }
    }
    true
}

thread_local! {
    static HANGING: RefCell<Option<[Option<BlockKey>; 2]>> = const { RefCell::new(None) };
}

/// `AbstractPulleyRenderer.renderSafe` (a rope pulley's: `turn` none) and
/// `ElevatorPulleyRenderer.renderSafe` (an elevator's, turned `turn` degrees about up): the
/// magnet (or its half near the pulley) `offset` blocks down while running or at 0, the rope's
/// (or belt's) half under the pulley, and while running the rope down to the magnet.
fn draw_hanging(
    host: &dyn ClientHost,
    draw: &mut dyn BlockEntityDrawContext,
    turn: Option<f32>,
    offset: f32,
    running: bool,
) {
    let [rope, magnet] = HANGING.with_borrow_mut(|h| {
        *h.get_or_insert_with(|| {
            ["create:rope", "create:pulley_magnet"]
                .map(|b| host.block_state_id(b).map(|s| s.block()))
        })
    });
    let at = |draw: &mut dyn BlockEntityDrawContext, key: Option<BlockKey>, down: f32| {
        let Some(key) = key else {
            return;
        };
        // The rope and magnet blocks have no facing; the partials are drawn as written.
        let props: &[(&str, &str)] = if Some(key) == rope || Some(key) == magnet {
            &[]
        } else {
            &[("facing", "up")]
        };
        draw.push();
        draw.translate([0.0, -down, 0.0]);
        if let Some(a) = turn {
            draw.rotate_about([0.0, 1.0, 0.0], a, [0.5; 3]);
        }
        draw.block(key, props);
        draw.pop();
    };
    let part = states::partial;
    let f = offset % 1.0;
    let nudge = if f > 0.75 { f - 1.0 } else { f };
    match turn {
        None => {
            if running || offset == 0.0 {
                let m = if offset > 0.25 {
                    magnet
                } else {
                    part("part_rope_half_magnet")
                };
                at(draw, m, offset);
            }
            if offset > 0.75 && !(0.25..=0.75).contains(&f) {
                at(draw, part("part_rope_half"), nudge);
            }
            if running {
                let mut i = 0;
                while (i as f32) < offset - 1.25 && i < 512 {
                    at(draw, rope, offset - i as f32 - 1.0);
                    i += 1;
                }
            }
        }
        Some(_) => {
            if running || offset == 0.0 {
                at(draw, part("part_elevator_magnet"), offset);
            }
            if offset == 0.0 {
                return;
            }
            if !(0.25..=0.75).contains(&f) {
                at(draw, part("part_elevator_belt_half"), nudge);
            }
            if running {
                let mut i = 0;
                while (i as f32) < offset - 0.25 && i < 512 {
                    at(draw, part("part_elevator_belt"), offset - i as f32);
                    i += 1;
                }
            }
        }
    }
}

/// A rope or elevator pulley at rest draws what hangs from it (`PULLEY_REST`).
fn draw_resting(host: &dyn ClientHost, event: &mut crate::glue::Submit<'_>) {
    let elevator = match event.block {
        "create:rope_pulley" => false,
        "create:elevator_pulley" => true,
        _ => return,
    };
    let offset = match super::super::kinetics::synced(&event.entity.nbt, PULLEY_REST) {
        Some(Tag::Int(v)) => *v as f32,
        _ => 0.0,
    };
    let turn = elevator.then(|| facing_turn(host, event.state));
    // A scene's pulley lets its rope down without a structure of its own.
    let (offset, running) = match crate::glue::ponder::posed::posed() {
        Some(scene) => (scene.animated, scene.animated != 0.0),
        None => (offset, false),
    };
    draw_hanging(host, event.draw, turn, offset, running);
}

/// An elevator pulley's turn by its state's facing.
fn facing_turn(host: &dyn ClientHost, state: mod_api::BlockState) -> f32 {
    let facing = host
        .block_state_string(state)
        .and_then(|t| {
            let (_, props) = states::split(&t);
            props
                .iter()
                .find(|(k, _)| *k == "facing")
                .map(|(_, v)| match *v {
                    "south" => Dir::South,
                    "west" => Dir::West,
                    "east" => Dir::East,
                    _ => Dir::North,
                })
        })
        .unwrap_or(Dir::North);
    elevator_turn(facing)
}

/// `180 + AngleHelper.horizontalAngle(facing)`.
pub(super) fn elevator_turn(facing: Dir) -> f32 {
    180.0 + create_engine::decor::horizontal_angle(facing)
}

/// The part every Create block entity carries that draws a structure its block anchors.
struct StructurePart;

#[mod_api::horizon_part]
impl BlockPart for StructurePart {}

#[mod_api::horizon_part]
impl BlockEntityPart for StructurePart {
    /// An anchor came back with a structure in its data: the level tick looks whether it runs.
    fn block_entity_on_load(&self, side: mod_api::HostSide<'_>, event: &mut BlockEntityOnLoadEvent) {
        let Some((entity, host)) = crate::glue::loaded_entity(side, event) else {
            return;
        };
        let Some(data) = entity.data(&*host) else {
            return;
        };
        if !holds_structure(&data) {
            return;
        }
        let (Some(level), Some(pos)) = (entity.level(&*host), entity.position(&*host)) else {
            return;
        };
        let Some(dim) = level
            .dimension()
            .id(&*host)
            .and_then(|d| level_index(&d))
        else {
            return;
        };
        LOADED.with_borrow_mut(|l| l.push((dim, pos)));
    }

    fn block_entity_submit(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::BlockEntitySubmitEvent<'_>,
    ) {
        crate::glue::Renders::submit(self, host, &mut crate::glue::Submit::of(event));
    }

    /// A structure is drawn wherever it moves to: never culled.
    fn block_entity_render_bounding_box(
        &self,
        _host: &dyn ClientHost,
        event: &mut BlockEntityRenderBoundingBoxEvent<'_>,
    ) {
        if holds_structure(&event.entity.nbt) {
            *event.bounds = [
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
                f32::NEG_INFINITY,
                f32::INFINITY,
                f32::INFINITY,
                f32::INFINITY,
            ];
        }
    }

    fn block_entity_view_distance(
        &self,
        _host: &dyn ClientHost,
        event: &mut BlockEntityViewDistanceEvent<'_>,
    ) {
        if matches!(
            event.block,
            "create:mechanical_bearing"
                | "create:windmill_bearing"
                | "create:clockwork_bearing"
                | "create:mechanical_piston"
                | "create:sticky_mechanical_piston"
                | "create:rope_pulley"
                | "create:elevator_pulley"
                | "create:gantry_shaft"
        ) {
            event.distance = event.distance.max(VIEW_DISTANCE);
        }
    }
}

impl crate::glue::Renders for StructurePart {
    fn submit(&self, host: &dyn mod_api::ClientHost, event: &mut crate::glue::Submit<'_>) {
        let top = match event.block {
            "create:mechanical_bearing"
            | "create:windmill_bearing"
            | "create:clockwork_bearing" => states::id(event.state).and_then(|id| {
                super::super::client_table(host, |table| {
                    let (block, info) = table.get(id)?;
                    Some((block, client::bearing_top(block, info.facing?)?))
                })
                .flatten()
            }),
            _ => None,
        };
        let Some(Tag::Compound(structure)) = super::super::kinetics::synced(&event.entity.nbt, KEY)
        else {
            draw_bearing_top(event.draw, top);
            if SHOWN.with_borrow_mut(|s| s.remove(&event.pos).is_some()) {
                actor_draw::client_forget(event.pos);
            } else {
                draw_resting(host, event);
            }
            return;
        };
        submit(host, event, structure, top);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limited_turn_or_linear_motion_is_not_kept() {
        let with = |kind: i32, limit: Option<f32>| {
            let mut c = Compound::from([("Kind".into(), Tag::Int(kind))]);
            if let Some(limit) = limit {
                c.insert("Limit".into(), float(limit));
            }
            Compound::from([(KEY.into(), Tag::Compound(c))])
        };
        assert!(!redraws_each_frame(&with(TURN, None)));
        assert!(redraws_each_frame(&with(TURN, Some(45.0))));
        assert!(redraws_each_frame(&with(TURN, Some(0.0))));
        assert!(!redraws_each_frame(&with(CLOCK, None)));
        assert!(redraws_each_frame(&with(GLIDE, None)));
        assert!(redraws_each_frame(&with(ELEVATOR, None)));
        assert!(!redraws_each_frame(&Compound::new()));
    }
}

#[cfg(test)]
mod world_light_tests {
    use super::WorldPose;

    #[test]
    fn lighting_follows_rotated_block_centres() {
        let p = WorldPose::turned([10, 64, -10], [0.0, 1.0, 0.0], 90.0);
        assert_eq!(p.cell([2.0, 0.0, 0.0]), [10, 64, -12]);
        assert_eq!(p.cell([-2.0, 0.0, 0.0]), [10, 64, -8]);
    }

    /// Far from the origin an absolute `f32` centre rounds into the next cell.
    #[test]
    fn lighting_keeps_its_cell_far_from_the_origin() {
        let p = WorldPose::translated([8_388_609, 64, -8_388_609], [0.0; 3]);
        assert_eq!(p.cell([0.0; 3]), [8_388_609, 64, -8_388_609]);
        let t = WorldPose::turned([8_388_609, 64, 0], [0.0, 1.0, 0.0], 90.0);
        assert_eq!(t.cell([2.0, 0.0, 0.0]), [8_388_609, 64, -2]);
    }

    #[test]
    fn lighting_follows_fractional_translation_and_negative_cells() {
        let p = WorldPose::translated([0, 64, 0], [-1.1, -3.2, 0.0]);
        assert_eq!(p.cell([0.0; 3]), [-1, 61, 0]);
        assert_eq!(p.cell([4.0, 1.0, -2.0]), [3, 62, -2]);
    }
}
