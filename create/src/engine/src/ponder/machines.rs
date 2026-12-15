//! What a scene's machines do between its instructions: an arm on its way, a tank filling, and
//! crafters passing their items on.

use super::scene::Pos;
use crate::arm::{self, Angles, Kind, Point};
use crate::crafter::{self, Phase, Pointing};
use crate::kinetics::Dir;
use crate::schematic::{Nbt, PaletteState};
use crate::tank::BUCKET;
use std::collections::{BTreeMap, BTreeSet};

fn property<'a>(state: &'a PaletteState, key: &str) -> Option<&'a str> {
    state.properties.get(key).map(String::as_str)
}

fn dir(state: &PaletteState) -> Option<Dir> {
    Some(match property(state, "facing")? {
        "down" => Dir::Down,
        "up" => Dir::Up,
        "north" => Dir::North,
        "south" => Dir::South,
        "west" => Dir::West,
        "east" => Dir::East,
        _ => return None,
    })
}

fn add(a: Pos, b: Pos) -> Pos {
    std::array::from_fn(|i| a[i] + b[i])
}

fn int(nbt: &Nbt, key: &str) -> Option<i32> {
    match nbt.get(key)? {
        Nbt::Byte(v) => Some(i32::from(*v)),
        Nbt::Short(v) => Some(i32::from(*v)),
        Nbt::Int(v) => Some(*v),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Arms

/// Where an arm's joints are, and what it holds.
#[derive(Clone, Debug, PartialEq)]
pub struct ArmPose<'a> {
    pub angles: Angles,
    pub held: Option<&'a str>,
}

/// `instructArm`.
pub(super) struct ArmOrder {
    pub phase: String,
    pub item: Option<String>,
    pub index: i32,
}

#[derive(Clone, Copy, Default)]
pub(super) struct ArmRun<'a> {
    from: Option<Angles>,
    from_base: f32,
    to: Option<Angles>,
    since: f32,
    held: Option<&'a str>,
}

impl<'a> ArmRun<'a> {
    /// `ArmBlockEntity.read` on a client: the next move sets off from the last one's end.
    pub fn order(&mut self, order: &'a ArmOrder, to: Option<Angles>, at: f32) {
        self.from = self.to;
        if let Some(from) = self.from {
            self.from_base = from.base;
        }
        self.to = to;
        self.since = at;
        self.held = order.item.as_deref();
    }

    pub fn pose(&self, rpm: f32, tick: f32) -> ArmPose<'a> {
        let progress = (arm::step(rpm) * (tick - self.since)).clamp(0.0, 1.0);
        ArmPose {
            angles: arm::at_progress(self.from, self.from_base, self.to, progress),
            held: self.held,
        }
    }
}

fn point_kind(id: &str) -> Option<Kind> {
    Some(match id.strip_prefix("create:")? {
        "basin" => Kind::Basin,
        "belt" => Kind::Belt,
        "blaze_burner" => Kind::BlazeBurner,
        "chute" => Kind::Chute,
        "crafter" => Kind::Crafter,
        "crushing_wheels" => Kind::CrushingWheels,
        "deployer" => Kind::Deployer,
        "depot" => Kind::Depot,
        "funnel" => Kind::Funnel,
        "millstone" => Kind::Millstone,
        "saw" => Kind::Saw,
        "packager" => Kind::Packager,
        "campfire" => Kind::Campfire,
        "composter" => Kind::Composter,
        "jukebox" => Kind::Jukebox,
        "respawn_anchor" => Kind::RespawnAnchor,
        _ => return None,
    })
}

/// `getTargetedInteractionPoint` of the arm at `pos` whose schematic saved `saved`.
pub(super) fn arm_target<'s>(
    pos: Pos,
    ceiling: bool,
    saved: Option<&Nbt>,
    order: &ArmOrder,
    state: impl Fn(Pos) -> Option<&'s PaletteState>,
) -> Option<Angles> {
    let mode = match order.phase.as_str() {
        "MOVE_TO_INPUT" => "TAKE",
        "MOVE_TO_OUTPUT" => "DEPOSIT",
        _ => return None,
    };
    let Nbt::List(points) = saved?.get("InteractionPoints")? else {
        return None;
    };
    let index = usize::try_from(order.index).ok()?;
    let point = points
        .iter()
        .filter(|p| p.get("Mode").and_then(Nbt::text) == Some(mode))
        .nth(index)?;
    let by = point.get("Pos")?;
    let at = add(pos, [int(by, "X")?, int(by, "Y")?, int(by, "Z")?]);
    let point = Point {
        pos: at,
        kind: point_kind(point.get("Type")?.text()?)?,
        facing: state(at).and_then(dir),
    };
    Some(Angles::of(pos, &point, ceiling))
}

// ---------------------------------------------------------------------------------------------
// Tanks

/// `modifyBlockEntity` on a tank's contents.
pub(super) struct Pour {
    pub mode: String,
    pub fluid: String,
    pub amount: i32,
}

/// A tank's fluid and how much of it there is.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    pub fluid: String,
    pub amount: i32,
    pub capacity: i32,
}

impl Level {
    /// The (first) tank a schematic saved in the block `name`.
    pub(super) fn saved(name: &str, nbt: &Nbt) -> Option<Level> {
        let bucket = BUCKET as i32;
        let (content, capacity) = match name {
            "create:fluid_tank" | "create:creative_fluid_tank" => {
                let blocks = int(nbt, "Size")?.pow(2) * int(nbt, "Height")?;
                (nbt.get("TankContent"), blocks * 8 * bucket)
            }
            "create:hose_pulley" => (nbt.get("Tank"), bucket * 3 / 2),
            "create:item_drain" | "create:spout" | "create:basin" => {
                let key = match name {
                    "create:basin" => "InputTanks",
                    _ => "Tanks",
                };
                let first = match nbt.get(key) {
                    Some(Nbt::List(tanks)) => tanks.first(),
                    _ => None,
                };
                let capacity = match name {
                    "create:item_drain" => bucket * 3 / 2,
                    _ => bucket,
                };
                (first.and_then(|t| t.get("TankContent")), capacity)
            }
            _ => return None,
        };
        let (fluid, amount) = content.map(fluid_stack).unwrap_or_default();
        Some(Level {
            fluid,
            amount,
            capacity,
        })
    }

    pub(super) fn pour(&mut self, pour: &Pour) {
        match pour.mode.as_str() {
            "fill" => {
                if self.amount == 0 {
                    self.fluid.clone_from(&pour.fluid);
                }
                self.amount = (self.amount + pour.amount).min(self.capacity);
            }
            "drain" => self.amount = (self.amount - pour.amount).max(0),
            _ => {
                self.fluid.clone_from(&pour.fluid);
                self.amount = self.capacity;
            }
        }
    }
}

/// A saved fluid stack, as any version of the game wrote it.
fn fluid_stack(nbt: &Nbt) -> (String, i32) {
    let fluid = nbt.get("FluidName").or_else(|| nbt.get("id"));
    let amount = int(nbt, "Amount").or_else(|| int(nbt, "amount"));
    match (fluid.and_then(Nbt::text), amount) {
        (Some(f), Some(a)) if a > 0 && f != "minecraft:empty" => (f.to_owned(), a),
        _ => (String::new(), 0),
    }
}

// ---------------------------------------------------------------------------------------------
// Crafters

/// What a scene does to its crafters.
#[derive(Clone)]
pub(super) enum Craft {
    /// One item each, into a crafter that has room.
    Insert(String),
    Set(String),
    /// Items through the crafters' joined inventory.
    Stack(String, i32),
    /// `setCraftingResult`.
    Result(String, i32),
    /// `checkCompletedRecipe(true)`.
    Check,
    /// `ejectWholeGrid`.
    Eject,
    Cover(bool),
}

impl Craft {
    pub fn read(mode: &str, item: &str, count: i32) -> Option<Craft> {
        let item = item.to_owned();
        Some(match mode {
            "insert" => Craft::Insert(item),
            "set" => Craft::Set(item),
            "stack" => Craft::Stack(item, count),
            "result" => Craft::Result(item, count),
            "check" => Craft::Check,
            "eject" => Craft::Eject,
            _ => return None,
        })
    }
}

/// A crafter as it shows itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CrafterView {
    /// When it began to show itself so.
    pub from: f32,
    /// When its phase began.
    pub since: f32,
    pub phase: Phase,
    /// `countDown` at `since`.
    pub count_down: i32,
    pub slot: Option<String>,
    pub covered: bool,
    pub grid: Vec<((i32, i32), String)>,
    /// The grid that went into the craft.
    pub before: Vec<((i32, i32), String)>,
}

/// What a crafter lets go: out of `from`, toward `to`.
pub(super) struct Released {
    pub tick: f32,
    pub from: Pos,
    pub to: Pos,
    pub item: String,
}

#[derive(Default)]
pub(super) struct Crafters {
    pub views: BTreeMap<Pos, Vec<CrafterView>>,
    pub released: Vec<Released>,
}

/// The scene around its crafters, by tick.
pub(super) trait Setting {
    fn state(&self, pos: Pos, tick: f32) -> Option<&PaletteState>;
    fn rpm(&self, pos: Pos, tick: f32) -> f32;
}

fn crafter(state: &PaletteState) -> Option<(Dir, Pointing)> {
    if state.name != "create:mechanical_crafter" {
        return None;
    }
    Some((dir(state)?, Pointing::read(property(state, "pointing")?)?))
}

struct Run<'a, S> {
    setting: &'a S,
    tick: f32,
    now: BTreeMap<Pos, CrafterView>,
    results: BTreeMap<Pos, (String, i32)>,
    out: Vec<Released>,
}

impl<S: Setting> Run<'_, S> {
    fn at(&self, pos: Pos) -> Option<(Dir, Pointing)> {
        crafter(self.setting.state(pos, self.tick)?)
    }

    fn ahead(&self, pos: Pos) -> Option<Pos> {
        let (facing, pointing) = self.at(pos)?;
        Some(add(pos, crafter::target(facing, pointing).offset()))
    }

    /// `getTargetingCrafter`: the crafter this one passes its items to.
    fn target(&self, pos: Pos) -> Option<Pos> {
        let (facing, _) = self.at(pos)?;
        let to = self.ahead(pos)?;
        let (other, _) = self.at(to)?;
        (other == facing && self.ahead(to) != Some(pos)).then_some(to)
    }

    /// `getPrecedingCrafters`.
    fn preceding(&self, pos: Pos) -> Vec<Pos> {
        Dir::ALL
            .into_iter()
            .map(|d| add(pos, d.offset()))
            .filter(|p| self.target(*p) == Some(pos))
            .collect()
    }

    /// `getAllCraftersOfChain`.
    fn chain(&self, pos: Pos) -> Vec<Pos> {
        let mut last = pos;
        let mut seen = BTreeSet::from([pos]);
        while let Some(next) = self.target(last)
            && seen.insert(next)
        {
            last = next;
        }
        let mut chain = vec![last];
        let mut i = 0;
        while let Some(&at) = chain.get(i) {
            for p in self.preceding(at) {
                if !chain.contains(&p) {
                    chain.push(p);
                }
            }
            i += 1;
        }
        chain
    }

    fn view(&mut self, pos: Pos) -> &mut CrafterView {
        self.now.entry(pos).or_default()
    }

    fn enter(&mut self, pos: Pos, phase: Phase, count_down: i32) {
        let tick = self.tick;
        let view = self.view(pos);
        view.phase = phase;
        view.count_down = count_down;
        view.since = tick;
    }

    /// `checkCompletedRecipe`.
    fn check(&mut self, pos: Pos, powered: bool) {
        if self.setting.rpm(pos, self.tick) == 0.0 {
            return;
        }
        let chain = self.chain(pos);
        let ready = chain.iter().all(|p| {
            self.now.get(p).map_or(powered, |v| {
                v.phase == Phase::Idle && (powered || v.covered || v.slot.is_some())
            })
        });
        if !ready {
            return;
        }
        for p in chain {
            let first = self.preceding(p).is_empty();
            let view = self.view(p);
            view.grid = view
                .slot
                .take()
                .map(|item| ((0, 0), item))
                .into_iter()
                .collect();
            let phase = match first {
                true => Phase::Assembling,
                false => Phase::Accepting,
            };
            self.enter(p, phase, 1);
        }
    }

    /// The crafters side by side with the one at `pos`.
    fn joined(&self, pos: Pos) -> Vec<Pos> {
        let Some((facing, _)) = self.at(pos) else {
            return Vec::new();
        };
        let mut all = vec![pos];
        let mut i = 0;
        while let Some(&at) = all.get(i) {
            for d in Dir::ALL.into_iter().filter(|d| d.axis() != facing.axis()) {
                let next = add(at, d.offset());
                if self.at(next).is_some_and(|(f, _)| f == facing) && !all.contains(&next) {
                    all.push(next);
                }
            }
            i += 1;
        }
        // `ConnectedInputHandler`: row by row from the top.
        all.sort_by_key(|p| (-p[1], p[0], p[2]));
        all
    }

    fn fill(&mut self, pos: Pos, item: &str) -> bool {
        let view = self.view(pos);
        let room = view.phase == Phase::Idle && !view.covered && view.slot.is_none();
        if room {
            view.slot = Some(item.to_owned());
            self.check(pos, false);
        }
        room
    }

    fn act(&mut self, pos: Pos, craft: &Craft) {
        if self.at(pos).is_none() {
            return;
        }
        match craft {
            Craft::Insert(item) => {
                self.fill(pos, item);
            }
            Craft::Set(item) => {
                self.view(pos).slot = Some(item.clone());
                self.check(pos, false);
            }
            Craft::Stack(item, count) => {
                let mut left = *count;
                for p in self.joined(pos) {
                    if left > 0 && self.fill(p, item) {
                        left -= 1;
                    }
                }
            }
            Craft::Result(item, count) => {
                self.results.insert(pos, (item.clone(), *count));
            }
            Craft::Check => self.check(pos, true),
            Craft::Eject => {
                for p in self.chain(pos) {
                    let view = self.view(p);
                    let mut items: Vec<String> = view.slot.take().into_iter().collect();
                    items.extend(std::mem::take(&mut view.grid).into_iter().map(|(_, i)| i));
                    self.let_go(p, p, items);
                    self.enter(p, Phase::Idle, 0);
                }
            }
            Craft::Cover(on) => self.view(pos).covered = *on,
        }
    }

    fn let_go(&mut self, from: Pos, to: Pos, items: Vec<String>) {
        let tick = self.tick;
        self.out.extend(items.into_iter().map(|item| Released {
            tick,
            from,
            to,
            item,
        }));
    }

    /// `MechanicalCrafterBlockEntity.tick`.
    fn step(&mut self, pos: Pos) {
        let view = self.view(pos).clone();
        if matches!(view.phase, Phase::Idle | Phase::Accepting | Phase::Waiting) {
            return;
        }
        let speed = crafter::count_down_speed(self.setting.rpm(pos, self.tick));
        if view.count_down as f32 - speed as f32 * (self.tick - view.since) >= 0.0 {
            return;
        }
        match view.phase {
            Phase::Assembling if self.target(pos).is_some() => {
                let ticks = if view.grid.is_empty() { 0 } else { 1000 };
                self.enter(pos, Phase::Exporting, ticks);
            }
            Phase::Assembling => {
                let Some((item, count)) = self.results.get(&pos).cloned() else {
                    self.act(pos, &Craft::Eject);
                    return;
                };
                let view = self.view(pos);
                view.before = std::mem::take(&mut view.grid);
                view.grid = (0..count.max(1)).map(|i| ((i, 0), item.clone())).collect();
                self.enter(pos, Phase::Crafting, 2000);
            }
            Phase::Exporting => {
                let (Some(to), Some((_, pointing))) = (self.target(pos), self.at(pos)) else {
                    self.act(pos, &Craft::Eject);
                    return;
                };
                let grid = std::mem::take(&mut self.view(pos).grid);
                self.enter(pos, Phase::Waiting, 0);
                let (x, y) = pointing.merge_offset();
                let moved = grid.into_iter().map(|((a, b), i)| ((a + x, b + y), i));
                self.view(to).grid.extend(moved);
                let waits = |p: &Pos| self.now.get(p).map(|v| v.phase) == Some(Phase::Waiting);
                if self.preceding(to).iter().all(waits) {
                    self.enter(to, Phase::Assembling, 1);
                }
            }
            _ => {
                let made = std::mem::take(&mut self.view(pos).grid);
                self.view(pos).before.clear();
                if let Some(to) = self.ahead(pos) {
                    self.let_go(pos, to, made.into_iter().map(|(_, i)| i).collect());
                }
                for p in self.chain(pos) {
                    self.enter(p, Phase::Idle, 0);
                }
            }
        }
    }
}

/// Runs the scene's crafters to its end.
pub(super) fn crafters(
    setting: &impl Setting,
    actions: &[(f32, Vec<Pos>, Craft)],
    end: f32,
) -> Crafters {
    let mut all = Crafters::default();
    let mut run = Run {
        setting,
        tick: 0.0,
        now: BTreeMap::new(),
        results: BTreeMap::new(),
        out: Vec::new(),
    };
    let mut next = 0;
    for tick in 0..=end.max(0.0) as i32 {
        run.tick = tick as f32;
        while let Some((_, positions, craft)) = actions.get(next).filter(|a| a.0 <= run.tick) {
            for &p in positions {
                run.act(p, craft);
            }
            next += 1;
        }
        let working: Vec<Pos> = run.now.keys().copied().collect();
        for p in working {
            run.step(p);
        }
        for (pos, view) in &run.now {
            let seen = all.views.entry(*pos).or_default();
            let same = |last: &CrafterView| {
                *view
                    == CrafterView {
                        from: view.from,
                        ..last.clone()
                    }
            };
            if !seen.last().is_some_and(same) {
                seen.push(CrafterView {
                    from: run.tick,
                    ..view.clone()
                });
            }
        }
    }
    all.released = run.out;
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Row;

    impl Setting for Row {
        fn state(&self, pos: Pos, _: f32) -> Option<&PaletteState> {
            use std::sync::OnceLock;
            static CRAFTER: OnceLock<PaletteState> = OnceLock::new();
            let state = CRAFTER.get_or_init(|| PaletteState {
                name: "create:mechanical_crafter".into(),
                properties: [("facing", "north"), ("pointing", "down")]
                    .map(|(k, v)| (k.to_owned(), v.to_owned()))
                    .into(),
            });
            (pos[0] == 0 && pos[2] == 0 && (1..=3).contains(&pos[1])).then_some(state)
        }

        fn rpm(&self, _: Pos, _: f32) -> f32 {
            64.0
        }
    }

    #[test]
    fn crafters_pass_their_items_down_and_let_the_result_go() {
        let mut actions = vec![(0.0, vec![[0, 1, 0]], Craft::Result("door".into(), 1))];
        for y in 1..=3 {
            actions.push((y as f32, vec![[0, y, 0]], Craft::Insert("plank".into())));
        }
        let ran = crafters(&Row, &actions, 200.0);
        let last = &ran.views[&[0, 1, 0]];
        let craft = last.iter().find(|v| v.phase == Phase::Crafting);
        assert_eq!(craft.map(|v| v.before.len()), Some(3));
        assert_eq!(last.last().map(|v| v.phase), Some(Phase::Idle));
        let out: Vec<_> = ran
            .released
            .iter()
            .map(|r| (r.to, r.item.as_str()))
            .collect();
        assert_eq!(out, [([0, 0, 0], "door")]);
    }

    #[test]
    fn a_tank_takes_no_more_than_it_holds() {
        let mut level = Level {
            fluid: String::new(),
            amount: 0,
            capacity: 8000,
        };
        let pour = |mode: &str, amount| Pour {
            mode: mode.into(),
            fluid: "minecraft:lava".into(),
            amount,
        };
        level.pour(&pour("fill", 10_000));
        assert_eq!(
            (level.fluid.as_str(), level.amount),
            ("minecraft:lava", 8000)
        );
        level.pour(&pour("drain", 9000));
        assert_eq!(level.amount, 0);
    }
}
