//! The breaking crack on the blocks the mod draws itself (`render_shape` `ENTITYBLOCK_ANIMATED`
//! or `INVISIBLE`: shafts, cogs, the water and crushing wheels, belts, valve handles...). The
//! game cracks only the blocks it draws, as it leaves chests uncracked, so the crack
//! (`destroy_stage_0..9`) is drawn here over the block's model as Create's would be: the baked
//! model where one is (`ghost::quads`), else the block's outline boxes. A large wheel's frame
//! block cracks the whole wheel (`MultiPosDestructionHandler`). Each quad takes the crack in
//! world space projected on its main plane (`SheetedDecalTextureGenerator`), one tile a block.
//!
//! Only the local player's breaking is known on a client (`player_block_breaking`), so others
//! breaking a Create block show no crack on this one; and the pipeline blends by alpha, not by
//! vanilla's multiply (`HORIZON_GAPS.md`).

use super::super::view::{ClientView, View};
use create_engine::Block;
use mod_api::{
    BlockBreakingState, ClientHost, Identifier, PipelineBlend, PipelineQuad, PipelineTexture,
    RegisterRenderPipelinesEvent, RenderPipeline, WorldDepth,
};

/// The crack's sprites are mid-grey: vanilla multiplies them into the block (darker lines, a
/// few lighter), and with only alpha blending a dark tint gives the closest look.
const CRACK_TINT: u32 = 0x9930_3030;

fn pipeline_id(stage: u8) -> String {
    format!("create:crack_{stage}")
}

/// `register_render_pipelines`: one pipeline per crack stage.
pub(super) fn register(event: &mut RegisterRenderPipelinesEvent<'_>) {
    let Ok(shader) = Identifier::parse("create:textured") else {
        return;
    };
    for stage in 0..10u8 {
        let (Ok(id), Ok(sprite)) = (
            Identifier::parse(&pipeline_id(stage)),
            Identifier::parse(&format!("minecraft:block/destroy_stage_{stage}")),
        ) else {
            continue;
        };
        event.pipelines.push(
            RenderPipeline::new(id, shader.clone(), PipelineBlend::Translucent, WorldDepth::Tested)
                .textured(PipelineTexture::Sprite(sprite))
                .optional(),
        );
    }
}

/// The blocks the mod draws (their content declarations' `render_shape`), which the game
/// leaves uncracked.
fn drawn_by_mod(name: &str) -> bool {
    let Some(id) = name.strip_prefix("create:") else {
        return false;
    };
    id.ends_with("_valve_handle")
        || matches!(
            id,
            "belt"
                | "cogwheel"
                | "copycat_panel"
                | "copycat_step"
                | "crushing_wheel"
                | "fake_track"
                | "flywheel"
                | "gantry_shaft"
                | "hand_crank"
                | "large_cogwheel"
                | "large_water_wheel"
                | "powered_shaft"
                | "shaft"
                | "turntable"
                | "water_wheel_structure"
        )
}

/// The large wheel a frame block at `pos` belongs to: where its facing points, or one further
/// for a corner.
fn wheel_master(v: &dyn View, pos: [i32; 3]) -> Option<[i32; 3]> {
    let add = |p: [i32; 3], d: create_engine::kinetics::Dir| {
        let o = d.offset();
        [p[0] + o[0], p[1] + o[1], p[2] + o[2]]
    };
    let (_, frame) = v.info(pos)?;
    let one = add(pos, frame.facing?);
    match v.info(one)? {
        (Block::LargeWaterWheel, _) => Some(one),
        (Block::WaterWheelStructure, g) => {
            let two = add(one, g.facing?);
            matches!(v.info(two), Some((Block::LargeWaterWheel, _))).then_some(two)
        }
        _ => None,
    }
}

/// The crack's quads for the block at `pos`, in world space: the baked model's or the outline
/// boxes' faces.
fn faces(host: &dyn ClientHost, v: &ClientView<'_>, pos: [i32; 3]) -> Vec<[[f64; 3]; 4]> {
    let Some(state) = v.block_state(pos) else {
        return Vec::new();
    };
    let at = |p: [f32; 3]| [0, 1, 2].map(|i| f64::from(pos[i]) + f64::from(p[i]));
    let text = host.block_state_string(state).unwrap_or_default();
    let model: Vec<_> = super::ghost::quads(host, &text)
        .into_iter()
        .map(|(_, c, _)| c.map(at))
        .collect();
    if !model.is_empty() {
        return model;
    }
    let boxes = v
        .view_level()
        .block_shape(host, state, pos, mod_api::BlockShapeKind::Outline)
        .unwrap_or_default();
    let mut out = Vec::new();
    for b in boxes {
        let (lo, hi) = ([b[0], b[1], b[2]], [b[3], b[4], b[5]]);
        let p = |x: usize, y: usize, z: usize| {
            [
                f64::from(pos[0]) + if x == 0 { lo[0] } else { hi[0] },
                f64::from(pos[1]) + if y == 0 { lo[1] } else { hi[1] },
                f64::from(pos[2]) + if z == 0 { lo[2] } else { hi[2] },
            ]
        };
        // Counter-clockwise seen from outside.
        out.extend([
            [p(0, 0, 0), p(1, 0, 0), p(1, 0, 1), p(0, 0, 1)],
            [p(0, 1, 0), p(0, 1, 1), p(1, 1, 1), p(1, 1, 0)],
            [p(0, 0, 0), p(0, 1, 0), p(1, 1, 0), p(1, 0, 0)],
            [p(0, 0, 1), p(1, 0, 1), p(1, 1, 1), p(0, 1, 1)],
            [p(0, 0, 0), p(0, 0, 1), p(0, 1, 1), p(0, 1, 0)],
            [p(1, 0, 0), p(1, 1, 0), p(1, 1, 1), p(1, 0, 1)],
        ]);
    }
    out
}

/// A face pushed a hair off its surface (the crack's polygon offset), with the crack's UVs:
/// its corners on the plane across its main normal axis, in world blocks, one tile a block
/// (a face larger than a block takes the tile stretched over it).
fn decal(c: [[f64; 3]; 4]) -> Option<([[f64; 3]; 4], [[f32; 2]; 4])> {
    let sub = |a: [f64; 3], b: [f64; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let (u, v) = (sub(c[1], c[0]), sub(c[2], c[1]));
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if len < 1e-9 {
        return None;
    }
    let n = n.map(|x| x / len);
    let main = (0..3).max_by(|&a, &b| n[a].abs().total_cmp(&n[b].abs()))?;
    let (a, b) = match main {
        0 => (2, 1),
        1 => (0, 2),
        _ => (0, 1),
    };
    let span = |i: usize| {
        let lo = c.iter().map(|p| p[i]).fold(f64::MAX, f64::min);
        let hi = c.iter().map(|p| p[i]).fold(f64::MIN, f64::max);
        let base = lo.floor();
        let scale = if hi - base > 1.0 { hi - lo } else { 1.0 };
        let base = if hi - base > 1.0 { lo } else { base };
        (base, scale.max(1e-6))
    };
    let ((ba, sa), (bb, sb)) = (span(a), span(b));
    let uv = c.map(|p| [((p[a] - ba) / sa) as f32, (1.0 - (p[b] - bb) / sb) as f32]);
    let out = c.map(|p| [0, 1, 2].map(|i| p[i] + n[i] * 0.002));
    Some((out, uv))
}

/// The crack on the Create block the local player is breaking, each frame.
pub(super) fn draw(host: &dyn ClientHost, event: &mut mod_api::RenderLevelStageEvent<'_>) {
    if event.stage != mod_api::RenderLevelStage::AfterTranslucentBlocks {
        return;
    }
    let Some(player) = host.local_player() else {
        return;
    };
    let Some(BlockBreakingState::Breaking {
        position,
        stage: Some(stage),
        ..
    }) = player.block_breaking(host)
    else {
        return;
    };
    let Some(v) = ClientView::new(host) else {
        return;
    };
    let mut pos = [position.x, position.y, position.z];
    let Some(state) = v.block_state(pos) else {
        return;
    };
    let name = v.state_name(state).unwrap_or_default();
    if !drawn_by_mod(&name) {
        return;
    }
    if name == "create:water_wheel_structure" {
        match wheel_master(&v, pos) {
            Some(m) => pos = m,
            None => return,
        }
    }
    let quads: Vec<PipelineQuad> = faces(host, &v, pos)
        .into_iter()
        .filter_map(decal)
        .map(|(c, uv)| PipelineQuad::new(c, uv, CRACK_TINT))
        .collect();
    if quads.is_empty() {
        return;
    }
    let Ok(id) = Identifier::parse(&pipeline_id(stage.min(9))) else {
        return;
    };
    if let Ok(p) = host.render_assets().render_pipeline(&id) {
        let _ = event.draw.pipeline_quads(p, &quads);
    }
}
