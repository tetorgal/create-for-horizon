//! Ponder's pages (`PonderIndexScreen`, `PonderTagScreen`, `PonderUI`): their layout, what
//! clicks, keys and the wheel do on them, and how they look.
//!
//! Adapted from leanwrldd's Create-Horizon (MIT).

use super::player::{Loaded, PITCH, YAW};
use crate::glue::processing::stacks;
use create_engine::ponder::catalog::Catalog;
use create_engine::ponder::scene::{Caption, Colour, Frame};
use create_engine::ponder::timeline::{Playback, hovered_mark, mark_x};
use mod_api::{ClientHost, DrawContext, Text};
use std::rc::Rc;

const INK: u32 = 0xFFEE_EEEE;
const MUTED: u32 = 0xFFA3_A3A3;
const EDGE: u32 = 0x60C0_C0FF;
const HOT: u32 = 0xF0C0_C0FF;
/// Ponder's own sheets (MIT), `assets/ponder/textures/gui/` in its repository.
const WIDGETS: &str = "create:gui/ponder/widgets";
const LOGO: &str = "create:gui/ponder/logo";
/// Ticks after a scene's end before the next one is offered.
const NEXT_UP: f32 = 50.0;
/// A part of the next slide's way left that no longer shows.
const SLID: f32 = 1.0 / 512.0;
const LINE: f32 = 9.0;

/// Ponder's interface texts (`assets/ponder/lang/en_us.json`, MIT), where the resources have no
/// translation.
fn label(host: &dyn ClientHost, key: &str) -> String {
    let english = match key {
        "pondering" | "pondering_tag" => "Pondering about...",
        "identify_mode" => "Identify mode active.\nUnpause with [%1$s]",
        "close" => "Close",
        "identify" => "Identify",
        "next" => "Next Scene",
        "next_up" => "Up Next:",
        "previous" => "Previous Scene",
        "replay" => "Replay",
        "think_back" => "Think Back",
        "slow_text" => "Comfy Reading",
        "welcome" => "Welcome to Ponder",
        "categories" => "Available Categories for %1$s",
        "index_description" => {
            "Click one of the icons below to learn about its associated Items and Blocks"
        }
        "hold_to_ponder" => "Hold [%1$s] to Ponder",
        _ => "",
    };
    host.translate(&format!("ponder.ui.{key}"))
        .unwrap_or_else(|| english.to_owned())
}

/// The tooltip's line, with the key's name.
pub fn hold_to_ponder(host: &dyn ClientHost) -> String {
    label(host, "hold_to_ponder").replace("%1$s", "W")
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    /// The tags, from this page of them on.
    Index(usize),
    /// A tag's items.
    Tag(usize, usize),
    Scene(Showing),
}

/// A scene being shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Showing {
    pub index: usize,
    /// What is pondered about: a scene of the catalogue and which of its items.
    subject: (usize, usize),
    play: Playback,
    pub yaw: f32,
    pub pitch: f32,
    pub zoom: f32,
    pub shift: [f32; 2],
    /// In identify mode; whether the scene ran before.
    inspect: Option<bool>,
    slide: Option<Slide>,
}

/// The scene shown before, on its way out.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Slide {
    index: usize,
    tick: f32,
    yaw: f32,
    pitch: f32,
    zoom: f32,
    sign: f32,
    began: f64,
}

impl Slide {
    fn elapsed(self, now: f64) -> f32 {
        ((now - self.began) * 20.0) as f32
    }

    fn left(self, now: f64) -> f32 {
        0.75_f32.powf(self.elapsed(now))
    }
}

fn slide_offset(scenes: f32) -> [f32; 2] {
    let slide = (200.0 + 400.0 * scenes * scenes) * scenes;
    let (sin, cos) = 55.0_f32.to_radians().sin_cos();
    [slide * cos, -slide * sin * PITCH.to_radians().sin()]
}

impl Showing {
    fn new(index: usize, subject: (usize, usize), now: f64) -> Self {
        Self {
            index,
            subject,
            play: Playback::start(now),
            yaw: YAW,
            pitch: PITCH,
            zoom: 1.0,
            shift: [0.0; 2],
            inspect: None,
            slide: None,
        }
    }

    fn subject(&self) -> &'static str {
        let (scene, item) = self.subject;
        &Catalog::get().scenes[scene].items[item]
    }

    fn tick(&self, now: f64, limit: f32, comfy: bool, scene: &Loaded) -> f32 {
        self.play.tick(now, limit, |tick, elapsed| match comfy {
            true => scene.scene.comfy(tick, elapsed),
            false => tick + elapsed,
        })
    }

    /// The scene still sliding out.
    pub fn outgoing(&self, now: f64) -> Option<usize> {
        self.slide.filter(|s| s.left(now) >= SLID).map(|s| s.index)
    }

    /// This scene and the one before it, with its tick, where the slide has them.
    fn sliding(self, now: f64) -> (Self, Option<(Self, f32)>) {
        let Some(slide) = self.slide.filter(|s| s.left(now) >= SLID) else {
            return (self, None);
        };
        let left = slide.left(now);
        let incoming = Self {
            shift: slide_offset(slide.sign * left),
            ..self
        };
        let outgoing = Self {
            yaw: slide.yaw,
            pitch: slide.pitch,
            zoom: slide.zoom,
            shift: slide_offset(slide.sign * (left - 1.0)),
            ..Self::new(slide.index, self.subject, now)
        };
        (incoming, Some((outgoing, slide.tick + slide.elapsed(now))))
    }
}

#[derive(Clone, Debug)]
pub struct Viewer {
    pub page: Page,
    back: Vec<Page>,
    comfy: bool,
}

/// A key or button of a scene's page.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Action {
    Identify,
    Previous,
    Next,
    Replay,
    Comfy,
    Pause,
}

impl Viewer {
    pub fn index() -> Self {
        Self {
            page: Page::Index(0),
            back: Vec::new(),
            comfy: false,
        }
    }

    /// The scenes about `item`; `None` when there are none.
    pub fn about(item: &str, now: f64) -> Option<Self> {
        Some(Self {
            page: scene_about(item, now)?,
            ..Self::index()
        })
    }

    fn push(&mut self, page: Page) {
        self.back.push(std::mem::replace(&mut self.page, page));
    }

    /// Back to the page before; true when there is none.
    pub fn back(&mut self) -> bool {
        match self.back.pop() {
            Some(page) => {
                self.page = page;
                false
            }
            None => true,
        }
    }

    pub fn showing(&mut self) -> Option<&mut Showing> {
        match &mut self.page {
            Page::Scene(showing) => Some(showing),
            _ => None,
        }
    }

    /// The scene before or after `showing` about the same item.
    fn beside(showing: &Showing, forward: bool) -> Option<usize> {
        let all: Vec<usize> = Catalog::get().scenes_of(showing.subject()).collect();
        let at = all.iter().position(|i| *i == showing.index)?;
        let to = match forward {
            true => at + 1,
            false => at.checked_sub(1)?,
        };
        all.get(to).copied()
    }

    fn go(&mut self, forward: bool, now: f64, scene: Option<&Loaded>) {
        let comfy = self.comfy;
        let Some(showing) = self.showing() else {
            return;
        };
        let Some(index) = Self::beside(showing, forward) else {
            return;
        };
        let slide = scene.map(|scene| Slide {
            index: showing.index,
            tick: showing.tick(now, scene.scene.duration, comfy, scene),
            yaw: showing.yaw,
            pitch: showing.pitch,
            zoom: showing.zoom,
            sign: if forward { 1.0 } else { -1.0 },
            began: now,
        });
        *showing = Showing {
            slide,
            ..Showing::new(index, showing.subject, now)
        };
    }

    pub fn key(&mut self, key: &str, now: f64, scene: Option<&Loaded>) {
        let action = match key {
            "key.keyboard.home" => {
                *self = Self {
                    comfy: self.comfy,
                    ..Self::index()
                };
                return;
            }
            "key.keyboard.left" | "key.keyboard.a" => Action::Previous,
            "key.keyboard.right" | "key.keyboard.d" => Action::Next,
            "key.keyboard.down" | "key.keyboard.s" | "key.keyboard.r" => Action::Replay,
            "key.keyboard.q" => Action::Identify,
            "key.keyboard.space" => Action::Pause,
            _ => return,
        };
        self.act(action, now, scene);
    }

    fn act(&mut self, action: Action, now: f64, scene: Option<&Loaded>) {
        if matches!(action, Action::Previous | Action::Next) {
            return self.go(action == Action::Next, now, scene);
        }
        let comfy = self.comfy;
        let (Some(showing), Some(scene)) = (self.showing(), scene) else {
            return;
        };
        let duration = scene.scene.duration;
        let tick = showing.tick(now, duration, comfy, scene);
        let running = showing.play.running() && tick < duration;
        match action {
            Action::Replay => {
                showing.play = Playback::start(now);
                showing.inspect = None;
            }
            Action::Identify => match showing.inspect.take() {
                Some(resume) => showing.play.set(tick, now, resume),
                None => {
                    showing.inspect = Some(running);
                    showing.play.set(tick, now, false);
                }
            },
            Action::Pause => {
                showing.inspect = None;
                let from = if tick >= duration { 0.0 } else { tick };
                showing.play.set(from, now, !running);
            }
            Action::Comfy => {
                showing.play.set(tick, now, showing.play.running());
                self.comfy = !comfy;
            }
            Action::Previous | Action::Next => {}
        }
    }

    /// A left click; true when Ponder is to close.
    pub fn click(
        &mut self,
        layout: Layout,
        at: [f32; 2],
        now: f64,
        scene: Option<&Loaded>,
    ) -> bool {
        if !self.back.is_empty() && contains(layout.back(), at) {
            return self.back();
        }
        let Page::Scene(showing) = self.page else {
            self.click_card(layout, at, now);
            return false;
        };
        if contains(layout.control(2), at) {
            return true;
        }
        for (slot, tag) in tags(&showing).take(layout.tag_rows()).enumerate() {
            if contains(layout.tag(slot), at) {
                self.push(Page::Tag(tag, 0));
                return false;
            }
        }
        for (slot, action) in CONTROLS {
            if contains(layout.control(slot), at) {
                self.act(action, now, scene);
                return false;
            }
        }
        let Some(loaded) = scene else {
            return false;
        };
        let duration = loaded.scene.duration;
        let [x, _, width, _] = layout.timeline();
        if contains(layout.timeline(), at) {
            let mark = hovered_mark(x, width, at[0], duration, loaded.scene.marks());
            if let (Some(mark), Some(showing)) = (mark, self.showing()) {
                let run = showing.inspect.is_none();
                showing.play.set(mark, now, run);
            }
        } else if contains(layout.next(), at)
            && showing.tick(now, f32::MAX, self.comfy, loaded) >= duration + NEXT_UP
        {
            self.go(true, now, scene);
        }
        false
    }

    fn click_card(&mut self, layout: Layout, at: [f32; 2], now: f64) {
        let cards = cards(&self.page);
        let grid = layout.grid(&self.page, cards.len());
        if grid.page > 0 && contains(layout.turn(false), at) {
            return self.turn_to(grid.page - 1);
        }
        if grid.page + 1 < grid.pages && contains(layout.turn(true), at) {
            return self.turn_to(grid.page + 1);
        }
        let main = main_card(&self.page).filter(|_| contains(grid.main_tile(), at));
        let card = main.or_else(|| {
            let shown = cards.into_iter().skip(grid.page * grid.capacity);
            shown
                .take(grid.count)
                .enumerate()
                .find(|(slot, _)| contains(grid.tile(*slot), at))
                .map(|(_, card)| card)
        });
        let page = match card {
            Some(Card::Tag(tag)) => Some(Page::Tag(tag, 0)),
            Some(Card::Item(item)) => scene_about(item, now),
            None => None,
        };
        if let Some(page) = page {
            self.push(page);
        }
    }

    fn turn_to(&mut self, page: usize) {
        match &mut self.page {
            Page::Index(at) | Page::Tag(_, at) => *at = page,
            Page::Scene(_) => {}
        }
    }

    pub fn scroll(&mut self, layout: Layout, up: bool, now: f64, scene: Option<&Loaded>) {
        if self.showing().is_some() {
            return self.go(up, now, scene);
        }
        let grid = layout.grid(&self.page, cards(&self.page).len());
        self.turn_to(match up {
            true => grid.page.saturating_sub(1),
            false => (grid.page + 1).min(grid.pages - 1),
        });
    }
}

fn scene_about(item: &str, now: f64) -> Option<Page> {
    let catalog = Catalog::get();
    let scene = catalog.for_item(item)?;
    let which = catalog.scenes[scene].items.iter().position(|i| i == item)?;
    Some(Page::Scene(Showing::new(scene, (scene, which), now)))
}

/// The tags a scene's page offers: its own, and its subject's.
fn tags(showing: &Showing) -> impl Iterator<Item = usize> + use<> {
    let catalog = Catalog::get();
    let scene = &catalog.scenes[showing.index];
    let of_item: Vec<usize> = catalog.tags_of(showing.subject()).collect();
    (0..catalog.tags.len())
        .filter(move |i| scene.tags.contains(&catalog.tags[*i].id) || of_item.contains(i))
}

#[derive(Clone, Copy)]
enum Card {
    Tag(usize),
    Item(&'static str),
}

fn cards(page: &Page) -> Vec<Card> {
    let catalog = Catalog::get();
    match page {
        Page::Index(_) => (0..catalog.tags.len())
            .filter(|i| catalog.tags[*i].index)
            .map(Card::Tag)
            .collect(),
        Page::Tag(tag, _) => {
            let tag = &catalog.tags[*tag];
            tag.items
                .iter()
                .filter(|i| Some(*i) != tag.main_item.as_ref())
                .map(|i| Card::Item(i))
                .collect()
        }
        Page::Scene(_) => Vec::new(),
    }
}

/// A tag's main item, apart from the others.
fn main_card(page: &Page) -> Option<Card> {
    let Page::Tag(tag, _) = page else {
        return None;
    };
    let item = Catalog::get().tags[*tag].main_item.as_deref()?;
    Some(Card::Item(item))
}

impl Card {
    fn icon(self) -> &'static str {
        match self {
            Card::Tag(tag) => &Catalog::get().tags[tag].icon,
            Card::Item(item) => item,
        }
    }

    fn opens(self) -> bool {
        match self {
            Card::Tag(_) => true,
            Card::Item(item) => Catalog::get().for_item(item).is_some(),
        }
    }

    fn texts(self, host: &dyn ClientHost) -> (String, String) {
        match self {
            Card::Tag(tag) => tag_texts(host, tag),
            Card::Item(item) => (item_title(host, item), String::new()),
        }
    }
}

/// Which control of a scene's page does what; the third closes.
const CONTROLS: [(usize, Action); 5] = [
    (0, Action::Identify),
    (1, Action::Previous),
    (3, Action::Next),
    (4, Action::Replay),
    (5, Action::Comfy),
];

/// Where things are on a screen of this size, as `[x, y, width, height]`.
#[derive(Clone, Copy, Debug)]
pub struct Layout(pub [f32; 2]);

impl Layout {
    fn scene(self) -> [f32; 4] {
        [0.0, 0.0, self.0[0], self.0[1]]
    }

    /// Where dragging turns the scene.
    pub fn can_orbit(self, at: [f32; 2]) -> bool {
        let [w, h] = self.0;
        contains([61.0, 61.0, w - 82.0, h - 117.0], at)
    }

    fn control(self, slot: usize) -> [f32; 4] {
        let [w, h] = self.0;
        let x = [-96.0, -38.0, -10.0, 18.0, 76.0]
            .get(slot)
            .map_or(w - 51.0, |dx| w * 0.5 + dx);
        [x, h - 51.0, 20.0, 20.0]
    }

    fn back(self) -> [f32; 4] {
        [31.0, self.0[1] - 51.0, 20.0, 20.0]
    }

    fn timeline(self) -> [f32; 4] {
        let w = self.0[0].min(220.0);
        [(self.0[0] - w) * 0.5, self.0[1] - 29.0, w, 21.0]
    }

    fn tag(self, slot: usize) -> [f32; 4] {
        [31.0, 81.0 + 30.0 * slot as f32, 20.0, 20.0]
    }

    fn tag_rows(self) -> usize {
        ((self.0[1] - 136.0) / 30.0).max(0.0).ceil() as usize
    }

    fn next(self) -> [f32; 4] {
        let [w, h] = self.0;
        let width = (w * 0.5 - 53.0).clamp(1.0, 180.0);
        [w * 0.5 + 40.0, h - 90.0, width, 31.0]
    }

    fn turn(self, next: bool) -> [f32; 4] {
        let dx = if next { 80.0 } else { -100.0 };
        [self.0[0] * 0.5 + dx, self.0[1] - 38.0, 20.0, 20.0]
    }

    fn grid(self, page: &Page, cards: usize) -> Grid {
        let [width, height] = self.0;
        let columns = ((width - 24.0) / Grid::STEP).floor().max(1.0) as usize;
        let (page, rows, center) = match page {
            Page::Index(at) => (*at, 1, 154.0_f32.min(height - 70.0)),
            Page::Tag(_, at) => (*at, 3, (height * 0.15 + 85.0).floor()),
            Page::Scene(_) => (0, 1, 0.0),
        };
        let capacity = columns * rows;
        let count = cards.saturating_sub(page * capacity).min(capacity);
        Grid {
            width,
            center,
            rows: count.div_ceil(columns.min(11)).clamp(1, rows),
            capacity,
            page,
            pages: cards.div_ceil(capacity).max(1),
            count,
        }
    }
}

/// `LayoutHelper.centeredHorizontal`: rows of tiles about the screen's middle.
struct Grid {
    width: f32,
    center: f32,
    rows: usize,
    /// How many tiles a page has room for, and which page of them this is.
    capacity: usize,
    page: usize,
    pages: usize,
    count: usize,
}

impl Grid {
    const STEP: f32 = 36.0;

    fn in_row(&self, row: usize) -> usize {
        self.count / self.rows + usize::from(row < self.count % self.rows)
    }

    fn height(&self) -> f32 {
        Self::STEP * (self.rows - 1) as f32 + 28.0
    }

    fn tile(&self, slot: usize) -> [f32; 4] {
        let (mut column, mut row) = (slot, 0);
        while column >= self.in_row(row) && row + 1 < self.rows {
            column -= self.in_row(row);
            row += 1;
        }
        let width = Self::STEP * self.in_row(row) as f32 + 28.0 - Self::STEP;
        [
            (self.width * 0.5).floor() - width * 0.5 + 4.0 + Self::STEP * column as f32,
            self.center - self.height() * 0.5 + 4.0 + Self::STEP * row as f32,
            20.0,
            20.0,
        ]
    }

    fn main_tile(&self) -> [f32; 4] {
        [self.tile(0)[0] - 52.0, self.center - 10.0, 20.0, 20.0]
    }
}

pub fn contains([x, y, w, h]: [f32; 4], at: [f32; 2]) -> bool {
    at[0] >= x && at[0] < x + w && at[1] >= y && at[1] < y + h
}

/// What a page is drawn with.
pub struct Pen<'a> {
    pub host: &'a dyn ClientHost,
    pub draw: &'a mut dyn DrawContext,
    pub layout: Layout,
    pub mouse: [f32; 2],
    pub now: f64,
}

impl Pen<'_> {
    /// Draws `viewer`'s page; `scene`, and `outgoing` the one sliding out, are loaded.
    pub fn page(
        &mut self,
        viewer: &Viewer,
        scene: Option<Rc<Loaded>>,
        outgoing: Option<Rc<Loaded>>,
    ) {
        let [w, h] = self.layout.0;
        self.host.apply_screen_blur();
        self.draw.fill([0.0, 0.0, w, h], 0xE810_1010);
        match (&viewer.page, scene) {
            (Page::Scene(showing), Some(scene)) => self.scene(viewer, *showing, &scene, outgoing),
            (Page::Scene(showing), None) => {
                let icon = showing.subject();
                self.heading([21.0, 21.0], "Scene unavailable", "", icon);
                let close = label(self.host, "close");
                self.button(self.layout.control(2), 1, &close, true, false);
            }
            (page, _) => self.cards(page),
        }
        if let Some(before) = viewer.back.last() {
            let at = self.layout.back();
            let back = label(self.host, "think_back");
            if let Page::Tag(tag, _) = before {
                self.tile(at, &Catalog::get().tags[*tag].icon, true);
                if contains(at, self.mouse) {
                    self.tooltip(&back, "");
                }
            } else {
                self.button(at, 3, &back, true, false);
            }
        }
    }

    fn scene(
        &mut self,
        viewer: &Viewer,
        showing: Showing,
        scene: &Loaded,
        outgoing: Option<Rc<Loaded>>,
    ) {
        let rect = self.layout.scene();
        let duration = scene.scene.duration;
        let now = self.now;
        let tick = showing.tick(now, duration, viewer.comfy, scene);
        let frame = scene.scene.frame(tick);
        let (placed, exiting) = showing.sliding(now);
        if let (Some(old), Some((placed, tick))) = (outgoing, exiting) {
            let tick = tick.min(old.scene.duration);
            let frame = old.scene.frame(tick);
            old.draw(self.host, self.draw, rect, &placed, &frame, tick, 1);
        }
        scene.draw(self.host, self.draw, rect, &placed, &frame, tick, 0);
        if showing.inspect.is_none() {
            for caption in &frame.captions {
                self.caption(caption, scene, &placed, &frame);
            }
        }
        self.scene_controls(viewer, &showing, tick, scene);
        if showing.inspect.is_some() {
            self.identify(scene, &placed, &frame);
        } else if showing.tick(now, f32::MAX, viewer.comfy, scene) >= duration + NEXT_UP
            && let Some(next) = Viewer::beside(&showing, true)
        {
            let rect @ [x, y, w, _] = self.layout.next();
            self.border(rect, contains(rect, self.mouse), false);
            let up = label(self.host, "next_up");
            self.draw.text(&up, [x + 4.0, y + 3.0], MUTED, false);
            let title = scene_title(self.host, next);
            for (i, line) in self.wrap(&title, w - 8.0).iter().take(2).enumerate() {
                let at = [x + 4.0, y + 13.0 + i as f32 * LINE];
                self.draw.text(line, at, INK, false);
            }
        }
    }

    fn identify(&mut self, scene: &Loaded, showing: &Showing, frame: &Frame<'_>) {
        let over_tag = tags(showing)
            .take(self.layout.tag_rows())
            .enumerate()
            .any(|(slot, _)| contains(self.layout.tag(slot), self.mouse));
        if over_tag || self.mouse[1] >= self.layout.0[1] - 80.0 {
            return;
        }
        let rect = self.layout.scene();
        match scene.block_under(rect, showing, frame, self.mouse) {
            Some(id) => {
                let title = item_title(self.host, id);
                self.tooltip(&title, "");
            }
            None => {
                let text = label(self.host, "identify_mode").replace("%1$s", "Q");
                let (title, rest) = text.split_once('\n').unwrap_or((&text, ""));
                self.tooltip(title, rest);
            }
        }
    }

    fn scene_controls(&mut self, viewer: &Viewer, showing: &Showing, tick: f32, scene: &Loaded) {
        let host = self.host;
        let title = scene_title(host, showing.index);
        let about = label(host, "pondering");
        self.heading([21.0, 21.0], &title, &about, showing.subject());
        for (slot, tag) in tags(showing).take(self.layout.tag_rows()).enumerate() {
            let rect = self.layout.tag(slot);
            self.tile(rect, &Catalog::get().tags[tag].icon, true);
            if contains(rect, self.mouse) {
                let (title, description) = tag_texts(host, tag);
                self.tooltip(&title, &description);
            }
        }
        let [w, h] = self.layout.0;
        for side in [-1.0_f32, 1.0] {
            let x = w * 0.5 + side * 40.0;
            let arrow = [
                [x - side * 20.0, h - 51.0],
                [x, h - 51.0],
                [x + side * 6.0, h - 41.0],
                [x, h - 31.0],
            ];
            self.draw.quad(arrow, 0x3839_384C);
        }
        let previous = Viewer::beside(showing, false).is_some();
        let next = Viewer::beside(showing, true).is_some();
        let inspecting = showing.inspect.is_some();
        for (slot, column, key, active, on) in [
            (0, 3, "identify", true, inspecting),
            (1, 0, "previous", previous, false),
            (2, 1, "close", true, false),
            (3, 2, "next", next, false),
            (4, 4, "replay", true, false),
            (5, 6, "slow_text", true, viewer.comfy),
        ] {
            let name = label(host, key);
            self.button(self.layout.control(slot), column, &name, active, on);
        }
        self.progress(tick, scene.scene.duration, scene.scene.marks());
    }

    fn progress(&mut self, tick: f32, duration: f32, marks: &[f32]) {
        let bar @ [x, y, width, _] = self.layout.timeline();
        self.border([x, y, width, 3.0], false, false);
        let done = (width - 2.0) * tick / duration;
        self.draw.fill([x + 1.0, y + 1.0, done, 2.0], 0x80AA_AADD);
        let hovered = contains(bar, self.mouse)
            .then(|| hovered_mark(x, width, self.mouse[0], duration, marks))
            .flatten();
        let inner = marks.iter().copied().filter(|m| *m > 0.0 && *m < duration);
        let ends = hovered.filter(|m| *m == 0.0 || *m == duration);
        for mark in inner.chain(ends) {
            let at = mark_x(x, width, mark, duration);
            if hovered == Some(mark) {
                self.draw.fill([at, y - 3.0, 2.0, 9.0], HOT);
                let way = if tick < mark { ">" } else { "<" };
                self.draw.text(way, [at + 4.0, y + 8.0], INK, false);
            } else {
                self.draw.fill([at, y - 2.0, 2.0, 5.0], EDGE);
            }
        }
    }

    fn cards(&mut self, page: &Page) {
        let host = self.host;
        let [w, h] = self.layout.0;
        let cards = cards(page);
        let grid = self.layout.grid(page, cards.len());
        match page {
            Page::Tag(tag, _) => {
                let (title, description) = tag_texts(host, *tag);
                let about = label(host, "pondering_tag");
                let icon = &Catalog::get().tags[*tag].icon;
                let at = [w * 0.5 - 99.0, (h * 0.15 - 19.0).max(4.0)];
                self.heading(at, &title, &about, icon);
                let y = (grid.center + 14.0 * grid.rows as f32 + 13.0).min(h - 66.0);
                self.boxed(w * 0.5, y, w * 0.45, &description);
            }
            _ => {
                let welcome = label(host, "welcome");
                self.heading([w * 0.5 - 70.0, 30.0], &welcome, "", "");
                let about = label(host, "index_description");
                self.boxed(w * 0.5, 80.0_f32.min(h * 0.34), w * 0.5, &about);
                let categories = label(host, "categories").replace("%1$s", "Create");
                let above = grid.tile(0)[1] - 22.0;
                self.boxed(w * 0.5, above, w * 0.85, &categories);
            }
        }
        if cards.is_empty() {
            return;
        }
        let x = grid.tile(0)[0] - 23.0;
        let top = grid.center - grid.height() * 0.5 - 5.0;
        self.streak([x, top, w - 2.0 * x, grid.height() + 10.0]);
        let mut hovered = None;
        let shown = cards.iter().skip(grid.page * grid.capacity);
        let tiles = shown
            .take(grid.count)
            .enumerate()
            .map(|(slot, card)| (grid.tile(slot), *card))
            .chain(main_card(page).map(|card| (grid.main_tile(), card)));
        for (rect, card) in tiles {
            self.tile(rect, card.icon(), card.opens());
            if contains(rect, self.mouse) {
                hovered = Some(card);
            }
        }
        if grid.pages > 1 {
            for (next, column) in [(false, 0), (true, 2)] {
                let active = match next {
                    true => grid.page + 1 < grid.pages,
                    false => grid.page > 0,
                };
                self.button(self.layout.turn(next), column, "", active, false);
            }
            let pages = format!("{}/{}", grid.page + 1, grid.pages);
            self.boxed(w * 0.5, h - 32.0, 120.0, &pages);
        }
        if let Some(card) = hovered {
            let (title, description) = card.texts(host);
            self.tooltip(&title, &description);
        }
    }

    /// `TextWindowElement`.
    fn caption(&mut self, caption: &Caption, scene: &Loaded, showing: &Showing, frame: &Frame<'_>) {
        let text = scene.caption(&caption.key);
        if text.is_empty() {
            return;
        }
        let [w, h] = self.layout.0;
        let target = caption
            .target
            .map(|at| scene.on_screen(at, self.layout.scene(), showing, frame));
        let [tx, ty] = target.unwrap_or([
            w * 0.5,
            (h - 200.0) * 0.5 + caption.y.unwrap_or(100.0) - 8.0,
        ]);
        let off = ((h * 0.5 - ty - 10.0) / 100.0).powi(2);
        let mut anchor = w * (0.75 - off * 0.125);
        if caption.near {
            anchor = anchor.min(tx + 50.0);
        }
        let x = (anchor - 10.0).clamp(7.0, (w - 118.0).max(7.0));
        let lines = self.wrap(text, (w - x - 12.0).clamp(1.0, 180.0));
        let width = self.widest(&lines) + 8.0;
        let height = lines.len() as f32 * LINE + 5.0;
        let y = ty.clamp(6.0, (h - height - 58.0).max(6.0));
        let tint = caption_tint(caption.colour);
        if target.is_some() {
            let start = tx.clamp(0.0, w);
            let end = x + 4.0;
            let (left, long) = (start.min(end), (start - end).abs());
            self.draw.fill([left, y, long, 1.0], tint);
            self.draw.fill([left, y + 1.0, long, 1.0], 0xFF49_4949);
        }
        self.draw
            .fill([x - 1.0, y + 2.0, width + 2.0, height + 2.0], 0x607A_6000);
        self.draw.fill([x, y + 3.0, width, height], 0xFF00_0000);
        for (i, line) in lines.iter().enumerate() {
            let at = [x + 4.0, y + 6.0 + i as f32 * LINE];
            self.draw.text(line, at, tint, false);
        }
    }

    /// A title by its icon (none: Ponder's own).
    fn heading(&mut self, [x, y]: [f32; 2], title: &str, above: &str, icon: &str) {
        let wide = self.layout.0[0] - x;
        let lines = self.wrap(title, (wide - 47.0).clamp(1.0, 180.0));
        let height = match above.is_empty() {
            true => 35.0,
            false => 26.0 + lines.len() as f32 * LINE,
        };
        self.streak([x + 34.0, y - 2.0, (wide - 34.0).min(280.0), height]);
        self.border([x, y, 30.0, 30.0], false, false);
        match icon.is_empty() {
            true => {
                let to = [x - 1.0, y - 1.0, 32.0, 32.0];
                self.draw.sprite(LOGO, [0.0, 0.0, 32.0, 32.0], to, None);
            }
            false => self.icon(icon, [x - 1.0, y - 1.0], 32.0),
        }
        let mut at = [x + 38.0, y + 11.0];
        if !above.is_empty() {
            self.draw.text(above, [at[0], y + 4.0], MUTED, false);
            at[1] = y + 18.0;
        }
        for (i, line) in lines.iter().enumerate() {
            let at = [at[0], at[1] + i as f32 * LINE];
            self.draw.text(line, at, INK, false);
        }
    }

    fn boxed(&mut self, center: f32, y: f32, max: f32, text: &str) {
        let lines = self.wrap(text, max);
        let w = self.widest(&lines) + 8.0;
        let h = lines.len() as f32 * LINE + 6.0;
        self.border([center - w * 0.5, y - 3.0, w, h], false, false);
        for (i, line) in lines.iter().enumerate() {
            let x = center - self.draw.text_width(line) * 0.5;
            self.draw.text(line, [x, y + i as f32 * LINE], INK, false);
        }
    }

    fn tile(&mut self, rect: [f32; 4], item: &str, active: bool) {
        self.border(rect, contains(rect, self.mouse), !active);
        self.icon(item, [rect[0] - 2.0, rect[1] - 2.0], 24.0);
    }

    fn icon(&mut self, item: &str, at: [f32; 2], size: f32) {
        if let Some(key) = stacks::key(self.host, item) {
            self.draw.item(key, at, size);
        }
    }

    /// `PonderButton` with one of the sheet's icons.
    fn button(&mut self, rect: [f32; 4], column: u8, name: &str, active: bool, on: bool) {
        let hovered = contains(rect, self.mouse);
        self.border(rect, (hovered && active) || on, !active);
        let [x, y, _, _] = rect;
        let from = [f32::from(column) * 16.0, 32.0, 16.0, 16.0];
        self.draw
            .sprite(WIDGETS, from, [x + 2.0, y + 2.0, 16.0, 16.0], None);
        if !active {
            self.draw.fill([x + 1.0, y + 1.0, 18.0, 18.0], 0x6A00_0000);
        }
        if hovered && !name.is_empty() {
            let [w, h] = self.layout.0;
            let width = self.draw.text_width(name);
            let left = (x + 10.0 - width * 0.5).clamp(1.0, (w - width - 1.0).max(1.0));
            let at = [left, (y + 35.0).min(h - 11.0)];
            self.draw.text(name, at, MUTED, false);
        }
    }

    fn border(&mut self, [x, y, w, h]: [f32; 4], lit: bool, disabled: bool) {
        let colour = match (disabled, lit) {
            (true, _) => 0x5090_9090,
            (_, true) => HOT,
            _ => EDGE,
        };
        let below = (colour & 0x00FF_FFFF) | ((colour >> 25) << 24);
        self.draw.fill([x, y, w, h], 0xFF00_0000);
        self.draw.fill([x, y, w, 1.0], colour);
        self.draw.fill([x, y + h - 1.0, w, 1.0], below);
        for side in [x, x + w - 1.0] {
            let long = (h - 2.0).max(0.0);
            self.draw
                .fill_gradient([side, y + 1.0, 1.0, long], colour, below);
        }
    }

    /// `UIRenderHelper.streak`: a shade fading to the right.
    fn streak(&mut self, [x, y, w, h]: [f32; 4]) {
        for i in 0..16 {
            let t = i as f32 / 16.0;
            let alpha = match t < 0.5 {
                true => 158.0 - 64.0 * t,
                false => 126.0 * ((1.0 - t) * 2.0).powi(3),
            };
            let part = [x + t * w, y, w / 16.0, h];
            self.draw.fill(part, (alpha as u32) << 24 | 0x0010_1010);
        }
    }

    fn tooltip(&mut self, title: &str, rest: &str) {
        let mut lines = vec![Text::literal(title)];
        lines.extend(self.wrap(rest, 170.0).into_iter().map(Text::literal));
        let _ = self.draw.gui_tooltip(&lines, self.mouse);
    }

    fn widest(&self, lines: &[String]) -> f32 {
        lines
            .iter()
            .fold(0.0, |most, line| self.draw.text_width(line).max(most))
    }

    fn wrap(&self, text: &str, width: f32) -> Vec<String> {
        wrap(text, width, |s| self.draw.text_width(s))
    }
}

/// `text` in lines at most `max` wide, broken between words, or within one that is wider (a
/// language without spaces).
fn wrap(text: &str, max: f32, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let joined = match line.is_empty() {
            true => word.to_owned(),
            false => format!("{line} {word}"),
        };
        if width(&joined) <= max {
            line = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            line.push(c);
            if width(&line) > max && line.chars().count() > 1 {
                line.pop();
                lines.push(std::mem::replace(&mut line, c.to_string()));
            }
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    lines
}

/// `TextWindowElement`: the palette's colour halfway to its pale yellow.
fn caption_tint(colour: Colour) -> u32 {
    let [_, r, g, b] = colour.rgb().to_be_bytes();
    let mix = |a: u8, b: u8| u8::midpoint(a, b);
    u32::from_be_bytes([255, mix(255, r), mix(255, g), mix(221, b)])
}

fn tag_texts(host: &dyn ClientHost, tag: usize) -> (String, String) {
    let id = &Catalog::get().tags[tag].id;
    let text = |key: String| host.translate(&key).unwrap_or_default();
    (
        text(format!("create.ponder.tag.{id}")),
        text(format!("create.ponder.tag.{id}.description")),
    )
}

fn scene_title(host: &dyn ClientHost, scene: usize) -> String {
    let key = &Catalog::get().scenes[scene].key;
    host.translate(&format!("create.ponder.{key}.header"))
        .unwrap_or_default()
}

/// A block's or item's name in the player's language, else from its id.
fn item_title(host: &dyn ClientHost, id: &str) -> String {
    let path = id.replacen(':', ".", 1);
    host.translate(&format!("block.{path}"))
        .or_else(|| host.translate(&format!("item.{path}")))
        .unwrap_or_else(|| crate::glue::display::item_name(id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene_of(page: &Page) -> usize {
        match page {
            Page::Scene(s) => s.index,
            _ => panic!("{page:?}"),
        }
    }

    #[test]
    fn scenes_about_an_item_follow_each_other() {
        let mut v = Viewer::about("create:shaft", 0.0).unwrap();
        let all: Vec<usize> = Catalog::get().scenes_of("create:shaft").collect();
        assert!(all.len() > 1);
        v.key("key.keyboard.a", 0.0, None);
        assert_eq!(scene_of(&v.page), all[0]);
        for &next in &all[1..] {
            v.key("key.keyboard.d", 0.0, None);
            assert_eq!(scene_of(&v.page), next);
        }
        v.key("key.keyboard.d", 0.0, None);
        assert_eq!(scene_of(&v.page), *all.last().unwrap());
        assert!(v.back());
    }

    #[test]
    fn a_tag_opens_from_the_index_and_thinks_back() {
        let layout = Layout([427.0, 240.0]);
        let mut v = Viewer::index();
        let grid = layout.grid(&v.page, cards(&v.page).len());
        let [x, y, _, _] = grid.tile(0);
        assert!(!v.click(layout, [x + 5.0, y + 5.0], 0.0, None));
        let Page::Tag(tag, 0) = v.page else {
            panic!("{:?}", v.page)
        };
        assert!(Catalog::get().tags[tag].index);
        let [x, y, _, _] = layout.back();
        assert!(!v.click(layout, [x + 5.0, y + 5.0], 0.0, None));
        assert_eq!(v.page, Page::Index(0));
    }

    /// Every card of every page has a tile of its own on the screen.
    #[test]
    fn tiles_fit_and_do_not_meet() {
        for size in [[320.0, 240.0], [427.0, 240.0], [960.0, 540.0]] {
            let layout = Layout(size);
            let pages = (0..Catalog::get().tags.len()).map(|t| Page::Tag(t, 0));
            for page in pages.chain([Page::Index(0)]) {
                let grid = layout.grid(&page, cards(&page).len());
                let tiles: Vec<_> = (0..grid.count).map(|i| grid.tile(i)).collect();
                for (i, t) in tiles.iter().enumerate() {
                    assert!(t[0] >= 0.0 && t[0] + t[2] <= size[0], "{page:?} {t:?}");
                    assert!(tiles[..i].iter().all(|o| !contains(*o, [t[0], t[1]])));
                }
            }
        }
    }

    #[test]
    fn text_wraps_between_words_and_within_long_ones() {
        let width = |s: &str| s.chars().count() as f32;
        assert_eq!(wrap("ab cd ef", 5.0, width), ["ab cd", "ef"]);
        assert_eq!(wrap("abcdefg hi", 3.0, width), ["abc", "def", "g", "hi"]);
        assert!(wrap("", 3.0, width).is_empty());
    }
}
