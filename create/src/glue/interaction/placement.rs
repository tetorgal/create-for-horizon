//! The placement helpers' feedback (catnip's `PlacementClient`): while a held item's placement
//! helper would place a block from the one looked at, the block it would place shows there as a
//! ghost (`ghost.rs`) and an arrow beside the crosshair points toward it, fading in over 10
//! ticks and out at twice that pace. As `PlacementClient.tick` does, the client finds its own
//! target each tick (`compute`, reading its level through `view::View`, the same rules the
//! server's helpers place with), so the ghost keeps up with the view: not sneaking, the main
//! hand, then the off hand, with the ghost's state (the held block's default state through the
//! offset's transform, `IPlacementHelper.getOffset`). Only the display board's helper reads
//! data the server alone keeps: the server sends that target.
//!
//! The arrow is Ponder's default `TEXTURE` indicator (`PlacementClient.textured`): a frame of
//! Ponder's sheet of 16 arrows (`create:gui/placement_indicator`, MIT), the angle toward the
//! target chased each frame (`LerpedFloat.angular`, `Chaser.EXP` at 0.25) and snapped to 22.5
//! degrees, 18 GUI pixels square over the crosshair, its alpha the fade-in squared.

use super::super::net;
use super::super::server::ServerLevel;
use super::super::view::View;
use crate::glue::names::Named as _;
use crate::glue::owned::OwnedEquipment as _;
use mod_api::{
    ClientHost, DrawContext, Hand, Host, HostBlockStates, ItemKey, PlayerRef, ServerHost,
};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;

pub(super) const CHANNEL: &str = "create:placement";

/// The items whose placement helpers have a target (`matchesItem`).
fn helped(id: &str) -> bool {
    matches!(
        id,
        "create:shaft"
            | "create:cogwheel"
            | "create:large_cogwheel"
            | "create:metal_girder"
            | "create:copycat_panel"
            | "create:copycat_step"
            | "create:white_sail"
            | "create:sail_frame"
            | "create:display_board"
            | "create:mechanical_press"
            | "create:large_water_wheel"
            | "create:crushing_wheel"
    ) || (id.starts_with("create:") && (id.ends_with("_table_cloth") || id.ends_with("_ladder")))
}

/// A target, its ghost's block state, whether it fits (a red ghost when not), and whether the
/// helper shows (the large wheel's target is sent unshown, for the client's refusal).
type Sent = ([i32; 3], String, bool, bool);

thread_local! {
    /// The target and ghost last sent to each player.
    static SENT: RefCell<HashMap<u128, Option<Sent>>> = RefCell::new(HashMap::new());
}

/// The ghost's state (`withGhostState(blockItem.getBlock().defaultBlockState())`, through the
/// offset's transform): `item`'s block's default state with `props` set, as its string.
fn ghost_state(host: &dyn Host, item: ItemKey, props: &[(&str, String)]) -> Option<String> {
    let facts = host.block_states();
    let mut state = host.block_state_default(host.item_block(item)?)?;
    for (k, v) in props {
        state = state.with(&facts, k, v).unwrap_or(state);
    }
    host.block_state_string(state)
}

/// `PlacementClient.checkHelpers` for `player` from the block `pos` they look at (the `point`
/// hit on its `face`), read through `v`: the first helper of the main hand's item, then the off
/// hand's, with its target and ghost. The same on both sides: the client runs it each tick for
/// its ghost, and the helpers' placements on the server read the same rules.
fn compute(
    v: &dyn View,
    player: PlayerRef,
    pos: [i32; 3],
    point: [f64; 3],
    face: create_engine::kinetics::Dir,
) -> Option<Sent> {
    let host = v.view_host();
    let living = host.living(player.entity())?;
    let stacks: Vec<_> = [Hand::Main, Hand::Off]
        .into_iter()
        .filter_map(|h| living.hand_item(host, h))
        .filter(|s| helped(&s.item().name(host)))
        .collect();
    if stacks.is_empty() || player.may_build(host) != Some(true) {
        return None;
    }
    let sneaking = super::super::items::sneaking(host, player);
    // The large water wheel's target, always known for the client's refusal of a click that
    // doesn't fit; its ghost (not Create's: an addition) only while sneaking, red where its
    // plane is not clear.
    if let Some(wheel) = stacks
        .iter()
        .find(|s| s.item().name(host) == "create:large_water_wheel")
    {
        let [yaw, pitch] = player.entity().rotation(host)?;
        let ctx = create_engine::place::Context { yaw, pitch, sneaking, clicked_face: face };
        let (at, axis, fits) =
            super::super::sources::waterwheels::large_wheel_target(v, pos, face, ctx)?;
        let props = [("axis", axis_str(axis).to_owned())];
        let ghost = ghost_state(host, wheel.item(), &props).unwrap_or_default();
        return Some((at, ghost, fits, sneaking));
    }
    // `if (mc.player.isShiftKeyDown()) return`; the press's helper is the other way round: it
    // only places while sneaking, so its ghost shows only then. So does the crushing wheel's
    // pairing helper (an addition).
    let press = stacks.iter().any(|s| {
        let n = s.item().name(host);
        n == "create:mechanical_press" || n == "create:crushing_wheel"
    });
    if sneaking != press {
        return None;
    }
    stacks.iter().find_map(|s| {
        let item = s.item();
        let id = item.name(host);
        if id == "create:crushing_wheel" {
            let (at, axis, fits) =
                super::super::sources::waterwheels::crusher_target(v, pos, face)?;
            let props = [("axis", axis_str(axis).to_owned())];
            return Some((at, ghost_state(host, item, &props).unwrap_or_default(), fits, true));
        }
        let (at, props) = super::super::transmission::helper_target(v, pos, point, &id)
            .or_else(|| super::super::copycat::helper_target(v, pos, point, &id))
            .or_else(|| super::super::decor::helper_target(v, player, pos, point, item))?;
        Some((at, ghost_state(host, item, &props).unwrap_or_default(), true, true))
    })
}

/// The display board's helper, on the server: its rule reads the board controllers only the
/// server keeps, so its target is sent (the others the client finds itself, `client_tick`).
fn target(host: &mut dyn ServerHost, player: PlayerRef) -> Option<Sent> {
    let living = host.living(player.entity())?;
    let board = [Hand::Main, Hand::Off]
        .into_iter()
        .filter_map(|h| living.hand_item(&*host, h))
        .find(|s| s.item().name(&*host) == "create:display_board")?;
    if super::super::items::sneaking(&*host, player) || player.may_build(&*host) != Some(true) {
        return None;
    }
    let reach = living
        .attribute_value(&*host, "minecraft:block_interaction_range")
        .unwrap_or(4.5);
    let hit = player.entity().pick(&*host, reach)?;
    if hit.miss {
        return None;
    }
    let dimension = player.dimension(&*host)?.to_string();
    let lv = ServerLevel::new(host, &dimension)?;
    let item = board.item();
    let (at, props) = super::super::display::helper_target(&lv, hit.block, hit.location, "create:display_board")?;
    Some((at, ghost_state(&*lv.host, item, &props).unwrap_or_default(), true, true))
}

/// This client's own helpers, each client tick (`PlacementClient.tick`): from the block under
/// the crosshair, read from the client's level, so the ghost keeps up with the view.
fn client_target(host: &dyn ClientHost) -> Option<Sent> {
    let Some(mod_api::CrosshairTarget::Block { pos, hit, .. }) = host.crosshair_target() else {
        return None;
    };
    let player = host.local_player()?;
    let view = super::super::view::ClientView::new(host)?;
    let face = create_engine::kinetics::Dir::from_offset(hit.face)?;
    compute(&view, player, [pos.x, pos.y, pos.z], hit.point, face)
}

fn axis_str(axis: create_engine::kinetics::Axis) -> &'static str {
    match axis {
        create_engine::kinetics::Axis::X => "x",
        create_engine::kinetics::Axis::Y => "y",
        create_engine::kinetics::Axis::Z => "z",
    }
}


/// Each player's tick: their target, sent when it changed.
pub(super) fn player_tick(host: &mut dyn ServerHost, player: PlayerRef) {
    let now = target(host, player);
    let key = player.uuid();
    if SENT.with_borrow(|s| s.get(&key).cloned().unwrap_or(None)) == now {
        return;
    }
    SENT.with_borrow_mut(|s| s.insert(key, now.clone()));
    let mut out = vec![u8::from(now.is_some())];
    if let Some((at, ghost, fits, show)) = now {
        for v in at {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.push(u8::from(fits));
        out.push(u8::from(show));
        out.extend_from_slice(ghost.as_bytes());
    }
    net::send_to_player(host, player, CHANNEL, &out);
}

pub(super) fn world_closed() {
    SENT.with_borrow_mut(HashMap::clear);
}

// ---------------------------------------------------------------------------------------------
// The client

thread_local! {
    /// `PlacementClient.target` (the server's), `lastTarget` and `animationTick`.
    static TARGET: Cell<Option<[i32; 3]>> = const { Cell::new(None) };
    static LAST: Cell<Option<[i32; 3]>> = const { Cell::new(None) };
    static ANIMATION: Cell<u32> = const { Cell::new(0) };
    /// `PlacementClient.angle`: its value and its value before its last chase.
    static ANGLE: Cell<(f32, f32)> = const { Cell::new((0.0, 0.0)) };
    /// The ghost's block state at the target.
    static GHOST: RefCell<String> = const { RefCell::new(String::new()) };
    /// Whether the target fits: false draws the ghost red.
    static FITS: Cell<bool> = const { Cell::new(true) };
    /// The server's last target (the display board's helper).
    static SERVER: RefCell<Option<Sent>> = const { RefCell::new(None) };
    /// The large wheel's target (shown or not), its axis (0 x, 1 y, 2 z) and whether it fits.
    static WHEEL: Cell<Option<([i32; 3], usize, bool)>> = const { Cell::new(None) };
    /// The red plane of a refused large wheel, and its age in ticks.
    static OUTLINE: Cell<Option<([i32; 3], usize, u32)>> = const { Cell::new(None) };
}

/// How long a refused large wheel's outline stays, fade included.
const OUTLINE_TICKS: u32 = 10;

/// The server's word that it refused a large wheel: the plane to outline red.
pub(super) const WHEEL_OUTLINE: &str = "create:large_wheel_outline";

pub(super) fn outline_from_server(data: &[u8]) {
    let v = |i: usize| {
        data.get(i * 4..4 + i * 4)
            .and_then(|b| b.try_into().ok())
            .map(i32::from_le_bytes)
    };
    if let (Some(x), Some(y), Some(z), Some(a)) = (v(0), v(1), v(2), data.get(12)) {
        OUTLINE.set(Some(([x, y, z], usize::from(*a).min(2), 0)));
    }
}

/// The client's word that it refused a large wheel's click: the server shows the reason.
pub(super) const WHEEL_REFUSED: &str = "create:large_wheel_refused";

/// Whether the client refuses this click outright: a large wheel held over a ghost that doesn't
/// fit. Refusing here keeps the client from predicting the placement and showing the stack used
/// up until the server's resync (the server refuses it too, `LargeWheelItem`).
pub(super) fn refuses_wheel(held: Option<&str>) -> bool {
    let Some((pos, axis, fits)) = WHEEL.get() else {
        return false;
    };
    if held != Some("create:large_water_wheel") || fits {
        return false;
    }
    // `LargeWaterWheelBlockItem.showBounds`: the plane it wanted, outlined red.
    OUTLINE.set(Some((pos, axis, 0)));
    true
}

pub(super) fn reset() {
    TARGET.set(None);
    SERVER.with_borrow_mut(|s| *s = None);
    WHEEL.set(None);
    OUTLINE.set(None);
    LAST.set(None);
    ANIMATION.set(0);
    GHOST.with_borrow_mut(String::clear);
}

/// The server's target (the display board's): kept, and shown while the client has none.
pub(super) fn from_server(data: &[u8]) {
    let v = |i: usize| {
        data.get(1 + i * 4..5 + i * 4)
            .and_then(|b| b.try_into().ok())
            .map(i32::from_le_bytes)
    };
    let sent = match (data.first(), v(0), v(1), v(2)) {
        (Some(1), Some(x), Some(y), Some(z)) => Some((
            [x, y, z],
            data.get(15..)
                .map(String::from_utf8_lossy)
                .unwrap_or_default()
                .into_owned(),
            data.get(13).is_none_or(|b| *b != 0),
            data.get(14).is_none_or(|b| *b != 0),
        )),
        _ => None,
    };
    SERVER.with_borrow_mut(|s| *s = sent);
}

/// Shows a target: its ghost, its arrow, and the large wheel's fit for the click's refusal.
fn apply(sent: Option<Sent>) {
    let (target, ghost, fits, show) = match sent {
        Some((t, g, f, s)) => (Some(t), g, f, s),
        None => (None, String::new(), true, false),
    };
    WHEEL.set(target.filter(|_| ghost.starts_with("create:large_water_wheel")).map(|t| {
        let axis = if ghost.contains("axis=x") {
            0
        } else if ghost.contains("axis=y") {
            1
        } else {
            2
        };
        (t, axis, fits)
    }));
    let target = target.filter(|_| show);
    TARGET.set(target);
    if target.is_some() {
        LAST.set(target);
    }
    FITS.set(fits);
    GHOST.with_borrow_mut(|g| *g = if show { ghost } else { String::new() });
}

/// The target's direction on the screen from its middle, as GUI pixels go (right, down), and
/// whether it is behind the camera.
fn on_screen(host: &dyn ClientHost, target: [i32; 3]) -> Option<[f32; 2]> {
    let camera = host.camera()?;
    // `camera.getPosition()`: the camera's position is the eye's.
    let eye = camera.position;
    let v: [f64; 3] = std::array::from_fn(|i| f64::from(target[i]) + 0.5 - eye[i]);
    let (yaw, pitch) = (
        f64::from(camera.yaw).to_radians(),
        f64::from(camera.pitch).to_radians(),
    );
    let forward = [
        -yaw.sin() * pitch.cos(),
        -pitch.sin(),
        yaw.cos() * pitch.cos(),
    ];
    let right = [-yaw.cos(), 0.0, -yaw.sin()];
    // `right` x `forward`.
    let up = [
        right[1] * forward[2] - right[2] * forward[1],
        right[2] * forward[0] - right[0] * forward[2],
        right[0] * forward[1] - right[1] * forward[0],
    ];
    let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let (mut x, mut y) = (dot(v, right), dot(v, up));
    // `if (projTarget.z > 0) target = target.reverse()`: behind the view, the other way.
    if dot(v, forward) < 0.0 {
        (x, y) = (-x, -y);
    }
    Some([x as f32, -y as f32])
}

/// `PlacementClient.tick`'s animation, each client tick.
pub(super) fn tick(host: &dyn ClientHost) {
    let own = client_target(host);
    apply(own.or_else(|| SERVER.with_borrow(Clone::clone)));
    if let Some((p, a, age)) = OUTLINE.get() {
        OUTLINE.set((age < OUTLINE_TICKS).then_some((p, a, age + 1)));
    }
    let a = ANIMATION.get();
    if TARGET.get().is_none() {
        ANIMATION.set(a.saturating_sub(2));
    } else if a < 10 {
        ANIMATION.set(a + 1);
    }
}

/// `drawDirectionIndicator`'s angle, each frame: the way to the target, clockwise from up in
/// degrees, chased (`angle.chase(targetAngle, .25, EXP)`, `tickChaser`) unless still fading
/// in; the value before the chase (`getValue(0)`) snapped to 22.5 degrees.
fn snapped_angle(host: &dyn ClientHost) -> Option<f32> {
    let d = on_screen(host, LAST.get()?)?;
    if d[0] == 0.0 && d[1] == 0.0 {
        return None;
    }
    let target = d[0].atan2(-d[1]).to_degrees();
    let (mut value, _) = ANGLE.get();
    if ANIMATION.get() < 10 {
        value = target;
    }
    // `AngleHelper.getShortestAngleDiff`, a quarter of it each frame.
    let diff = (target - value + 540.0).rem_euclid(360.0) - 180.0;
    ANGLE.set((value + diff * 0.25, value));
    // `(snapSize * Math.round(angle / snapSize)) % 360`.
    Some((22.5 * (value / 22.5 + 0.5).floor()).rem_euclid(360.0))
}

/// `onRenderCrosshairOverlay` with `textured`: the sheet's frame for the snapped angle (one 16
/// pixel frame a 22.5 degrees, down the sheet, clockwise from up), on a quad from -1 to 1
/// scaled by `indicatorScale` (1) * 0.75 * 12, white at the fade-in squared.
pub(super) fn draw(host: &dyn ClientHost, draw: &mut dyn DrawContext) {
    let a = ANIMATION.get();
    if a == 0 || host.local_player().is_none() {
        return;
    }
    let Some(angle) = snapped_angle(host) else {
        return;
    };
    let progress = (a as f32 / 10.0).min(1.0);
    let alpha = progress * progress;
    let [w, h] = draw.size();
    let half = 0.75 * 12.0;
    let frame = ((angle / 22.5) as i32).rem_euclid(16) as f32;
    let tint = (((alpha * 255.0).round() as u32) << 24) | 0x00FF_FFFF;
    draw.sprite(
        INDICATOR,
        [0.0, frame * 16.0, 16.0, 16.0],
        [w / 2.0 - half, h / 2.0 - half, half * 2.0, half * 2.0],
        Some(tint),
    );
}

/// `PonderGuiTextures.PLACEMENT_INDICATOR_SHEET`.
const INDICATOR: &str = "create:gui/placement_indicator";

/// The ghost at the current target (`GhostBlocks.renderAll`): shown while a helper has one.
pub(super) fn draw_ghost(host: &dyn ClientHost, event: &mut mod_api::RenderLevelStageEvent<'_>) {
    if event.stage != mod_api::RenderLevelStage::AfterTranslucentBlocks {
        return;
    }
    if let Some((p, axis, age)) = OUTLINE.get() {
        // `new AABB(pos).inflate(1).deflate(normal)`: the 3x3 plane; `colored(0xFF5D6C)`, held a
        // tick then faded out (the Outliner's removal fade).
        let fade = 1.0 - (age.saturating_sub(2) as f32 / (OUTLINE_TICKS - 2) as f32);
        let alpha = (fade.clamp(0.0, 1.0) * 255.0) as u32;
        let mut min = [0, 1, 2].map(|i| f64::from(p[i]) - 1.0);
        let mut max = [0, 1, 2].map(|i| f64::from(p[i]) + 2.0);
        min[axis] += 1.0;
        max[axis] -= 1.0;
        let mut lines = Vec::new();
        crate::glue::logistics::client::box_lines(&mut lines, min, max, (alpha << 24) | 0x00FF_5D6C);
        let _ = event.draw.lines(&lines);
    }
    let Some(target) = TARGET.get() else {
        return;
    };
    // `getCurrentAlpha`.
    let progress = (ANIMATION.get() as f32 / 10.0).min(1.0);
    GHOST.with_borrow(|g| {
        if !g.is_empty() {
            let tint = if FITS.get() { 0x00FF_FFFF } else { 0x00FF_5555 };
            super::ghost::draw(host, event, g, target, progress, tint);
        }
    });
}
