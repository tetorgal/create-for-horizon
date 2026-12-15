//! A scene on screen: its schematic and captions from the player's jar, its blocks resolved to
//! this game's, its frame drawn, and what is laid over it.
//!
//! Adapted from leanwrldd's Create-Horizon (MIT).

use super::data;
use super::posed::Around;
use super::screen::Showing;
use super::stage::{self, Actor, Stage};
use crate::glue::processing::stacks;
use create_engine::ponder::catalog::Catalog;
use create_engine::ponder::scene::{Frame, Scene, V3};
use create_engine::schematic::{PaletteState, Structure};
use mod_api::{
    BlockEntityTypeKey, BlockState, ClientHost, DrawContext, GuiEntity, HostBlockStates as _,
    Identifier, PackType, SceneBlock, SceneClock, SceneEntity, SceneView,
};
use std::collections::HashMap;
use std::rc::Rc;

/// `PonderScene`'s camera.
pub const YAW: f32 = -35.0;
pub const PITCH: f32 = 35.0;
/// GUI pixels a block spans in a scene of plain scale.
const SCALE: f32 = 30.0;

/// A block state of the schematic, as this game has it.
pub struct Piece {
    pub name: String,
    pub state: BlockState,
    pub props: Vec<(String, String)>,
    /// The type of its block entity, where it is the mod's.
    pub kind: Option<BlockEntityTypeKey>,
    itself: bool,
}

pub struct Loaded {
    pub scene: Scene,
    pieces: Vec<Option<Rc<Piece>>>,
    captions: HashMap<String, String>,
}

/// A block's id in this version of the game.
fn renamed(name: &str) -> &str {
    match name {
        "minecraft:chain" => "minecraft:iron_chain",
        "minecraft:grass" => "minecraft:short_grass",
        _ => name,
    }
}

fn resolve(host: &dyn ClientHost, from: &PaletteState) -> Option<Rc<Piece>> {
    let name = renamed(&from.name);
    if matches!(name, "minecraft:air" | "minecraft:structure_void") {
        return None;
    }
    let block = host.block_key(name)?;
    // A value this version of the block doesn't have is left at its default.
    let legal = host.block_states().definition(block).unwrap_or_default();
    let props: Vec<(String, String)> = from
        .properties
        .iter()
        .filter(|(k, v)| legal.iter().any(|p| p.name == **k && p.values.contains(v)))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let list: Vec<String> = props.iter().map(|(k, v)| format!("{k}={v}")).collect();
    let text = match list.is_empty() {
        true => name.to_owned(),
        false => format!("{name}[{}]", list.join(",")),
    };
    let state = host.block_state_id(&text)?;
    // Every property, the defaults too: renderers read them.
    let full = host.block_state_string(state).unwrap_or(text);
    let (_, all) = crate::glue::states::split(&full);
    Some(Rc::new(Piece {
        name: name.to_owned(),
        state,
        props: all
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect(),
        kind: crate::glue::block_entity_type_of(name),
        itself: stage::draws_itself(name),
    }))
}

impl Loaded {
    /// Scene `index` of the catalogue; `None`, logged, when the jar's schematic can't be read.
    pub fn new(host: &dyn ClientHost, index: usize) -> Option<Loaded> {
        let entry = Catalog::get().scenes.get(index)?;
        let file = format!("create:ponder/{}.nbt", entry.path);
        let structure = Identifier::parse(&file)
            .ok()
            .and_then(|id| host.resource(PackType::ClientResources, &id))
            .ok_or_else(|| "not in the resources".to_owned())
            .and_then(|bytes| crate::glue::schematics::body::structure_nbt(&bytes))
            .and_then(|nbt| Structure::from_nbt(&nbt).ok_or_else(|| "not a structure".to_owned()))
            .inspect_err(|e| crate::create_log!("[create] Ponder: {file}: {e}"))
            .ok()?;
        let scene = Scene::new(entry, structure, &|block, property| {
            host.block_key(renamed(block))
                .and_then(|b| host.block_states().definition(b))
                .and_then(|all| all.into_iter().find(|p| p.name == property))
                .map(|p| p.values)
                .unwrap_or_default()
        });
        let pieces = scene
            .palette()
            .iter()
            .map(|state| resolve(host, state))
            .collect();
        let captions = scene
            .captions()
            .iter()
            .map(|c| (c.key.clone(), host.translate(&c.key).unwrap_or_default()))
            .collect();
        Some(Loaded {
            scene,
            pieces,
            captions,
        })
    }

    fn piece(&self, state: usize) -> Option<&Rc<Piece>> {
        self.pieces.get(state)?.as_ref()
    }

    pub fn caption(&self, key: &str) -> &str {
        self.captions.get(key).map_or("", String::as_str)
    }

    /// Draws the scene over `rect` (`[x, y, width, height]`); `slot` tells the scenes on screen
    /// apart.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(
        &self,
        host: &dyn ClientHost,
        draw: &mut dyn DrawContext,
        rect: [f32; 4],
        showing: &Showing,
        frame: &Frame<'_>,
        tick: f32,
        slot: usize,
    ) {
        let mut blocks = Vec::with_capacity(frame.blocks.len() + 1);
        let mut actors = Vec::new();
        let mut rested = Vec::new();
        let around: Around = Rc::new(
            frame
                .states
                .iter()
                .filter_map(|(p, state)| {
                    let piece = self.piece(*state)?;
                    piece.name.starts_with("create:").then_some(())?;
                    Some((stage::place(*p), piece.state))
                })
                .collect(),
        );
        for shown in &frame.blocks {
            let Some(piece) = self.piece(shown.state) else {
                continue;
            };
            let saved = self.scene.saved(shown.pos);
            if let Some(item) = data::resting(piece, saved, shown) {
                let [x, y, z] = shown.pos.map(|v| v as f32);
                rested.push((item, [x + 0.5, y + 15.0 / 16.0, z + 0.5]));
            }
            let model = shown.pose.is_some();
            if !model && !piece.itself {
                blocks.push(SceneBlock::new(shown.pos, piece.state, None));
            }
            actors.push(Actor {
                piece: Rc::clone(piece),
                pos: shown.pos,
                pose: shown.pose,
                model: model && !piece.itself,
                entity: match piece.kind {
                    Some(_) => data::entity(host, piece, saved, shown, &around, tick),
                    None => mod_api::ModBlockEntity::default(),
                },
                crack: shown.crack,
                posed: Rc::new(data::posed(host, piece, saved, shown, tick)),
            });
        }
        let items = frame
            .items
            .iter()
            .copied()
            .chain(rested.iter().map(|(id, at)| (id.as_str(), *at)))
            .filter_map(|(id, at)| Some((stacks::stack(host, id, 1)?, at)))
            .collect();
        let stage = Stage {
            tick,
            actors,
            items,
            around,
        };
        blocks.extend(stage::stand_in(host, slot, stage));
        let clock = SceneClock::new(slot as u32 + 1, tick.max(0.0) as u64, tick.max(0.0).fract());
        let entities = frame
            .creatures
            .iter()
            .map(|c| {
                let entity = GuiEntity::Kind {
                    kind: c.kind.to_owned(),
                    data: data::creature(c),
                };
                let mut out = SceneEntity::new(entity, c.at.map(f64::from));
                out.yaw = c.yaw;
                out.head_yaw = c.yaw;
                out
            })
            .collect();
        let broken: Vec<_> = frame
            .broken
            .iter()
            .filter_map(|(p, state)| Some((*p, &**self.piece(*state)?)))
            .collect();
        let scene = mod_api::Scene::new(blocks)
            .with_clock(clock)
            .with_entities(entities)
            .with_particles(data::particles(host, frame, &broken, tick));
        let view = self.view(rect, showing, frame);
        let [x, y, w, h] = rect;
        if let Err(e) = draw.draw_scene([x, y, x + w, y + h], &scene, view) {
            refused(&format!("{e:?}"));
        }
        for &(from, to, colour) in &frame.lines {
            let ends = [project(from, rect, view), project(to, rect, view)];
            overlay_line(draw, rect, ends, 0xFF00_0000 | colour.rgb());
        }
        for &at in &frame.controls {
            let [x, y] = project(at, rect, view);
            draw.fill([x - 3.0, y - 1.0, 6.0, 2.0], 0xFFE6_B873);
            draw.fill([x - 1.0, y - 3.0, 2.0, 6.0], 0xFFE6_B873);
        }
    }

    fn view(&self, [_, _, w, h]: [f32; 4], showing: &Showing, frame: &Frame<'_>) -> SceneView {
        let fit = (w * 0.76).min(h * 1.2) / self.scene.extent;
        let scale = (SCALE * self.scene.scale).min(fit) * showing.zoom;
        let mut center = self.scene.center;
        let yaw = showing.yaw + frame.yaw;
        if showing.shift != [0.0; 2] {
            let by = unproject_turn(
                [showing.shift[0], showing.shift[1], 0.0],
                yaw,
                showing.pitch,
            );
            center = std::array::from_fn(|i| center[i] + by[i] / scale);
        }
        SceneView::new(center, yaw, showing.pitch, scale)
    }

    /// Where a point of the scene is on screen.
    pub fn on_screen(
        &self,
        at: V3,
        rect: [f32; 4],
        showing: &Showing,
        frame: &Frame<'_>,
    ) -> [f32; 2] {
        project(at, rect, self.view(rect, showing, frame))
    }

    /// The block under the pointer (`PonderUI`'s identify mode), by its id.
    pub fn block_under(
        &self,
        rect: [f32; 4],
        showing: &Showing,
        frame: &Frame<'_>,
        mouse: [f32; 2],
    ) -> Option<&str> {
        let view = self.view(rect, showing, frame);
        let [x, y, w, h] = rect;
        let on = [
            (x + w * 0.5 - mouse[0]) / view.scale,
            (y + h * 0.5 - mouse[1]) / view.scale,
            0.0,
        ];
        let on = unproject_turn(on, view.yaw, view.pitch);
        let origin: V3 = std::array::from_fn(|i| view.center[i] + on[i]);
        let way = unproject_turn([0.0, 0.0, 1.0], view.yaw, view.pitch);
        frame
            .blocks
            .iter()
            .filter_map(|block| {
                let piece = self.pieces.get(block.state)?.as_ref()?;
                let (shift, angles) = block.pose.unwrap_or_default();
                let from =
                    std::array::from_fn(|i| origin[i] - block.pos[i] as f32 - shift[i] - 0.5);
                let near = hits_unit_box(turn_back(from, angles), turn_back(way, angles))?;
                Some((near, piece.name.as_str()))
            })
            .min_by(|(a, _), (b, _)| a.total_cmp(b))
            .map(|(_, name)| name)
    }
}

/// Says once why a scene was not drawn.
fn refused(why: &str) {
    use std::sync::Mutex;
    static LAST: Mutex<String> = Mutex::new(String::new());
    if let Ok(mut last) = LAST.lock()
        && *last != why
    {
        crate::create_log!("[create] Ponder: the scene was refused: {why}");
        why.clone_into(&mut last);
    }
}

fn turn(a: f32, b: f32, degrees: f32) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (a * cos - b * sin, a * sin + b * cos)
}

/// A vector of the view (right to left, up, away) in the scene's own axes.
fn unproject_turn([x, y, z]: V3, yaw: f32, pitch: f32) -> V3 {
    let (y, z) = turn(y, z, pitch);
    let (z, x) = turn(z, x, -yaw);
    [x, y, z]
}

/// `v` before a section's turn about x, then y, then z.
fn turn_back([mut x, mut y, mut z]: V3, angles: V3) -> V3 {
    (x, y) = turn(x, y, -angles[2]);
    (z, x) = turn(z, x, -angles[1]);
    (y, z) = turn(y, z, -angles[0]);
    [x, y, z]
}

/// How far along `way` from `from` the block-sized box about the origin begins.
fn hits_unit_box(from: V3, way: V3) -> Option<f32> {
    let (mut near, mut far) = (f32::NEG_INFINITY, f32::INFINITY);
    for i in 0..3 {
        if way[i].abs() < 1e-4 {
            if from[i].abs() > 0.5 {
                return None;
            }
            continue;
        }
        let a = (-0.5 - from[i]) / way[i];
        let b = (0.5 - from[i]) / way[i];
        near = near.max(a.min(b));
        far = far.min(a.max(b));
    }
    (near <= far).then_some(near)
}

fn project(at: V3, [left, top, w, h]: [f32; 4], view: SceneView) -> [f32; 2] {
    let [x, y, z]: V3 = std::array::from_fn(|i| at[i] - view.center[i]);
    let (z, x) = turn(z, x, view.yaw);
    let (y, _) = turn(y, z, -view.pitch);
    [
        left + w * 0.5 - view.scale * x,
        top + h * 0.5 - view.scale * y,
    ]
}

/// A line two pixels wide, cut to `rect`.
fn overlay_line(
    draw: &mut dyn DrawContext,
    [left, top, w, h]: [f32; 4],
    [a, b]: [[f32; 2]; 2],
    argb: u32,
) {
    let along = [b[0] - a[0], b[1] - a[1]];
    let (mut begin, mut end) = (0.0_f32, 1.0_f32);
    for (axis, (low, high)) in [(left + 1.0, left + w - 1.0), (top + 1.0, top + h - 1.0)]
        .into_iter()
        .enumerate()
    {
        if along[axis].abs() < f32::EPSILON {
            if a[axis] < low || a[axis] > high {
                return;
            }
        } else {
            let t0 = (low - a[axis]) / along[axis];
            let t1 = (high - a[axis]) / along[axis];
            begin = begin.max(t0.min(t1));
            end = end.min(t0.max(t1));
        }
    }
    let length = along[0].hypot(along[1]);
    if begin >= end || length < 0.01 {
        return;
    }
    let point = |t: f32| [a[0] + along[0] * t, a[1] + along[1] * t];
    let ([x0, y0], [x1, y1]) = (point(begin), point(end));
    let [dx, dy] = [-along[1] / length, along[0] / length];
    draw.quad(
        [
            [x0 - dx, y0 - dy],
            [x0 + dx, y0 + dy],
            [x1 + dx, y1 + dy],
            [x1 - dx, y1 - dy],
        ],
        argb,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECT: [f32; 4] = [0.0, 0.0, 400.0, 300.0];

    #[test]
    fn the_view_s_centre_is_the_middle_of_the_screen() {
        let view = SceneView::new([2.5, 1.0, 2.5], YAW, PITCH, SCALE);
        assert_eq!(project([2.5, 1.0, 2.5], RECT, view), [200.0, 150.0]);
        // Up is up.
        assert!(project([2.5, 2.0, 2.5], RECT, view)[1] < 150.0);
    }

    #[test]
    fn a_point_on_screen_is_found_again() {
        let view = SceneView::new([2.5, 1.0, 2.5], 20.0, PITCH, SCALE);
        let at = [3.5, 2.5, 0.5];
        let [x, y] = project(at, RECT, view);
        let on = unproject_turn(
            [(200.0 - x) / SCALE, (150.0 - y) / SCALE, 0.0],
            view.yaw,
            view.pitch,
        );
        let way = unproject_turn([0.0, 0.0, 1.0], view.yaw, view.pitch);
        let from = std::array::from_fn(|i| view.center[i] + on[i] - at[i]);
        assert!(hits_unit_box(from, way).is_some());
    }
}
