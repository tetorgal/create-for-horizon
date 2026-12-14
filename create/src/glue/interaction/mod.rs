//! A player's hands on Create's blocks: value boxes and Create 6's value settings boards
//! (`ValueSettingsInputHandler`, `ValueSettingsClient`, `ValueSettingsScreen`), scrolling a
//! value with the mouse wheel (`ScrollValueBehaviour`), hand cranks and valve handles turned by
//! hand, the HUD tips over the hotbar and the goggles' tooltip (`GoggleOverlayRenderer`), and
//! Create's `/create_debug speed` command.
//!
//! The server owns every value: a client's scroll, board pick or short click goes to it on
//! `create:scroll` / `create:value_settings` (checked there: the player's own level, the block
//! within reach, not in adventure or spectator), and the setting comes back on `create:value`,
//! which the client's value box and board show.
//!
//! The goggles' tooltip is drawn as `RemovedGuiUtils.drawHoveringText` draws it (its gradient
//! box in the overlay's colours, faded in, each line's parts in their own colours), and the
//! board with `ValueSettingsScreen`'s sprites (`create:gui/value_settings`, its icons from
//! `create:gui/icons`).

mod board;
mod commands;
mod crank;
mod ghost;
mod ghost_models;
mod hud;
mod item_use_overrides;
mod crumbling;
mod placement;
/// The value channels and the value box rules, for the subsystems whose blocks have one.
pub(crate) mod value_text;
pub(crate) mod values;

use super::subsystem::Subsystem;
use crate::glue::subsystem::CommandCall;
use mod_api::{
    ClientHost, Flow, HostSide, InteractionResult, MouseScrollingEvent, PlayerRef, Registrar, RegistrationContext,
    RenderGuiPostEvent, RightClickBlockEvent, ServerHost,
};
use values::VALUE;

pub struct Interaction;

/// A placement helper's target and the properties its transform sets on the held block's
/// default state (`PlacementOffset.withTransform`), for the ghost.
pub(crate) type HelperTarget = ([i32; 3], Vec<(&'static str, String)>);

/// The placement ghosts' world pipelines, one a sprite (`ghost.rs`).
pub(crate) fn register_pipelines(event: &mut mod_api::RegisterRenderPipelinesEvent<'_>) {
    ghost::register(event);
    crumbling::register(event);
}

impl Subsystem for Interaction {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        crank::register(r);
    }

    fn client_reset(&self) {
        board::reset();
        placement::reset();
    }

    fn world_closed(&self) {
        placement::world_closed();
    }

    /// The placement helpers' targets, for their indicator.
    fn player_tick(&self, host: HostSide, event: &mut mod_api::PlayerTickPostEvent) {
        if let HostSide::Server(host) = host {
            placement::player_tick(host, event.player);
        }
    }

    /// `ValueSettingsInputHandler.onBlockActivated` on both sides, and the client's prediction
    /// of a hand crank's or valve handle's use (`HandCrankBlock.useItemOn` answers SUCCESS on
    /// the client too). `ItemUseOverrides` follows on the server: a click on the crank, a valve
    /// handle or the analog lever is the block's own use, whatever the hand holds but the
    /// wrench.
    fn right_click_block(&self, host: HostSide, event: &mut RightClickBlockEvent<'_>) -> Flow {
        match host {
            HostSide::Server(host) => {
                if values::right_click(host, event) == Flow::Cancel {
                    return Flow::Cancel;
                }
                item_use_overrides::right_click(host, event)
            }
            HostSide::Client(host) => {
                let held = event.click.stack.map(|s| crate::glue::names::Named::name(s.item(), &*host));
                if placement::refuses_wheel(held.as_deref()) {
                    super::net::send_to_server(host, placement::WHEEL_REFUSED, &[]);
                    *event.cancellation_result = InteractionResult::Fail;
                    return Flow::Cancel;
                }
                board::right_click(host, event)
            }
        }
    }

    fn client_message(
        &self,
        host: &mut dyn ServerHost,
        player: PlayerRef,
        channel: &str,
        data: &[u8],
    ) -> bool {
        match channel {
            values::VALUE_SETTINGS => values::value_settings_from_client(host, player, data),
            placement::WHEEL_REFUSED => {
                let _ = player.action_bar(host, not_enough_space());
            }
            _ => return false,
        }
        true
    }

    fn server_message(&self, _host: &mut dyn ClientHost, channel: &str, data: &[u8]) -> bool {
        match channel {
            VALUE => board::values_from_server(data),
            placement::CHANNEL => placement::from_server(data),
            placement::WHEEL_OUTLINE => placement::outline_from_server(data),
            _ => return false,
        }
        true
    }

    fn client_tick(&self, host: &mut dyn ClientHost) {
        board::tick(host);
        value_text::tick(host);
        placement::tick(&*host);
    }

    /// The block looked at is drawn each frame while it shows its value box's number.
    fn animated(
        &self,
        _block: create_engine::Block,
        pos: [i32; 3],
        _entity: &mod_api::ModBlockEntity,
    ) -> bool {
        value_text::animated(pos)
    }

    fn camera_pose(&self, _host: &dyn ClientHost, event: &mut mod_api::CameraPoseEvent<'_>) {
        board::camera_pose(event);
    }

    /// The use key is taken while a value box's press or board is held.
    fn interaction_key(
        &self,
        _host: &mut dyn ClientHost,
        event: &mut mod_api::InteractionKeyMappingTriggeredEvent,
    ) -> Flow {
        board::interaction_key(event)
    }

    fn mouse_scrolling(&self, host: &mut dyn ClientHost, event: &mut MouseScrollingEvent) -> Flow {
        if board::wheel(host, event.accumulated[1]) == Flow::Cancel {
            return Flow::Cancel;
        }
        shift_wheel(host, event.accumulated)
    }

    /// The board when one is open, else the value tip and the goggles' tooltip.
    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        if board::draw(host, event.draw) {
            return;
        }
        // `PlacementClient.onRenderCrosshairOverlay`, with the crosshair.
        placement::draw(host, event.draw);
        hud::value_tip(host, event.draw);
        hud::goggle_overlay(host, event.draw);
    }

    /// The highlighted value box's outline and the placement helper's ghost.
    fn render_level_stage(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::RenderLevelStageEvent<'_>,
    ) {
        hud::value_box_outline(host, event);
        placement::draw_ghost(host, event);
        crumbling::draw(host, event);
    }

    fn register_commands(&self, _host: &mut dyn ServerHost, commands: &mut Vec<mod_api::Command>) {
        commands::register(commands);
    }

    fn run_mod_command(&self, host: &mut dyn ServerHost, event: &mut CommandCall<'_>) -> Flow {
        commands::run(host, event)
    }
}

/// `CreateLang.translate("large_water_wheel.not_enough_space").color(0xFF5D6C)`.
fn not_enough_space() -> mod_api::Text {
    let mut style = mod_api::text::TextStyle::default();
    style.color = Some("#FF5D6C".to_owned());
    mod_api::Text::translate("create.large_water_wheel.not_enough_space", Vec::new())
        .with_style(style)
}

/// `LargeWaterWheelBlockItem.place` refused on the server: the red line, and the plane it
/// wanted outlined red on the player's client (`showBounds`).
pub(crate) fn large_wheel_refused(
    host: &mut dyn ServerHost,
    player: PlayerRef,
    pos: [i32; 3],
    axis: create_engine::kinetics::Axis,
) {
    let _ = player.action_bar(host, not_enough_space());
    let mut out = Vec::with_capacity(13);
    for v in pos {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.push(match axis {
        create_engine::kinetics::Axis::X => 0,
        create_engine::kinetics::Axis::Y => 1,
        create_engine::kinetics::Axis::Z => 2,
    });
    super::net::send_to_player(host, player, placement::WHEEL_OUTLINE, &out);
}

/// macOS turns a mouse wheel's turn into a sideways scroll while Shift is held, and the game reads
/// that the other way round: sneaking, the hotbar turned backwards. Such a scroll (sideways only,
/// Shift down) steps the hotbar as the same turn of the wheel would without Shift. Not Create's:
/// an addition for this port on macOS.
fn shift_wheel(host: &mut dyn ClientHost, steps: [i32; 2]) -> Flow {
    if std::env::consts::OS != "macos" || steps[1] != 0 || steps[0] == 0 {
        return Flow::Continue;
    }
    if !board::mapping_down(&*host, "key.sneak") {
        return Flow::Continue;
    }
    let Some(slot) = host
        .local_player()
        .and_then(|p| p.selected_slot(&*host))
    else {
        return Flow::Continue;
    };
    // A turn up (positive) selects the slot before, as `Inventory.swapPaint` does.
    let slot = (slot as i32 - steps[0]).rem_euclid(9) as u8;
    if host.select_hotbar_slot(slot).is_ok() {
        Flow::Cancel
    } else {
        Flow::Continue
    }
}