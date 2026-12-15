//! A storyboard over its schematic (`PonderScene`), worked out at any tick: going back is the same
//! as playing up to there.
//!
//! Adapted from leanwrldd's Create-Horizon (MIT).

use super::catalog::Entry;
use super::json::Json;
use super::machines::{self, ArmOrder, ArmPose, ArmRun, Craft, CrafterView, Level, Pour};
use crate::arm::Angles;
use crate::belt::{self, Segment};
use crate::press;
use crate::schematic::{Nbt, PaletteState, Structure};
use std::collections::{BTreeMap, BTreeSet};

pub type Pos = [i32; 3];
pub type V3 = [f32; 3];

/// The ticks a section takes to slide in or out (`FadeIntoSceneInstruction`).
const FADE: f32 = 15.0;
/// How long a caption no storyboard time covers holds the scene open at most.
const CAPTION_TAIL: f32 = 140.0;
const GRAVITY: f32 = 0.04;
const DRAG: f32 = 0.98;

/// A block property's values in the block's own order, for `cycleBlockProperty`.
pub type Values<'a> = &'a dyn Fn(&str, &str) -> Vec<String>;

enum Event {
    Show(u32, Vec<Pos>, Option<V3>),
    Hide(u32, Option<Vec<Pos>>, Option<V3>),
    Block(Vec<Pos>, usize),
    Speed(Vec<Pos>, f32, f32),
    Move(u32, V3, f32),
    Rotate(u32, V3, f32),
    Pivot(u32, V3),
    Stabilize(u32, V3),
    Yaw(f32),
    Caption(usize),
    Control(V3, f32),
    Line(V3, V3, Colour, f32),
    Outline(V3, V3, Colour, f32),
    Item(usize),
    ItemSet(String),
    ItemMotion(u32, V3),
    Data(Vec<Pos>, BTreeMap<String, Json>),
    Press(Vec<Pos>, press::Mode),
    Animate(Pos, f32, f32),
    Flap(Pos, bool),
    Arm(Pos, ArmOrder, Option<Angles>),
    Pour(Vec<Pos>, Pour),
    Craft(Vec<Pos>, Craft),
    Board(Vec<Pos>, usize, BoardEdit),
    Panel(PanelAt, PanelEdit),
    Destroy(Pos),
    Pulse(Vec<Pos>),
    Crack(Pos, Option<u8>),
    Particles(Emitter),
    BeltPut(u32, Pos, String),
    BeltRemove(Pos),
    BeltStall(u32, bool),
    BeltChange(u32, String),
    Parrot(u32, V3),
    Mob(u32, V3, String, f32, BTreeMap<String, Json>),
    MobData(u32, String, Json),
    EntityMove(u32, V3, f32),
    EntityTurn(u32, V3, f32),
    EntityHide(u32),
}

/// The instructions a scene plays without: what each would show is left out.
pub const UNPLAYED: &[&str] = &[
    "birb_conductor",
    "birb_pose",
    "cart",
    "glue",
    "grind",
    "poi",
];

const ARM: &str = "create:mechanical_arm";
/// The first link of what crafters let go of, past any a storyboard gives.
const CRAFTED: u32 = 1 << 24;

/// `PonderPalette`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Colour {
    White,
    Black,
    Red,
    Green,
    Blue,
    Slow,
    Medium,
    Fast,
    Input,
    Output,
}

impl Colour {
    fn read(name: &str) -> Colour {
        match name {
            "black" => Colour::Black,
            "red" => Colour::Red,
            "green" => Colour::Green,
            "blue" => Colour::Blue,
            "slow" => Colour::Slow,
            "medium" => Colour::Medium,
            "fast" => Colour::Fast,
            "input" => Colour::Input,
            "output" => Colour::Output,
            _ => Colour::White,
        }
    }

    pub fn rgb(self) -> u32 {
        match self {
            Colour::White => 0xEE_EEEE,
            Colour::Black => 0x22_1111,
            Colour::Red => 0xFF_5D6C,
            Colour::Green => 0x8C_BA51,
            Colour::Blue => 0x5F_6CAF,
            Colour::Slow => 0x22_FF22,
            Colour::Medium => 0x00_84FF,
            Colour::Fast => 0xFF_55FF,
            Colour::Input => 0x7F_CDE0,
            Colour::Output => 0xDD_C166,
        }
    }
}

/// `showText`.
pub struct Caption {
    /// The text's language key.
    pub key: String,
    pub at: f32,
    pub duration: f32,
    pub target: Option<V3>,
    /// `placeNearTarget`.
    pub near: bool,
    /// `independent(y)`.
    pub y: Option<f32>,
    pub colour: Colour,
}

/// `effects.emitParticles`.
#[derive(Clone, Debug)]
pub struct Emitter {
    pub kind: String,
    pub at: V3,
    pub motion: V3,
    /// Anywhere in the block at `at` (`particleEmitterWithinBlockSpace`).
    pub within: bool,
    pub per_tick: f32,
    ticks: f32,
    /// How far each particle's motion may stray.
    pub jitter: f32,
}

struct Thrown {
    link: u32,
    item: String,
    at: f32,
    from: V3,
    motion: V3,
    until: f32,
}

pub struct Scene {
    palette: Vec<PaletteState>,
    blocks: BTreeMap<Pos, usize>,
    data: BTreeMap<Pos, Nbt>,
    tanks: BTreeMap<Pos, Level>,
    speeds: BTreeMap<Pos, f32>,
    /// Each block's speed over time: from the tick, in rpm.
    speed_log: BTreeMap<Pos, Vec<(f32, f32)>>,
    events: Vec<(f32, Event)>,
    captions: Vec<Caption>,
    thrown: Vec<Thrown>,
    marks: Vec<f32>,
    /// When captions are up, for comfy reading.
    reading: Vec<(f32, f32)>,
    pub duration: f32,
    /// The view's centre.
    pub center: V3,
    /// The scene's largest extent in blocks.
    pub extent: f32,
    pub scale: f32,
    crafters: BTreeMap<Pos, Vec<CrafterView>>,
    /// The instructions left out.
    pub unplayed: usize,
}

/// A factory gauge's panel: its block and its slot.
pub type PanelAt = (Pos, u8);

/// What a scene does to a factory gauge's panel (`FactoryGaugeScenes`' helpers).
#[derive(Clone, Debug, PartialEq)]
enum PanelEdit {
    Item(String),
    Powered(bool),
    Visible(bool),
    Count(i32),
    Flash,
    /// `disconnectAll`.
    Clear,
    Join(PanelAt),
    Bend(PanelAt, i32),
}

/// What a scene has changed of a factory gauge's panel; the rest is as it was saved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    pub item: Option<String>,
    pub powered: bool,
    pub visible: Option<bool>,
    pub count: Option<i32>,
    /// When its bulb last flashed.
    pub flashed: Option<f32>,
    /// The panels and links joined to it, and the bend of each arrow.
    pub inputs: Vec<(PanelAt, i32)>,
}

impl Panel {
    /// How bright its bulb is: lit, or fading from a flash (`Chaser.EXP` at 0.175).
    pub fn glow(&self, lit: bool, tick: f32) -> f32 {
        match self.flashed {
            _ if lit => 1.0,
            Some(at) => (1.0f32 - 0.175).powf(tick - at),
            None => 0.0,
        }
    }
}

/// What a scene does to a line of a display board.
#[derive(Clone, Debug, PartialEq)]
pub enum BoardEdit {
    /// Its text, in parts: `lit` as written, `lang` a language key, `name` an item's name.
    Text(Vec<(String, String)>),
    Dye(String),
}

/// A block as it stands in one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown<'a> {
    pub pos: Pos,
    pub state: usize,
    pub rpm: f32,
    /// Degrees it has turned at `rpm`, and at earlier speeds.
    pub angle: f32,
    /// How its section has moved it: the shift of its centre, and degrees about x, then y, then z.
    pub pose: Option<(V3, V3)>,
    /// What a bearing's angle, a pulley's rope or a deployer's hand was moved to.
    pub animated: Option<f32>,
    /// How far down a press's head is, in blocks.
    pub press: Option<f32>,
    /// A funnel's last flap: ticks ago, and whether outward.
    pub flap: Option<(f32, bool)>,
    /// The breaking texture's stage.
    pub crack: Option<u8>,
    pub arm: Option<ArmPose<'a>>,
    pub tank: Option<Level>,
    pub crafter: Option<&'a CrafterView>,
    /// A factory gauge's changed panels, by slot.
    pub panels: BTreeMap<u8, Panel>,
    /// A display board's lines: when, which, and what was done to it.
    pub board: Vec<(f32, usize, &'a BoardEdit)>,
    /// When a press or mixer was last set to work.
    pub pressed: Option<f32>,
    /// What instructions set in its block entity's data, by key: when, and `[type, value]`.
    pub data: BTreeMap<&'a str, (f32, &'a Json)>,
}

/// A parrot, mob or cart.
#[derive(Clone, Debug)]
pub struct Creature<'a> {
    pub kind: &'a str,
    pub at: V3,
    pub yaw: f32,
    pub data: BTreeMap<&'a str, &'a Json>,
}

#[derive(Default)]
pub struct Frame<'a> {
    pub blocks: Vec<Shown<'a>>,
    pub captions: Vec<&'a Caption>,
    /// `showControls`: where its hint points.
    pub controls: Vec<V3>,
    pub lines: Vec<(V3, V3, Colour)>,
    pub items: Vec<(&'a str, V3)>,
    pub creatures: Vec<Creature<'a>>,
    /// What emits in this very tick.
    pub emitters: Vec<&'a Emitter>,
    /// The blocks broken in this very tick, by their state.
    pub broken: Vec<(Pos, usize)>,
    /// `indicateRedstone`, in this very tick.
    pub pulses: Vec<Pos>,
    /// Every block's state, those not shown too.
    pub states: BTreeMap<Pos, usize>,
    /// `rotateCameraY`, so far.
    pub yaw: f32,
}

/// A value on its way to another.
#[derive(Clone, Copy, Default)]
struct Glide {
    from: V3,
    to: V3,
    start: f32,
    ticks: f32,
}

impl Glide {
    fn at(self, tick: f32) -> V3 {
        let t = if self.ticks > 0.0 {
            ((tick - self.start) / self.ticks).clamp(0.0, 1.0)
        } else {
            1.0
        };
        std::array::from_fn(|i| self.from[i] + (self.to[i] - self.from[i]) * t)
    }

    /// A second move during a first adds to it: each ends where its own instruction says.
    fn add(&mut self, by: V3, tick: f32, ticks: f32) {
        let from = self.at(tick);
        *self = Glide {
            from,
            to: std::array::from_fn(|i| from[i] + by[i]),
            start: tick,
            ticks,
        };
    }
}

#[derive(Clone, Copy)]
struct Fade {
    start: f32,
    way: V3,
    incoming: bool,
}

impl Fade {
    /// Its shift, or `None` once it has gone.
    fn shift(self, tick: f32) -> Option<V3> {
        let t = ((tick - self.start) / FADE).clamp(0.0, 1.0);
        let by = match self.incoming {
            true => -0.5 * (1.0 - t).powi(2),
            false if t >= 1.0 => return None,
            false => 0.5 * t * t,
        };
        Some(self.way.map(|v| v * by))
    }
}

/// `WorldSectionElement`; number 0 is the scene's base.
#[derive(Default)]
struct Section {
    blocks: BTreeSet<Pos>,
    fades: BTreeMap<Pos, Fade>,
    offset: Glide,
    turn: Glide,
    pivot: Option<V3>,
    /// `stabilizeRotation`: its blocks keep their orientation and go where this point goes.
    anchor: Option<V3>,
}

impl Section {
    fn show(&mut self, pos: Pos, start: f32, way: Option<V3>) {
        self.blocks.insert(pos);
        match way {
            Some(way) => {
                let fade = Fade {
                    start,
                    way,
                    incoming: true,
                };
                self.fades.insert(pos, fade);
            }
            None => {
                self.fades.remove(&pos);
            }
        }
    }

    fn hide(&mut self, pos: Pos, start: f32, way: Option<V3>) {
        if !self.blocks.contains(&pos) {
            return;
        }
        match way {
            Some(way) => {
                let fade = Fade {
                    start,
                    way,
                    incoming: false,
                };
                self.fades.insert(pos, fade);
            }
            None => {
                self.fades.remove(&pos);
                self.blocks.remove(&pos);
            }
        }
    }
}

fn turn(a: f32, b: f32, degrees: f32) -> (f32, f32) {
    let (sin, cos) = degrees.to_radians().sin_cos();
    (a * cos - b * sin, a * sin + b * cos)
}

/// How far `point` goes when turned by `angles` about x, then y, then z through `pivot`, and moved.
fn displacement(point: V3, offset: V3, angles: V3, pivot: V3) -> V3 {
    let [mut x, mut y, mut z]: V3 = std::array::from_fn(|i| point[i] - pivot[i]);
    (y, z) = turn(y, z, angles[0]);
    (z, x) = turn(z, x, angles[1]);
    (x, y) = turn(x, y, angles[2]);
    let to = [x, y, z];
    std::array::from_fn(|i| to[i] + pivot[i] + offset[i] - point[i])
}

#[derive(Clone, Copy, Default)]
struct Spin {
    rpm: f32,
    angle: f32,
    since: f32,
}

impl Spin {
    fn at(self, tick: f32) -> f32 {
        self.angle + self.rpm * 0.3 * (tick - self.since)
    }
}

/// An item put on a belt or depot.
struct Carried<'a> {
    link: u32,
    item: &'a str,
    place: Place,
    stalled: bool,
}

enum Place {
    Rest(Pos),
    /// On the belt whose first segment is here, this far along it.
    Belt(Pos, f32),
}

struct Entity<'a> {
    kind: &'a str,
    from: V3,
    offset: Glide,
    yaw: f32,
    turn: Glide,
    data: BTreeMap<&'a str, &'a Json>,
}

struct Over<'a> {
    palette: &'a [PaletteState],
    /// Each block's states, from the tick each begins.
    states: BTreeMap<Pos, Vec<(f32, usize)>>,
    speeds: &'a BTreeMap<Pos, Vec<(f32, f32)>>,
}

fn latest<T: Copy>(log: &[(f32, T)], tick: f32) -> Option<T> {
    log.iter().rev().find(|l| l.0 <= tick).map(|l| l.1)
}

impl machines::Setting for Over<'_> {
    fn state(&self, pos: Pos, tick: f32) -> Option<&PaletteState> {
        self.palette.get(latest(self.states.get(&pos)?, tick)?)
    }

    fn rpm(&self, pos: Pos, tick: f32) -> f32 {
        self.speeds
            .get(&pos)
            .and_then(|log| latest(log, tick))
            .unwrap_or(0.0)
    }
}

/// Runs the scene's crafters through, and puts what they let go of among the events.
fn run_crafters(
    palette: &[PaletteState],
    blocks: &BTreeMap<Pos, usize>,
    speeds: &BTreeMap<Pos, Vec<(f32, f32)>>,
    events: &mut Vec<(f32, Event)>,
    thrown: &mut Vec<Thrown>,
    end: f32,
) -> BTreeMap<Pos, Vec<CrafterView>> {
    let mut states: BTreeMap<Pos, Vec<(f32, usize)>> =
        blocks.iter().map(|(p, s)| (*p, vec![(-1.0, *s)])).collect();
    let mut actions = Vec::new();
    for (at, event) in events.iter() {
        match event {
            Event::Block(positions, state) => {
                for p in positions {
                    states.entry(*p).or_default().push((*at, *state));
                }
            }
            Event::Craft(positions, craft) => actions.push((*at, positions.clone(), craft.clone())),
            Event::Data(positions, entries) => {
                let cover = entries.get("Cover").and_then(|v| v.at(1)?.bool());
                if let Some(on) = cover {
                    actions.push((*at, positions.clone(), Craft::Cover(on)));
                }
            }
            _ => {}
        }
    }
    if actions.is_empty() {
        return BTreeMap::new();
    }
    let over = Over {
        palette,
        states,
        speeds,
    };
    let ran = machines::crafters(&over, &actions, end);
    for (i, out) in ran.released.into_iter().enumerate() {
        let into = machines::Setting::state(&over, out.to, out.tick).map(|s| s.name.as_str());
        let event = match into {
            Some("create:depot" | "create:belt") => {
                Event::BeltPut(CRAFTED + i as u32, out.to, out.item)
            }
            Some(name) if out.to != out.from && name != "minecraft:air" => continue,
            _ => {
                thrown.push(Thrown {
                    item: out.item,
                    at: out.tick,
                    from: out.to.map(|v| v as f32 + 0.5),
                    motion: [0.0; 3],
                    until: f32::INFINITY,
                    link: CRAFTED + i as u32,
                });
                Event::Item(thrown.len() - 1)
            }
        };
        events.push((out.tick, event));
    }
    events.sort_by(|a, b| a.0.total_cmp(&b.0));
    ran.views
}

impl Scene {
    /// `entry`'s storyboard over its schematic.
    pub fn new(entry: &Entry, structure: Structure, values: Values<'_>) -> Scene {
        let mut palette = structure.palette;
        let blocks: BTreeMap<Pos, usize> =
            structure.blocks.iter().map(|b| (b.pos, b.state)).collect();
        let speeds: BTreeMap<Pos, f32> = structure
            .blocks
            .iter()
            .filter_map(|b| match b.nbt.as_ref()?.get("Speed")? {
                Nbt::Float(bits) => Some((b.pos, f32::from_bits(*bits))),
                _ => None,
            })
            .collect();
        let data: BTreeMap<Pos, Nbt> = structure
            .blocks
            .into_iter()
            .filter_map(|b| Some((b.pos, b.nbt?)))
            .collect();
        let mut builder = Builder {
            palette: &mut palette,
            original: &blocks,
            data: &data,
            current: blocks.clone(),
            values,
            events: Vec::new(),
            captions: Vec::new(),
            thrown: Vec::new(),
            marks: vec![0.0],
            ended: Vec::new(),
            unplayed: 0,
        };
        // The rows are in the storyboard's own order; what a tick changes builds on it.
        let mut rows: Vec<&Json> = entry.ops.iter().collect();
        rows.sort_by(|a, b| tick_of(a).total_cmp(&tick_of(b)));
        for row in rows {
            if builder.read(row).is_none() {
                builder.unplayed += 1;
            }
        }
        let Builder {
            mut events,
            captions,
            mut thrown,
            mut marks,
            ended,
            unplayed,
            ..
        } = builder;
        marks.sort_by(f32::total_cmp);
        marks.dedup();
        let mut speed_log: BTreeMap<Pos, Vec<(f32, f32)>> =
            speeds.iter().map(|(p, s)| (*p, vec![(-1.0, *s)])).collect();
        for (at, event) in &events {
            if let Event::Speed(positions, factor, base) = event {
                for p in positions {
                    let log = speed_log.entry(*p).or_default();
                    let was = log.last().map_or(0.0, |l| l.1);
                    log.push((*at, was * factor + base));
                }
            }
        }
        let tanks = data
            .iter()
            .filter_map(|(p, nbt)| {
                let name = &palette.get(*blocks.get(p)?)?.name;
                Some((*p, Level::saved(name, nbt)?))
            })
            .collect();
        let end = entry.duration;
        let crafters = run_crafters(&palette, &blocks, &speed_log, &mut events, &mut thrown, end);
        for item in &mut thrown {
            let end = ended
                .iter()
                .find(|(at, link)| *at > item.at && (*link == 0 || *link == item.link));
            if let Some(&(at, _)) = end {
                item.until = item.until.min(at);
            }
        }
        let mut reading: Vec<(f32, f32)> = Vec::new();
        for c in &captions {
            let end = c.at + c.duration;
            match reading.last_mut() {
                Some((_, last)) if c.at <= *last => *last = last.max(end),
                _ => reading.push((c.at, end)),
            }
        }
        let duration = captions
            .iter()
            .map(|c| c.at + c.duration.min(CAPTION_TAIL))
            .fold(entry.duration.max(1.0), f32::max);
        let [x, z, plate] = entry.bounds.map(|v| v as f32);
        let size = structure.size.map(|v| v as f32);
        Scene {
            palette,
            blocks,
            data,
            tanks,
            crafters,
            speeds,
            speed_log,
            events,
            captions,
            thrown,
            marks,
            reading,
            duration,
            center: [x + plate * 0.5, 1.0 - entry.offset, z + plate * 0.5],
            extent: size.into_iter().fold(plate.max(1.0), f32::max),
            scale: entry.scale,
            unplayed,
        }
    }

    pub fn palette(&self) -> &[PaletteState] {
        &self.palette
    }

    pub fn captions(&self) -> &[Caption] {
        &self.captions
    }

    /// What the schematic saved in the block entity at `pos`.
    pub fn saved(&self, pos: Pos) -> Option<&Nbt> {
        self.data.get(&pos)
    }

    /// The keyframes (`addKeyframe`), the scene's start first.
    pub fn marks(&self) -> &[f32] {
        &self.marks
    }

    /// Where comfy reading gets to from `tick` in `elapsed` ticks: captions take three times as
    /// long.
    pub fn comfy(&self, mut tick: f32, mut elapsed: f32) -> f32 {
        for &(start, end) in &self.reading {
            if tick >= end {
                continue;
            }
            let gap = (start - tick).max(0.0);
            if elapsed <= gap {
                break;
            }
            tick += gap;
            elapsed -= gap;
            let slow = (end - tick) * 3.0;
            if elapsed <= slow {
                return tick + elapsed / 3.0;
            }
            tick = end;
            elapsed -= slow;
        }
        tick + elapsed
    }

    fn speed_at(&self, pos: Pos, tick: f32) -> f32 {
        self.speed_log
            .get(&pos)
            .and_then(|log| log.iter().rev().find(|l| l.0 <= tick))
            .map_or(0.0, |l| l.1)
    }

    /// The scene at `tick`.
    pub fn frame(&self, tick: f32) -> Frame<'_> {
        let mut frame = Frame::default();
        let mut states: BTreeMap<Pos, usize> = self.blocks.clone();
        let mut spins: BTreeMap<Pos, Spin> = self
            .speeds
            .iter()
            .map(|(p, rpm)| {
                let spin = Spin {
                    rpm: *rpm,
                    ..Spin::default()
                };
                (*p, spin)
            })
            .collect();
        let mut sections: BTreeMap<u32, Section> = BTreeMap::new();
        let mut data: BTreeMap<Pos, BTreeMap<&str, (f32, &Json)>> = BTreeMap::new();
        let mut presses: BTreeMap<Pos, (f32, press::Mode)> = BTreeMap::new();
        let mut moved: BTreeMap<Pos, Vec<(f32, f32, f32)>> = BTreeMap::new();
        let mut flaps: BTreeMap<Pos, (f32, bool)> = BTreeMap::new();
        let mut arms: BTreeMap<Pos, ArmRun<'_>> = BTreeMap::new();
        let mut tanks = self.tanks.clone();
        let mut panels: BTreeMap<PanelAt, Panel> = BTreeMap::new();
        let mut boards: BTreeMap<Pos, Vec<(f32, usize, &BoardEdit)>> = BTreeMap::new();
        let mut cracks: BTreeMap<Pos, u8> = BTreeMap::new();
        let mut entities: BTreeMap<u32, Entity<'_>> = BTreeMap::new();
        let mut renamed: BTreeMap<usize, &str> = BTreeMap::new();
        let mut pushed: BTreeMap<u32, (f32, V3)> = BTreeMap::new();
        let mut thrown: Vec<usize> = Vec::new();

        for (at, event) in &self.events {
            let at = *at;
            if at > tick {
                break;
            }
            let age = tick - at;
            match event {
                Event::Show(id, positions, way) => {
                    let section = sections.entry(*id).or_default();
                    for p in positions {
                        section.show(*p, at, *way);
                    }
                }
                Event::Hide(id, positions, way) => {
                    if let Some(section) = sections.get_mut(id) {
                        let all: Vec<Pos> = match positions {
                            Some(p) => p.clone(),
                            None => section.blocks.iter().copied().collect(),
                        };
                        for p in all {
                            section.hide(p, at, *way);
                        }
                    }
                }
                Event::Block(positions, state) => {
                    states.extend(positions.iter().map(|p| (*p, *state)));
                }
                Event::Speed(positions, factor, base) => {
                    for p in positions {
                        let spin = spins.entry(*p).or_default();
                        *spin = Spin {
                            angle: spin.at(at),
                            rpm: spin.rpm * factor + base,
                            since: at,
                        };
                    }
                }
                Event::Move(id, by, ticks) => {
                    sections.entry(*id).or_default().offset.add(*by, at, *ticks);
                }
                Event::Rotate(id, by, ticks) => {
                    sections.entry(*id).or_default().turn.add(*by, at, *ticks);
                }
                Event::Pivot(id, p) => sections.entry(*id).or_default().pivot = Some(*p),
                Event::Stabilize(id, p) => sections.entry(*id).or_default().anchor = Some(*p),
                Event::Yaw(by) => frame.yaw += by * (age / 20.0).clamp(0.0, 1.0),
                Event::Caption(i) => {
                    let caption = &self.captions[*i];
                    if age <= caption.duration {
                        frame.captions.push(caption);
                    }
                }
                Event::Control(p, ticks) if age <= *ticks => frame.controls.push(*p),
                Event::Line(a, b, colour, ticks) if age <= *ticks => {
                    frame.lines.push((*a, *b, *colour));
                }
                Event::Outline(min, max, colour, ticks) if age <= *ticks => {
                    frame
                        .lines
                        .extend(edges(*min, *max).map(|(a, b)| (a, b, *colour)));
                }
                Event::Control(..) | Event::Line(..) | Event::Outline(..) => {}
                Event::Item(i) => thrown.push(*i),
                Event::ItemSet(item) => {
                    for &i in &thrown {
                        renamed.insert(i, item);
                    }
                }
                Event::ItemMotion(link, motion) => {
                    pushed.insert(*link, (at, *motion));
                }
                Event::Data(positions, entries) => {
                    for p in positions {
                        let own = data.entry(*p).or_default();
                        own.extend(entries.iter().map(|(k, v)| (k.as_str(), (at, v))));
                    }
                }
                Event::Press(positions, mode) => {
                    presses.extend(positions.iter().map(|p| (*p, (at, *mode))));
                }
                Event::Animate(p, by, ticks) => {
                    moved.entry(*p).or_default().push((at, *by, *ticks));
                }
                Event::Flap(p, outward) => {
                    flaps.insert(*p, (age, *outward));
                }
                Event::Arm(p, order, to) => arms.entry(*p).or_default().order(order, *to, at),
                Event::Pour(positions, pour) => {
                    for p in positions {
                        if let Some(level) = tanks.get_mut(p) {
                            level.pour(pour);
                        }
                    }
                }
                Event::Panel(of, edit) => {
                    if *edit == PanelEdit::Clear {
                        for p in panels.values_mut() {
                            p.inputs.retain(|(from, _)| from != of);
                        }
                    }
                    let panel = panels.entry(*of).or_default();
                    match edit {
                        PanelEdit::Item(item) => panel.item = Some(item.clone()),
                        PanelEdit::Powered(on) => panel.powered = *on,
                        PanelEdit::Visible(on) => panel.visible = Some(*on),
                        PanelEdit::Count(count) => panel.count = Some(*count),
                        PanelEdit::Flash => panel.flashed = Some(at),
                        PanelEdit::Clear => panel.inputs.clear(),
                        PanelEdit::Join(from) => panel.inputs.push((*from, -1)),
                        PanelEdit::Bend(from, bend) => {
                            for input in panel.inputs.iter_mut().filter(|i| i.0 == *from) {
                                input.1 = *bend;
                            }
                        }
                    }
                }
                Event::Board(positions, line, edit) => {
                    for p in positions {
                        boards.entry(*p).or_default().push((at, *line, edit));
                    }
                }
                // Run through by the builder.
                Event::Craft(..) => {}
                Event::Destroy(p) => {
                    if age.floor() < 1.0
                        && let Some(&state) = states.get(p)
                    {
                        frame.broken.push((*p, state));
                    }
                }
                Event::Pulse(positions) => {
                    if age.floor() < 1.0 {
                        frame.pulses.extend(positions);
                    }
                }
                Event::Crack(p, Some(stage)) => {
                    cracks.insert(*p, *stage);
                }
                Event::Crack(p, None) => {
                    cracks.remove(p);
                }
                Event::Particles(e) => {
                    if age.floor() < e.ticks {
                        frame.emitters.push(e);
                    }
                }
                // Replayed tick by tick below.
                Event::BeltPut(..)
                | Event::BeltRemove(_)
                | Event::BeltStall(..)
                | Event::BeltChange(..) => {}
                Event::Parrot(link, p) => {
                    let parrot = Entity {
                        kind: "minecraft:parrot",
                        from: *p,
                        offset: Glide::default(),
                        yaw: 180.0,
                        turn: Glide::default(),
                        data: BTreeMap::new(),
                    };
                    entities.insert(*link, parrot);
                }
                Event::Mob(link, p, kind, yaw, entries) => {
                    let mob = Entity {
                        kind,
                        from: *p,
                        offset: Glide::default(),
                        yaw: *yaw,
                        turn: Glide::default(),
                        data: entries.iter().map(|(k, v)| (k.as_str(), v)).collect(),
                    };
                    entities.insert(*link, mob);
                }
                Event::MobData(link, key, value) => {
                    if let Some(e) = entities.get_mut(link) {
                        e.data.insert(key, value);
                    }
                }
                Event::EntityMove(link, by, ticks) => {
                    if let Some(e) = entities.get_mut(link) {
                        e.offset.add(*by, at, *ticks);
                    }
                }
                Event::EntityTurn(link, by, ticks) => {
                    if let Some(e) = entities.get_mut(link) {
                        e.turn.add(*by, at, *ticks);
                    }
                }
                Event::EntityHide(link) => {
                    entities.remove(link);
                }
            }
        }

        for i in thrown {
            let item = &self.thrown[i];
            if tick < item.until {
                let mut at = fall(item.from, item.motion, tick - item.at);
                if let Some(&(when, motion)) = pushed.get(&item.link)
                    && when >= item.at
                {
                    at = fall(
                        fall(item.from, item.motion, when - item.at),
                        motion,
                        tick - when,
                    );
                }
                let name = renamed.get(&i).copied().unwrap_or(&item.item);
                frame.items.push((name, at));
            }
        }
        self.carried(tick, &mut frame.items);
        frame.creatures = entities
            .into_values()
            .map(|e| {
                let offset = e.offset.at(tick);
                Creature {
                    kind: e.kind,
                    at: std::array::from_fn(|i| e.from[i] + offset[i]),
                    yaw: e.yaw + e.turn.at(tick)[1],
                    data: e.data,
                }
            })
            .collect();

        for section in sections.values() {
            let offset = section.offset.at(tick);
            let angles = section.turn.at(tick);
            let pivot = section.pivot.unwrap_or(self.center);
            for &pos in &section.blocks {
                let Some(&state) = states.get(&pos) else {
                    continue;
                };
                let mut shift = offset;
                if let Some(fade) = section.fades.get(&pos) {
                    let Some(by) = fade.shift(tick) else {
                        continue;
                    };
                    shift = std::array::from_fn(|i| shift[i] + by[i]);
                }
                let still = shift == [0.0; 3] && angles == [0.0; 3];
                let pose = (!still).then(|| match section.anchor {
                    Some(anchor) => (displacement(anchor, shift, angles, pivot), [0.0; 3]),
                    None => {
                        let centre = pos.map(|v| v as f32 + 0.5);
                        (displacement(centre, shift, angles, pivot), angles)
                    }
                });
                let spin = spins.get(&pos).copied().unwrap_or_default();
                frame.blocks.push(Shown {
                    pos,
                    state,
                    rpm: spin.rpm,
                    angle: spin.at(tick),
                    pose,
                    animated: moved.get(&pos).map(|m| animated(m, tick)),
                    press: presses
                        .get(&pos)
                        .map(|(at, mode)| head(*mode, spin.rpm, tick - at)),
                    panels: panels
                        .range((pos, 0)..=(pos, u8::MAX))
                        .map(|((_, slot), p)| (*slot, p.clone()))
                        .collect(),
                    board: boards.remove(&pos).unwrap_or_default(),
                    pressed: presses.get(&pos).map(|(at, _)| *at),
                    flap: flaps.get(&pos).copied(),
                    crack: cracks.get(&pos).copied(),
                    arm: self.is(state, ARM).then(|| {
                        arms.get(&pos)
                            .copied()
                            .unwrap_or_default()
                            .pose(spin.rpm, tick)
                    }),
                    tank: tanks.remove(&pos),
                    crafter: self.crafter(pos, tick),
                    data: data.remove(&pos).unwrap_or_default(),
                });
            }
        }
        frame.states = states;
        frame
    }

    fn is(&self, state: usize, name: &str) -> bool {
        self.palette.get(state).is_some_and(|s| s.name == name)
    }

    fn crafter(&self, pos: Pos, tick: f32) -> Option<&CrafterView> {
        let views = self.crafters.get(&pos)?;
        views.iter().rev().find(|v| v.from <= tick)
    }

    fn segment(&self, pos: Pos) -> Option<Segment> {
        let state = self.palette.get(*self.blocks.get(&pos)?)?;
        if state.name != "create:belt" {
            return None;
        }
        Segment::read(
            state
                .properties
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str())),
        )
    }

    /// The items `createItemOnBelt` and its relatives put on belts and depots, at `tick`: a belt
    /// carries them at its speed and holds them at its end.
    fn carried<'a>(&'a self, tick: f32, out: &mut Vec<(&'a str, V3)>) {
        let mut items: Vec<Carried<'a>> = Vec::new();
        let mut now = 0.0_f32;
        let actions = self.events.iter().filter(|(at, e)| {
            *at <= tick
                && matches!(
                    e,
                    Event::BeltPut(..)
                        | Event::BeltRemove(_)
                        | Event::BeltStall(..)
                        | Event::BeltChange(..)
                )
        });
        for (at, event) in actions {
            self.carry(&mut items, now, *at);
            now = *at;
            match event {
                Event::BeltPut(link, pos, item) => {
                    let place = belt::controller_of(*pos, |p| self.segment(p)).map_or(
                        Place::Rest(*pos),
                        |start| {
                            let along = belt::chain(start, |p| self.segment(p))
                                .iter()
                                .position(|p| p == pos)
                                .unwrap_or(0);
                            Place::Belt(start, along as f32 + 0.5)
                        },
                    );
                    items.push(Carried {
                        link: *link,
                        item,
                        place,
                        stalled: false,
                    });
                }
                Event::BeltRemove(pos) => items.retain(|i| match i.place {
                    Place::Rest(p) => p != *pos,
                    Place::Belt(start, along) => {
                        let chain = belt::chain(start, |p| self.segment(p));
                        chain.get(along as usize) != Some(pos)
                    }
                }),
                Event::BeltStall(link, stalled) => {
                    for i in items.iter_mut().filter(|i| i.link == *link) {
                        i.stalled = *stalled;
                    }
                }
                Event::BeltChange(link, item) => {
                    for i in items.iter_mut().filter(|i| i.link == *link) {
                        i.item = item;
                    }
                }
                _ => {}
            }
        }
        self.carry(&mut items, now, tick);
        for i in items {
            let at = match i.place {
                Place::Rest(p) => [
                    p[0] as f32 + 0.5,
                    p[1] as f32 + 15.0 / 16.0,
                    p[2] as f32 + 0.5,
                ],
                Place::Belt(start, along) => {
                    let Some(c) = self.segment(start) else {
                        continue;
                    };
                    let length = belt::chain(start, |p| self.segment(p)).len() as i32;
                    let [x, y, z] = belt::vector_for_offset(start, &c, length, along);
                    [x as f32, y as f32 + 5.0 / 16.0, z as f32]
                }
            };
            out.push((i.item, at));
        }
    }

    /// Moves what belts carry on from tick `from` to `to`.
    fn carry(&self, items: &mut [Carried<'_>], from: f32, to: f32) {
        for i in items.iter_mut().filter(|i| !i.stalled) {
            let Place::Belt(start, along) = &mut i.place else {
                continue;
            };
            let Some(c) = self.segment(*start) else {
                continue;
            };
            let length = belt::chain(*start, |p| self.segment(p)).len() as f32;
            let mut at = from;
            while at < to {
                let step = (to - at).min(1.0);
                let speed = belt::direction_aware_speed(self.speed_at(*start, at), c.facing);
                *along = (*along + speed * step).clamp(0.0, length - 1.0 / 16.0);
                at += step;
            }
        }
    }
}

/// `AnimateBlockEntityInstruction`s on one block, `(start, by, ticks)`: where they have taken its
/// number.
fn animated(steps: &[(f32, f32, f32)], tick: f32) -> f32 {
    steps
        .iter()
        .map(|(at, by, ticks)| match *ticks > 0.0 {
            true => by * ((tick - at) / ticks).clamp(0.0, 1.0),
            false => *by,
        })
        .sum()
}

/// How far down a press's head is `age` ticks into a stroke.
fn head(mode: press::Mode, rpm: f32, age: f32) -> f32 {
    let step = press::tick_speed(rpm) as f32;
    let half = (press::CYCLE / 2) as f32;
    let mut ticks = step * age;
    // The head stops at the bottom for what it presses.
    if step > 0.0 {
        let down = (half / step).ceil();
        if age >= down {
            ticks = half + step * (age - down);
        } else {
            ticks = ticks.min(half);
        }
    }
    if ticks >= press::CYCLE as f32 {
        return 0.0;
    }
    press::head_offset(ticks) * mode.head_offset()
}

/// An item entity's fall, `age` ticks after it was thrown (`ItemEntity.tick`: gravity, then drag).
fn fall(from: V3, motion: V3, age: f32) -> V3 {
    let (mut at, mut v) = (from, motion);
    let mut left = age.max(0.0);
    while left > 0.0 {
        let step = left.min(1.0);
        v[1] -= GRAVITY;
        for i in 0..3 {
            at[i] += v[i] * step;
            v[i] *= DRAG;
        }
        // The scene's base plate is the floor.
        if at[1] < 1.0 && from[1] >= 1.0 {
            at[1] = 1.0;
            v = [0.0; 3];
        }
        left -= step;
    }
    at
}

/// The twelve edges of a box.
fn edges(min: V3, max: V3) -> impl Iterator<Item = (V3, V3)> {
    (0..8usize).flat_map(move |corner| {
        (0..3usize)
            .filter(move |axis| corner & (1 << axis) == 0)
            .map(move |axis| {
                let a: V3 = std::array::from_fn(|i| {
                    if corner & (1 << i) == 0 {
                        min[i]
                    } else {
                        max[i]
                    }
                });
                let mut b = a;
                b[axis] = max[axis];
                (a, b)
            })
    })
}

fn tick_of(row: &Json) -> f32 {
    row.at(0).and_then(Json::number).unwrap_or(0.0)
}

/// Reads a storyboard's rows, `[tick, instruction, ...]`.
struct Builder<'a> {
    palette: &'a mut Vec<PaletteState>,
    original: &'a BTreeMap<Pos, usize>,
    data: &'a BTreeMap<Pos, Nbt>,
    /// The blocks as the rows read so far leave them.
    current: BTreeMap<Pos, usize>,
    values: Values<'a>,
    events: Vec<(f32, Event)>,
    captions: Vec<Caption>,
    thrown: Vec<Thrown>,
    marks: Vec<f32>,
    /// When items were discarded: each its link, 0 for all.
    ended: Vec<(f32, u32)>,
    unplayed: usize,
}

impl Builder<'_> {
    fn state(&mut self, state: PaletteState) -> usize {
        match self.palette.iter().position(|p| *p == state) {
            Some(i) => i,
            None => {
                self.palette.push(state);
                self.palette.len() - 1
            }
        }
    }

    /// Changes each block at `positions` as `change` says.
    fn change(
        &mut self,
        tick: f32,
        positions: &[Pos],
        change: impl Fn(&PaletteState, Values<'_>) -> Option<PaletteState>,
    ) {
        let mut groups: BTreeMap<usize, Vec<Pos>> = BTreeMap::new();
        for p in positions {
            let Some(old) = self.current.get(p).and_then(|s| self.palette.get(*s)) else {
                continue;
            };
            if let Some(new) = change(old, self.values) {
                let new = self.state(new);
                self.current.insert(*p, new);
                groups.entry(new).or_default().push(*p);
            }
        }
        for (state, positions) in groups {
            self.events.push((tick, Event::Block(positions, state)));
        }
    }

    /// `None` for an instruction that isn't played.
    fn read(&mut self, row: &Json) -> Option<()> {
        let tick = row.at(0)?.number()?;
        let op = row.at(1)?.text()?;
        let arg = |i: usize| row.at(i + 2);
        let link = |i: usize| arg(i)?.int().map(|v| v as u32);
        let positions = |i: usize| arg(i)?.positions();
        let vec = |i: usize| arg(i)?.vec3();
        let number = |i: usize| arg(i)?.number();
        let text = |i: usize| arg(i)?.text().map(str::to_owned);
        let colour = |i: usize| arg(i)?.text().map(Colour::read);
        let event = match op {
            "show" => Event::Show(link(0)?, positions(1)?, vec(2)),
            "hide" => Event::Hide(0, Some(positions(0)?), vec(1)),
            "hide_section" => Event::Hide(link(0)?, None, vec(1)),
            "block" => {
                let properties = arg(2)?.object()?.iter();
                let state = PaletteState {
                    name: text(1)?,
                    properties: properties
                        .map(|(k, v)| Some((k.clone(), v.text()?.to_owned())))
                        .collect::<Option<_>>()?,
                };
                let state = self.state(state);
                let positions = positions(0)?;
                self.current.extend(positions.iter().map(|p| (*p, state)));
                Event::Block(positions, state)
            }
            "restore" => {
                for p in positions(0)? {
                    if let Some(&state) = self.original.get(&p) {
                        self.current.insert(p, state);
                        self.events.push((tick, Event::Block(vec![p], state)));
                    }
                }
                return Some(());
            }
            "properties" => {
                let edits = arg(1)?.object()?;
                self.change(tick, &positions(0)?, |old, values| {
                    Some(with_properties(old, edits, values))
                });
                return Some(());
            }
            "update" => {
                let (name, edits) = (text(1), arg(2)?.object()?);
                self.change(tick, &positions(0)?, |old, _| {
                    Some(updated(old, name.as_deref(), edits))
                });
                return Some(());
            }
            "toggle" => {
                self.change(tick, &positions(0)?, |old, _| toggled(old));
                return Some(());
            }
            "speed" => Event::Speed(positions(0)?, 0.0, number(1)?),
            "multiply_speed" => Event::Speed(positions(0)?, number(1)?, 0.0),
            "affine_speed" => Event::Speed(positions(0)?, number(1)?, number(2)?),
            "move" => Event::Move(link(0)?, vec(1)?, number(2)?),
            "rotate" => Event::Rotate(link(0)?, vec(1)?, number(2)?),
            "pivot" => Event::Pivot(link(0)?, vec(1)?),
            "stabilize" => Event::Stabilize(link(0)?, vec(1)?),
            "yaw" => Event::Yaw(number(0)?),
            "caption" => {
                let style = |key: &str| arg(2)?.get(key);
                self.captions.push(Caption {
                    key: text(0)?,
                    at: tick,
                    duration: number(1)?,
                    target: style("target").and_then(Json::vec3),
                    near: style("near").and_then(Json::bool) == Some(true),
                    y: style("y").and_then(Json::number),
                    colour: style("color")
                        .and_then(Json::text)
                        .map_or(Colour::White, Colour::read),
                });
                Event::Caption(self.captions.len() - 1)
            }
            "control" => Event::Control(vec(0)?, number(1)?),
            "line" => Event::Line(vec(0)?, vec(1)?, colour(2)?, number(3)?),
            "outline" => Event::Outline(vec(0)?, vec(1)?, colour(2)?, number(3)?),
            "item" => {
                self.thrown.push(Thrown {
                    item: text(0)?,
                    at: tick,
                    from: vec(1)?,
                    motion: vec(2)?,
                    until: tick + number(3)?,
                    link: link(4).unwrap_or(0),
                });
                Event::Item(self.thrown.len() - 1)
            }
            "item_end" => {
                self.ended.push((tick, link(0)?));
                return Some(());
            }
            "item_motion" => Event::ItemMotion(link(0)?, vec(1)?),
            "item_set" => Event::ItemSet(text(0)?),
            "nbt" => Event::Data(positions(0)?, arg(1)?.object()?.clone()),
            "press" => Event::Press(
                positions(0)?,
                match arg(1)?.text()? {
                    "belt" => press::Mode::Belt,
                    "basin" => press::Mode::Basin,
                    _ => press::Mode::World,
                },
            ),
            "animate" => Event::Animate(arg(1)?.pos()?, number(2)?, number(3)?),
            "flap" => Event::Flap(arg(0)?.pos()?, arg(1)?.bool()?),
            "arm" => {
                let (pos, order) = (
                    arg(0)?.pos()?,
                    ArmOrder {
                        phase: text(1)?,
                        item: text(2),
                        index: number(3)? as i32,
                    },
                );
                let state = |p: Pos| self.palette.get(*self.current.get(&p)?);
                let ceiling = state(pos)
                    .and_then(|s| s.properties.get("ceiling"))
                    .is_some_and(|v| v == "true");
                let to = machines::arm_target(pos, ceiling, self.data.get(&pos), &order, state);
                Event::Arm(pos, order, to)
            }
            "fluid" => Event::Pour(
                positions(0)?,
                Pour {
                    mode: text(1)?,
                    fluid: text(2)?,
                    amount: number(3)? as i32,
                },
            ),
            // The crafters' own tubes between their backs are not drawn.
            "crafter" => Event::Craft(
                positions(1)?,
                Craft::read(arg(0)?.text()?, arg(2)?.text()?, number(3)? as i32)?,
            ),
            "board" => Event::Board(
                positions(1)?,
                usize::try_from(arg(2)?.int()?).ok()?,
                match arg(0)?.text()? {
                    "dye" => BoardEdit::Dye(text(3)?),
                    _ => {
                        let parts = arg(3)?.list()?.iter();
                        let part = |p: &Json| {
                            Some((p.at(0)?.text()?.to_owned(), p.at(1)?.text()?.to_owned()))
                        };
                        BoardEdit::Text(parts.map(part).collect::<Option<_>>()?)
                    }
                },
            ),
            "destroy" => Event::Destroy(arg(0)?.pos()?),
            "pulse" => Event::Pulse(positions(0)?),
            "panel" => {
                let slot = |i| u8::try_from(arg(i)?.int()?).ok();
                let edit = match arg(0)?.text()? {
                    "item" => PanelEdit::Item(text(3)?),
                    "powered" => PanelEdit::Powered(arg(3)?.bool()?),
                    "visible" => PanelEdit::Visible(arg(3)?.bool()?),
                    "count" => PanelEdit::Count(arg(3)?.int()?),
                    "flash" => PanelEdit::Flash,
                    "clear" => PanelEdit::Clear,
                    "join" => PanelEdit::Join((arg(3)?.pos()?, slot(4)?)),
                    "bend" => PanelEdit::Bend((arg(3)?.pos()?, slot(4)?), arg(5)?.int()?),
                    _ => return None,
                };
                Event::Panel((arg(1)?.pos()?, slot(2)?), edit)
            }
            "crack" => Event::Crack(arg(0)?.pos()?, u8::try_from(arg(1)?.int()?).ok()),
            "particles" => Event::Particles(Emitter {
                kind: text(0)?,
                at: vec(1)?,
                motion: vec(2)?,
                within: arg(3)?.bool()?,
                per_tick: number(4)?,
                ticks: number(5)?,
                jitter: number(6).unwrap_or(0.0),
            }),
            "belt_put" => Event::BeltPut(link(0)?, arg(1)?.pos()?, text(2)?),
            "belt_remove" => Event::BeltRemove(arg(0)?.pos()?),
            "belt_stall" => Event::BeltStall(link(0)?, arg(1)?.bool()?),
            "belt_change" => Event::BeltChange(link(0)?, text(1)?),
            "birb" => Event::Parrot(link(0)?, vec(1)?),
            "mob" => Event::Mob(
                link(0)?,
                vec(2)?,
                text(1)?,
                number(3)?,
                arg(4)?.object()?.clone(),
            ),
            "mob_data" => Event::MobData(link(0)?, text(1)?, arg(2)?.clone()),
            "entity_move" => Event::EntityMove(link(0)?, vec(1)?, number(2)?),
            "entity_turn" => Event::EntityTurn(link(0)?, vec(1)?, number(2)?),
            "entity_hide" => Event::EntityHide(link(0)?),
            "marker" => {
                self.marks.push(tick);
                return Some(());
            }
            _ => return None,
        };
        self.events.push((tick, event));
        Some(())
    }
}

/// `modifyBlock` with set properties; a null cycles its property (`cycleBlockProperty`).
fn with_properties(
    old: &PaletteState,
    edits: &BTreeMap<String, Json>,
    values: Values<'_>,
) -> PaletteState {
    let mut new = old.clone();
    for (key, value) in edits {
        let value = match value.text() {
            Some(v) => v.to_owned(),
            None => {
                let all = values(&old.name, key);
                // A property the schematic leaves out is at its first value.
                let now = old
                    .properties
                    .get(key)
                    .and_then(|v| all.iter().position(|a| a == v));
                match all.get((now.unwrap_or(0) + 1) % all.len().max(1)) {
                    Some(v) => v.clone(),
                    None => continue,
                }
            }
        };
        new.properties.insert(key.clone(), value);
    }
    new
}

/// `modifyBlock` building on the old state: `{"from": property}`, turned round or added to.
fn updated(old: &PaletteState, name: Option<&str>, edits: &BTreeMap<String, Json>) -> PaletteState {
    let mut new = match name {
        Some(name) if name != old.name => PaletteState {
            name: name.to_owned(),
            properties: BTreeMap::new(),
        },
        _ => old.clone(),
    };
    for (key, edit) in edits {
        let value = match edit.get("from").and_then(Json::text) {
            None => edit.text().map(str::to_owned),
            Some(from) => old.properties.get(from).map(|v| {
                if edit.get("opposite").and_then(Json::bool) == Some(true) {
                    opposite(v).to_owned()
                } else if let Some(by) = edit.get("add").and_then(Json::int)
                    && let Ok(n) = v.parse::<i32>()
                {
                    (n + by).to_string()
                } else {
                    v.clone()
                }
            }),
        };
        if let Some(value) = value {
            new.properties.insert(key.clone(), value);
        }
    }
    new
}

fn opposite(way: &str) -> &str {
    match way {
        "north" => "south",
        "south" => "north",
        "east" => "west",
        "west" => "east",
        "up" => "down",
        "down" => "up",
        other => other,
    }
}

/// `toggleRedstonePower`.
fn toggled(old: &PaletteState) -> Option<PaletteState> {
    let mut new = old.clone();
    let mut changed = false;
    for (key, value) in &mut new.properties {
        let flip = match key.as_str() {
            "power" if value == "0" => "15",
            "power" => "0",
            "powered" => flip(value),
            "lit" if old.name.contains("redstone_torch") => flip(value),
            _ => continue,
        };
        *value = flip.to_owned();
        changed = true;
    }
    changed.then_some(new)
}

fn flip(value: &str) -> &'static str {
    if value == "true" { "false" } else { "true" }
}

#[cfg(test)]
mod tests {
    use super::super::catalog::Catalog;
    use super::*;
    use crate::schematic::BlockInfo;

    fn state(name: &str, properties: &[(&str, &str)]) -> PaletteState {
        PaletteState {
            name: name.to_owned(),
            properties: properties
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    fn scene(palette: Vec<PaletteState>, blocks: &[(Pos, usize)], ops: &str) -> Scene {
        let entry = Entry {
            path: String::new(),
            key: String::new(),
            items: Vec::new(),
            tags: Vec::new(),
            bounds: [0, 0, 5],
            scale: 1.0,
            offset: 0.0,
            duration: 100.0,
            ops: Json::parse(ops).unwrap().list().unwrap().to_vec(),
        };
        let structure = Structure {
            size: [5, 2, 5],
            palette,
            blocks: blocks
                .iter()
                .map(|&(pos, state)| BlockInfo {
                    pos,
                    state,
                    nbt: None,
                })
                .collect(),
            ..Structure::default()
        };
        Scene::new(&entry, structure, &|_, _| {
            vec!["a".into(), "b".into(), "c".into()]
        })
    }

    fn lever() -> Vec<PaletteState> {
        vec![state(
            "minecraft:lever",
            &[("powered", "false"), ("kind", "c")],
        )]
    }

    #[test]
    fn a_block_slides_in_and_out() {
        let s = scene(
            lever(),
            &[([1, 1, 1], 0)],
            r#"[[10,"show",0,[[1,1,1]],[0,-1,0]],[50,"hide",[[1,1,1]],[0,1,0]]]"#,
        );
        assert!(s.frame(9.0).blocks.is_empty());
        assert_eq!(s.frame(10.0).blocks[0].pose.unwrap().0, [0.0, 0.5, 0.0]);
        assert_eq!(s.frame(25.0).blocks[0].pose, None);
        assert!(s.frame(60.0).blocks[0].pose.unwrap().0[1] > 0.0);
        assert!(s.frame(65.0).blocks.is_empty());
    }

    #[test]
    fn states_change_build_on_each_other_and_come_back() {
        let s = scene(
            lever(),
            &[([1, 1, 1], 0)],
            r#"[[0,"show",0,[[1,1,1]],null],[5,"toggle",[[1,1,1]]],[6,"properties",[[1,1,1]],{"kind":null}],
                [7,"toggle",[[1,1,1]]],[8,"restore",[[1,1,1]]]]"#,
        );
        let at = |t| {
            let p = &s.palette()[s.frame(t).blocks[0].state].properties;
            (p["powered"].clone(), p["kind"].clone())
        };
        assert_eq!(at(4.0), ("false".into(), "c".into()));
        assert_eq!(at(5.0), ("true".into(), "c".into()));
        assert_eq!(at(6.0), ("true".into(), "a".into()));
        assert_eq!(at(7.0), ("false".into(), "a".into()));
        assert_eq!(at(8.0), ("false".into(), "c".into()));
        assert_eq!(at(5.0), ("true".into(), "c".into()));
    }

    #[test]
    fn the_angle_carries_over_a_change_of_speed() {
        let s = scene(
            lever(),
            &[([1, 1, 1], 0)],
            r#"[[0,"show",0,[[1,1,1]],null],[0,"speed",[[1,1,1]],10],[20,"multiply_speed",[[1,1,1]],-1]]"#,
        );
        assert_eq!(s.frame(20.0).blocks[0].angle, 60.0);
        assert_eq!(s.frame(30.0).blocks[0].angle, 30.0);
    }

    #[test]
    fn a_section_turns_about_its_pivot() {
        let s = scene(
            lever(),
            &[([2, 1, 1], 0)],
            r#"[[0,"show",1,[[2,1,1]],null],[0,"pivot",1,[1.5,1.5,1.5]],[0,"rotate",1,[0,90,0],10]]"#,
        );
        let (shift, angles) = s.frame(10.0).blocks[0].pose.unwrap();
        assert_eq!(angles, [0.0, 90.0, 0.0]);
        // A block east of the pivot goes north of it.
        for (a, b) in shift.into_iter().zip([-1.0, 0.0, -1.0]) {
            assert!((a - b).abs() < 1e-5, "{shift:?}");
        }
    }

    #[test]
    fn a_belt_carries_items_to_its_end() {
        let part = |p| {
            state(
                "create:belt",
                &[("facing", "south"), ("slope", "horizontal"), ("part", p)],
            )
        };
        let s = scene(
            vec![part("start"), part("middle"), part("end")],
            &[([1, 1, 1], 0), ([1, 1, 2], 1), ([1, 1, 3], 2)],
            r#"[[0,"speed",[[1,1,1],[1,1,2],[1,1,3]],48],[0,"belt_put",7,[1,1,1],"minecraft:dirt"],
                [5,"belt_stall",7,true],[10,"belt_stall",7,false],[10,"belt_change",7,"minecraft:sand"],
                [90,"belt_remove",[1,1,3]]]"#,
        );
        let z = |t| s.frame(t).items[0].1[2];
        assert!((z(5.0) - 2.0).abs() < 1e-4, "{}", z(5.0));
        assert_eq!(z(5.0), z(10.0));
        assert!(z(15.0) > z(10.0));
        assert_eq!(s.frame(15.0).items[0].0, "minecraft:sand");
        assert!((z(80.0) - 3.9375).abs() < 1e-3);
        assert!(s.frame(90.0).items.is_empty());
    }

    #[test]
    fn a_press_goes_down_and_comes_back() {
        assert_eq!(head(press::Mode::World, 64.0, 0.0), 0.0);
        let deepest = (0..60)
            .map(|t| head(press::Mode::World, 64.0, t as f32))
            .fold(0.0, f32::max);
        assert_eq!(deepest, 1.0);
        assert_eq!(head(press::Mode::World, 64.0, 100.0), 0.0);
    }

    #[test]
    fn comfy_reading_slows_only_captions() {
        let s = scene(lever(), &[], r#"[[10,"caption","k",20,{}]]"#);
        assert_eq!(s.comfy(0.0, 10.0), 10.0);
        assert_eq!(s.comfy(10.0, 30.0), 20.0);
        assert_eq!(s.comfy(10.0, 70.0), 40.0);
    }

    /// Every storyboard's instructions are read, but for those known to be left out.
    #[test]
    fn every_instruction_is_played_or_listed() {
        let mut left = BTreeMap::new();
        for entry in &Catalog::get().scenes {
            let built = Scene::new(entry, Structure::default(), &|_, _| vec!["true".into()]);
            let expected = entry
                .ops
                .iter()
                .filter_map(|o| match o.at(1)?.text()? {
                    // Joined crafters look as they do apart.
                    "crafter" => {
                        Some("connect").filter(|c| o.at(2).and_then(Json::text) == Some(c))
                    }
                    op => UNPLAYED.contains(&op).then_some(op),
                })
                .inspect(|o| *left.entry(*o).or_insert(0) += 1)
                .count();
            assert_eq!(built.unplayed, expected, "{}", entry.path);
        }
        println!("left out: {left:?}");
    }

    /// Playing up to a tick and going back to it show the same.
    #[test]
    fn seeking_is_playing() {
        for entry in &Catalog::get().scenes {
            let built = Scene::new(entry, Structure::default(), &|_, _| vec!["true".into()]);
            let mid = built.duration * 0.4;
            let before = built.frame(mid);
            let _ = built.frame(built.duration);
            let after = built.frame(mid);
            assert_eq!(before.blocks, after.blocks, "{}", entry.path);
            assert_eq!(before.items, after.items, "{}", entry.path);
            assert_eq!(before.yaw, after.yaw, "{}", entry.path);
        }
    }

    /// A scene the game draws holds at most 16 entities.
    #[test]
    fn no_scene_holds_too_many_creatures() {
        for entry in &Catalog::get().scenes {
            let built = Scene::new(entry, Structure::default(), &|_, _| vec!["true".into()]);
            let most = (0..=built.duration as u32)
                .step_by(5)
                .map(|t| built.frame(t as f32).creatures.len())
                .max();
            assert!(most <= Some(16), "{}: {most:?}", entry.path);
        }
    }
}
