//! Ponder: holding W over an item opens the scenes about it, over the screen that is open; a key
//! (K) opens the index in the world.
//!
//! The scenes are the engine's (`create_engine::ponder`); [`player`] puts one on screen,
//! [`stage`] draws its moving parts, [`screen`] is everything around it.

mod data;
mod player;
pub mod posed;
mod screen;
mod stage;

use super::subsystem::Subsystem;
use crate::glue::names::Named as _;
use create_engine::Block;
use create_engine::ponder::catalog::Catalog;
use create_engine::ponder::timeline::Hold;
use mod_api::{
    ClientHost, Flow, KeyRegistration, ModBlockEntity, Registrar, RegistrationContext,
    ScreenCharTypedPreEvent, ScreenClosingEvent, ScreenKeyPressedPreEvent,
    ScreenMouseButtonPressedPreEvent, ScreenMouseButtonReleasedPreEvent,
    ScreenMouseScrolledPreEvent, ScreenRenderPostEvent, ScreenView,
};
use player::Loaded;
use screen::{Layout, Page, Pen, Viewer};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::Instant;

const MOD: &str = "create";
/// The mod's own screen's id (`ScreenView.id`), the same for every mod's.
const MOD_SCREEN: &str = "mod";
const INDEX_KEY: &str = "ponder";
const HOLD_KEY: &str = "key.keyboard.w";
/// The bits of an input's modifiers: Control, Alt and Super, not Shift.
const CHORD: u32 = 0b1110;
const CONTROL: u32 = 0b10;

struct Active {
    /// The screen Ponder covers.
    over: String,
    viewer: Viewer,
    /// Where the pointer last was while it drags the scene round.
    drag: Option<[f32; 2]>,
}

impl Active {
    /// Turns the scene by how far the pointer has come, while it drags.
    fn drag_to(&mut self, mouse: [f32; 2]) {
        if let Some(from) = &mut self.drag
            && let Some(showing) = self.viewer.showing()
        {
            showing.yaw = (showing.yaw + (mouse[0] - from[0]) * 0.8).rem_euclid(360.0);
            showing.pitch = (showing.pitch + (mouse[1] - from[1]) * 0.6).clamp(-70.0, 80.0);
            *from = mouse;
        }
    }
}

#[derive(Default)]
struct State {
    active: Option<Active>,
    /// The item under the pointer, where Ponder has something about it.
    hovered: Option<String>,
    hold: Hold,
    /// The scenes last loaded, by their place in the catalogue; `None` one that can't be.
    loaded: Vec<(usize, Option<Rc<Loaded>>)>,
    /// The mod's own screen closes at the next client tick.
    close: bool,
    size: [f32; 2],
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Seconds on a clock that only goes forward.
fn now() -> f64 {
    static START: LazyLock<Instant> = LazyLock::new(Instant::now);
    START.elapsed().as_secs_f64()
}

impl State {
    /// Scene `index`, kept while it is one of the two last shown.
    fn load(&mut self, host: &dyn ClientHost, index: usize) -> Option<Rc<Loaded>> {
        if let Some((_, scene)) = self.loaded.iter().find(|(i, _)| *i == index) {
            return scene.clone();
        }
        let scene = Loaded::new(host, index).map(Rc::new);
        self.loaded.truncate(1);
        self.loaded.insert(0, (index, scene.clone()));
        scene
    }

    fn leave(&mut self) {
        if self.active.take().is_some_and(|a| a.over == MOD_SCREEN) {
            self.close = true;
        }
        self.hold = Hold::default();
    }
}

/// Whether `screen` is the one Ponder covers.
fn covers(host: &dyn ClientHost, state: &State, screen: &ScreenView<'_>) -> bool {
    state.active.as_ref().is_some_and(|a| a.over == screen.id)
        && (screen.id != MOD_SCREEN || host.mod_screen() == Some(MOD))
}

/// Whether Ponder covers the open screen: nothing else draws on it then.
pub fn open() -> bool {
    STATE.with_borrow(|s| s.active.is_some())
}

/// The whole screen while Ponder covers it, for mods that lay panels out beside it.
pub fn exclusion_areas(host: &dyn ClientHost, event: &mut mod_api::ScreenExclusionAreasEvent<'_>) {
    STATE.with_borrow(|s| {
        if covers(host, s, event.screen) {
            event.areas.push([0.0, 0.0, s.size[0], s.size[1]]);
        }
    });
}

/// `PonderTooltipHandler.addToTooltip`: the line below an item's name, a bar while W is held.
pub fn item_tooltip(host: &dyn ClientHost, event: &mut mod_api::ItemTooltipEvent<'_>) {
    const GREY: u32 = 0xFFAA_AAAA;
    const DARK: &str = "#555555";
    let item = event.stack.item().name(host);
    if Catalog::get().for_item(&item).is_none() {
        return;
    }
    let dark = |text: String| {
        let mut style = mod_api::text::TextStyle::default();
        style.color = Some(DARK.to_owned());
        mod_api::Text::literal(text).with_style(style)
    };
    let hint = screen::hold_to_ponder(host);
    let hold = STATE.with_borrow(|s| (s.hovered.as_ref() == Some(&item)).then_some(s.hold));
    let width = |s: &str| {
        host.text_width(&mod_api::Text::literal(s))
            .map_or(1, |w| w.max(1))
    };
    let total = (width(&hint) / width("|")) as usize;
    let text = match hold.and_then(|h| h.bars(total)) {
        Some(lit) => mod_api::Text::literal("|".repeat(lit)).append(dark("|".repeat(total - lit))),
        None => dark(hint),
    };
    let at = event.lines.len().min(1);
    event.lines.insert(at, (text, GREY));
}

/// Ponder's screens: first of all subsystems, so it takes the input of the screen it covers.
pub struct Screens;

impl Screens {
    /// Gives an input on the screen Ponder covers to `apply`, and to nothing else.
    fn input(
        host: &dyn ClientHost,
        screen: &ScreenView<'_>,
        apply: impl FnOnce(&mut State, Layout),
    ) -> Flow {
        STATE.with_borrow_mut(|s| {
            if !covers(host, s, screen) {
                return Flow::Continue;
            }
            let layout = Layout(s.size);
            apply(s, layout);
            Flow::Cancel
        })
    }

    /// What `apply` does with the viewer and the scene it shows; true: Ponder closes.
    fn view(s: &mut State, apply: impl FnOnce(&mut Viewer, Option<&Loaded>) -> bool) {
        let Some(active) = &mut s.active else {
            return;
        };
        let scene = match active.viewer.page {
            Page::Scene(showing) => s
                .loaded
                .iter()
                .find(|(i, _)| *i == showing.index)
                .and_then(|(_, scene)| scene.clone()),
            _ => None,
        };
        if apply(&mut active.viewer, scene.as_deref()) {
            s.leave();
        }
    }

    /// A W typed over an item Ponder knows is Ponder's, not a search field's.
    fn holds(host: &dyn ClientHost, modifiers: u32) -> bool {
        modifiers & CHORD == 0
            && STATE.with_borrow(|s| s.active.is_none() && s.hovered.is_some())
            && hovered(host).is_some()
    }
}

/// The item in the slot under the pointer, where Ponder has something about it.
fn hovered(host: &dyn ClientHost) -> Option<String> {
    let id = host.screen_hovered_item()?.name(host);
    Catalog::get().for_item(&id).map(|_| id)
}

impl Subsystem for Screens {
    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        STATE.with_borrow_mut(|s| {
            s.size = event.draw.size();
            if !covers(host, s, event.screen) {
                return;
            }
            let now = now();
            let mouse = event.screen.mouse;
            let Some(active) = &mut s.active else {
                return;
            };
            active.drag_to(mouse);
            let viewer = active.viewer.clone();
            let (scene, outgoing) = match viewer.page {
                Page::Scene(showing) => (
                    s.load(host, showing.index),
                    showing.outgoing(now).and_then(|i| s.load(host, i)),
                ),
                _ => (None, None),
            };
            let mut pen = Pen {
                host,
                draw: &mut *event.draw,
                layout: Layout(s.size),
                mouse,
                now,
            };
            pen.page(&viewer, scene, outgoing);
        });
    }

    fn screen_mouse_pressed(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        let (left, at) = (event.button == 0, event.screen.mouse);
        Self::input(host, event.screen, |s, layout| {
            if !left {
                return;
            }
            if let Some(active) = &mut s.active {
                let turns = active.viewer.showing().is_some() && layout.can_orbit(at);
                active.drag = turns.then_some(at);
            }
            Self::view(s, |viewer, scene| viewer.click(layout, at, now(), scene));
        })
    }

    fn screen_mouse_released(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonReleasedPreEvent<'_>,
    ) -> Flow {
        let at = event.screen.mouse;
        Self::input(host, event.screen, |s, _| {
            if let Some(active) = &mut s.active {
                active.drag_to(at);
                active.drag = None;
            }
        })
    }

    fn screen_mouse_scrolled(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseScrolledPreEvent<'_>,
    ) -> Flow {
        let (by, control) = (event.scroll[1], event.modifiers & CONTROL != 0);
        Self::input(host, event.screen, |s, layout| {
            if by == 0.0 {
                return;
            }
            Self::view(s, |viewer, scene| {
                match viewer.showing() {
                    Some(showing) if control => {
                        let zoom = showing.zoom * 1.12_f32.powf(by as f32);
                        showing.zoom = zoom.clamp(0.6, 1.7);
                    }
                    _ => viewer.scroll(layout, by > 0.0, now(), scene),
                }
                false
            });
        })
    }

    fn screen_key_pressed(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenKeyPressedPreEvent<'_>,
    ) -> Flow {
        if event.key == HOLD_KEY && Self::holds(host, event.modifiers) {
            return Flow::Cancel;
        }
        let (key, repeat) = (event.key, event.repeat);
        Self::input(host, event.screen, |s, _| {
            if repeat {
                return;
            }
            Self::view(s, |viewer, scene| {
                if matches!(key, "key.keyboard.escape" | "key.keyboard.e") {
                    return viewer.back();
                }
                viewer.key(key, now(), scene);
                false
            });
        })
    }

    fn screen_key_released(
        &self,
        host: &dyn ClientHost,
        event: &mut mod_api::ScreenKeyReleasedPreEvent<'_>,
    ) -> Flow {
        Self::input(host, event.screen, |_, _| {})
    }

    fn screen_char_typed(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenCharTypedPreEvent<'_>,
    ) -> Flow {
        if event.c.eq_ignore_ascii_case(&'w') && Self::holds(host, event.modifiers) {
            return Flow::Cancel;
        }
        Self::input(host, event.screen, |_, _| {})
    }

    fn screen_closing(&self, _host: &dyn ClientHost, event: &mut ScreenClosingEvent<'_>) {
        STATE.with_borrow_mut(|s| {
            s.hovered = None;
            s.hold = Hold::default();
            if s.active.as_ref().is_some_and(|a| a.over == event.screen.id) {
                s.active = None;
                s.loaded.clear();
                stage::forget();
            }
        });
    }
}

/// The rest of Ponder: its keys, and the part that draws its scenes' block entities (on the
/// kinetic type, so after `Kinetics`).
pub struct Ponder;

impl Subsystem for Ponder {
    fn register(&self, r: &mut dyn Registrar, _cx: &RegistrationContext) {
        stage::register(r);
        data::register(r);
        let mut key = KeyRegistration::new(INDEX_KEY, "key.keyboard.k");
        key.label = "Ponder".into();
        r.register_key_mapping(key);
    }

    fn animated(&self, _block: Block, _pos: [i32; 3], entity: &ModBlockEntity) -> bool {
        stage::is_stand_in(entity)
    }

    fn client_tick(&self, host: &mut dyn ClientHost) {
        if STATE.with_borrow_mut(|s| std::mem::take(&mut s.close)) && host.mod_screen() == Some(MOD)
        {
            host.mod_screen_close(MOD);
        }
        if super::keys::mod_consume_click(host, MOD, INDEX_KEY) && host.mod_screen_open(MOD) {
            STATE.with_borrow_mut(|s| {
                s.active = Some(Active {
                    over: MOD_SCREEN.to_owned(),
                    viewer: Viewer::index(),
                    drag: None,
                });
            });
            return;
        }
        let over = host.observed_screen_id().map(|id| id.id);
        let item = hovered(&*host).filter(|_| !open());
        let down = item.is_some()
            && host.window_focused()
            && host.is_key_down(HOLD_KEY)
            && !host.modifiers().control();
        STATE.with_borrow_mut(|s| {
            if s.hovered != item {
                s.hold = Hold::default();
                s.hovered = item;
            }
            let done = s.hold.tick(down);
            if let (true, Some(over), Some(item)) = (done, over, &s.hovered)
                && let Some(viewer) = Viewer::about(item, now())
            {
                s.active = Some(Active {
                    over,
                    viewer,
                    drag: None,
                });
                s.hovered = None;
            }
        });
    }

    fn client_reset(&self) {
        STATE.with_borrow_mut(|s| *s = State::default());
        stage::forget();
    }

    fn models_baked(&self, _host: &mut dyn ClientHost) {
        // Other resources may hold other schematics and texts.
        STATE.with_borrow_mut(|s| s.loaded.clear());
    }
}
