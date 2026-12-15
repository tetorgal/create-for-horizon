//! What a scene's blocks hold, in the form this mod's renderers read: from a block entity's data,
//! or from [`Posed`] where they keep it by position in the world.

use super::player::Piece;
use super::posed::{Around, Board, Posed};
use super::stage::place;
use crate::glue::{
    contraptions, fluids, kinetics, logistics, packages, processing, sources, stock, trains,
};
use create_engine::display;
use create_engine::dye::DyeColor;
use create_engine::kinetics::Dir;
use create_engine::ponder::json::Json;
use create_engine::ponder::machines::{CrafterView, Level};
use create_engine::ponder::scene::{BoardEdit, Creature, Emitter, Frame, Panel, Shown, V3};
use create_engine::processing::Rng;
use create_engine::schematic::Nbt;
use create_engine::tank::{Codes, Fluid};
use mod_api::{
    ClientHost, Compound, ModBlockEntity, ParticleKey, ParticleOptions, Registrar, SceneParticle,
    Tag,
};
use std::sync::OnceLock;

struct Particles {
    block: ParticleKey,
    dust: ParticleKey,
    large_smoke: ParticleKey,
    spit: ParticleKey,
}

static PARTICLES: OnceLock<Particles> = OnceLock::new();

pub fn register(r: &mut dyn Registrar) {
    let _ = PARTICLES.set(Particles {
        block: r.particle_key("minecraft:block"),
        dust: r.particle_key("minecraft:dust"),
        large_smoke: r.particle_key("minecraft:large_smoke"),
        spit: r.particle_key("minecraft:spit"),
    });
}

fn float(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

fn string(v: &str) -> Tag {
    Tag::String(v.into())
}

/// What a block of the scene holds: what instructions set, else what the schematic saved.
#[derive(Clone, Copy)]
struct Held<'a, 'b> {
    shown: &'b Shown<'a>,
    saved: Option<&'b Nbt>,
}

impl<'a> Held<'a, '_> {
    fn set(&self, key: &str) -> Option<&'a Json> {
        self.shown.data.get(key)?.1.at(1)
    }

    fn set_at(&self, key: &str) -> Option<f32> {
        Some(self.shown.data.get(key)?.0)
    }

    fn saved(&self, key: &str) -> Option<&Nbt> {
        self.saved?.get(key)
    }

    fn number(&self, key: &str) -> Option<f32> {
        self.set(key).and_then(Json::number).or_else(|| {
            Some(match self.saved(key)? {
                Nbt::Byte(v) => f32::from(*v),
                Nbt::Short(v) => f32::from(*v),
                Nbt::Int(v) => *v as f32,
                Nbt::Float(v) => f32::from_bits(*v),
                Nbt::Double(v) => f64::from_bits(*v) as f32,
                _ => return None,
            })
        })
    }

    fn flag(&self, key: &str) -> bool {
        match self.set(key).and_then(Json::bool) {
            Some(v) => v,
            None => matches!(self.saved(key), Some(Nbt::Byte(v)) if *v != 0),
        }
    }

    fn text(&self, key: &str) -> Option<String> {
        self.set(key)
            .and_then(Json::text)
            .or_else(|| self.saved(key)?.text())
            .map(str::to_owned)
    }

    /// An item by its id.
    fn item(&self, key: &str) -> Option<String> {
        let id = match self.set(key) {
            Some(v) => v.text()?,
            None => {
                let saved = self.saved(key)?;
                saved.get("Item").unwrap_or(saved).get("id")?.text()?
            }
        };
        (!id.is_empty() && id != "minecraft:air").then(|| id.to_owned())
    }
}

fn fluid(id: &str) -> Option<Fluid> {
    Fluid::of_key(match id {
        "create:milk" | "neoforge:milk" => "minecraft:milk",
        _ => id,
    })
}

fn put_tank(nbt: &mut Compound, piece: &Piece, held: Held<'_, '_>, level: &Level) {
    let mut codes = Codes::default();
    let code = codes.code(fluid(&level.fluid).filter(|_| level.amount > 0));
    let whole = |key| held.number(key).unwrap_or(1.0) as i32;
    let (key, values) = match piece.name.as_str() {
        "create:basin" => (
            processing::basin::FLUIDS_KEY,
            vec![code, level.amount, 255, 0, 255, 0, 255, 0],
        ),
        "create:fluid_tank" | "create:creative_fluid_tank" => (
            fluids::TANK,
            vec![
                code,
                level.amount,
                whole("Size"),
                whole("Height"),
                i32::from(held.flag("Window")),
            ],
        ),
        _ => (fluids::TANK, vec![code, level.amount, level.capacity]),
    };
    nbt.insert(key.into(), Tag::IntArray(values));
    fluids::put_fluid_keys(nbt, key, codes);
}

fn put_crafter(nbt: &mut Compound, view: &CrafterView) {
    let grid = |cells: &[((i32, i32), String)]| {
        Tag::List(
            cells
                .iter()
                .map(|((x, y), item)| {
                    Tag::Compound(Compound::from([
                        ("x".into(), Tag::Int(*x)),
                        ("y".into(), Tag::Int(*y)),
                        ("id".into(), string(item)),
                    ]))
                })
                .collect(),
        )
    };
    let mut c = Compound::from([
        ("P".into(), Tag::Int(view.phase as i32)),
        ("C".into(), Tag::Byte(i8::from(view.covered))),
        ("S".into(), Tag::Long(view.since as i64)),
        ("D".into(), Tag::Int(view.count_down)),
        ("G".into(), grid(&view.grid)),
        ("B".into(), grid(&view.before)),
    ]);
    if let Some(item) = &view.slot {
        c.insert("I".into(), string(item));
    }
    nbt.insert(processing::crafter::CRAFTER_KEY.into(), Tag::Compound(c));
}

/// A mixer's head, `since` ticks into its work: down, at the bottom for the recipe, and up.
fn put_mixer(nbt: &mut Compound, rpm: f32, since: f32, tick: f32) {
    const DOWN: f32 = 20.0;
    let mixing = create_engine::basin::mixing_ticks(rpm, 1.0) as f32;
    let (ticks, at) = match tick - since {
        age if age < DOWN + mixing => (0, since),
        _ => (DOWN as i32 + 1, since + DOWN + mixing),
    };
    let c = Compound::from([
        ("T".into(), Tag::Int(ticks)),
        ("S".into(), Tag::Long(at as i64)),
    ]);
    nbt.insert(processing::basin::MIXER_KEY.into(), Tag::Compound(c));
}

/// A block state as a schematic writes it, in the game's own notation.
fn state_text(saved: &Nbt) -> Option<String> {
    let name = saved.get("Name")?.text()?;
    let Some(Nbt::Compound(properties)) = saved.get("Properties") else {
        return Some(name.to_owned());
    };
    let list: Vec<String> = properties
        .iter()
        .filter_map(|(k, v)| Some(format!("{k}={}", v.text()?)))
        .collect();
    Some(format!("{name}[{}]", list.join(",")))
}

/// The block entity of `piece` as it stands in this frame; `saved`: what the schematic keeps for it.
pub fn entity(
    host: &dyn ClientHost,
    piece: &Piece,
    saved: Option<&Nbt>,
    shown: &Shown<'_>,
    around: &Around,
    tick: f32,
) -> ModBlockEntity {
    let held = Held { shown, saved };
    let mut entity = ModBlockEntity::default();
    let nbt = &mut entity.nbt;
    nbt.insert(
        kinetics::SPEEDS.into(),
        Tag::List(vec![float(shown.rpm), float(shown.rpm)]),
    );
    if let Some(level) = &shown.tank {
        put_tank(nbt, piece, held, level);
    }
    let name = piece.name.strip_prefix("create:").unwrap_or_default();
    if let Some(item) = held.item("Filter") {
        nbt.insert(logistics::FILTER_SHOWN.into(), string(&item));
    }
    match name {
        "mechanical_crafter" => {
            put_crafter(nbt, shown.crafter.unwrap_or(&CrafterView::default()));
        }
        "mechanical_mixer" => {
            if let Some(since) = shown.pressed {
                put_mixer(nbt, shown.rpm, since, tick);
            }
        }
        "belt" => {
            for (from, to) in [
                ("Casing", logistics::BELT_CASING),
                ("Dye", logistics::BELT_COLOR),
            ] {
                if let Some(v) = held.text(from).filter(|v| v != "NONE") {
                    nbt.insert(to.into(), string(&v.to_lowercase()));
                }
            }
            let covered = Tag::Byte(i8::from(held.flag("Covered")));
            nbt.insert(logistics::BELT_COVERED.into(), covered);
        }
        "brass_tunnel" => {
            let sides = Dir::ALL.map(|d| string(&tunnel_filter(held, d).unwrap_or_default()));
            nbt.insert(
                logistics::tunnel::SIDE_FILTERS.into(),
                Tag::List(sides.into()),
            );
        }
        "water_wheel" | "large_water_wheel" => {
            let wood = held.set("Material").and_then(Json::text);
            if let Some(wood) = wood.or_else(|| held.saved("Material")?.get("Name")?.text()) {
                let material = Compound::from([("Name".into(), string(wood))]);
                nbt.insert(
                    sources::waterwheels::MATERIAL.into(),
                    Tag::Compound(material),
                );
            }
        }
        "copycat_panel" | "copycat_step" => {
            if let Some(material) = held.saved("Material").and_then(state_text) {
                nbt.insert("Material".into(), string(&material));
            }
        }
        "spout" => {
            if let Some(at) = held.set_at("ProcessingTicks").filter(|at| tick - at < 20.0) {
                nbt.insert(fluids::SPOUT_START.into(), Tag::IntArray(vec![at as i32]));
            }
        }
        "hose_pulley" => {
            // `getMovementSpeed`: it goes down by a 512th of its speed each tick.
            let down = (shown.angle / (0.3 * 512.0)).max(0.0);
            let hose = vec![float(down), float(0.0), Tag::Long(0)];
            nbt.insert(fluids::HOSE.into(), Tag::List(hose));
        }
        "basin" => {
            let made = held.set("VisualizedItems").and_then(Json::list);
            if let (Some(items), Some(at)) = (made, held.set_at("VisualizedItems")) {
                let items = items.iter().filter_map(Json::text).map(|id| {
                    Tag::Compound(Compound::from([
                        ("id".into(), string(id)),
                        ("S".into(), Tag::Long(at as i64)),
                    ]))
                });
                nbt.insert(
                    processing::spoutput::VISUALIZED_KEY.into(),
                    Tag::List(items.collect()),
                );
            }
        }
        "portable_storage_interface" | "portable_fluid_interface" => {
            if let Some(timer) = held.number("Timer") {
                let since = held.set_at("Timer").unwrap_or_default();
                let interface = Compound::from([
                    ("Timer".into(), Tag::Int(timer as i32)),
                    (
                        "Distance".into(),
                        float(held.number("Distance").unwrap_or(0.0)),
                    ),
                    ("Since".into(), Tag::Long(since as i64)),
                ]);
                nbt.insert(
                    contraptions::actor_draw::PSI.into(),
                    Tag::Compound(interface),
                );
            }
        }
        "factory_gauge" => {
            nbt.insert(
                stock::gauge::PANELS.into(),
                Tag::List(panels(host, held, around)),
            );
        }
        "track_station" => {
            if let Some(station) = station(host, held, around) {
                nbt.insert(trains::station_draw::KEY.into(), Tag::Compound(station));
            }
        }
        "contraption_controls" => {
            let off = Tag::Byte(i8::from(held.flag("Disabled")));
            nbt.insert(contraptions::actor_draw::CONTROLS_OFF.into(), off);
        }
        _ => {
            let pieces =
                fluids::rims::scene_pieces(host, place(shown.pos), |p| around.get(&p).copied());
            if let Some(pieces) = pieces {
                nbt.insert(fluids::rims::RIMS.into(), Tag::IntArray(pieces));
            }
        }
    }
    entity
}

/// A panel's slot as a factory gauge saves it (`PanelSlot`).
const PANEL_SLOTS: [&str; 4] = ["top_left", "top_right", "bottom_left", "bottom_right"];

/// A factory gauge's panels, as its clients are sent them. The joins a schematic keeps name
/// places in the world it was saved from, so only the scene's own are drawn.
fn panels(host: &dyn ClientHost, held: Held<'_, '_>, around: &Around) -> Vec<Tag> {
    let byte = |v| Tag::Byte(i8::from(v));
    let mut list = Vec::new();
    for (slot, key) in (0u8..).zip(PANEL_SLOTS) {
        let saved = held.saved(key);
        let changed = held.shown.panels.get(&slot);
        if !changed.and_then(|p| p.visible).unwrap_or(saved.is_some()) {
            continue;
        }
        let Some((count, satisfied)) = panel_count(saved, changed) else {
            continue;
        };
        let item = match changed.and_then(|p| p.item.clone()) {
            Some(item) => Some(item),
            None => saved.and_then(|s| Some(s.get("Filter")?.get("id")?.text()?.to_owned())),
        };
        let (mut inputs, mut links) = (Vec::new(), Vec::new());
        for ((from, slot), bend) in changed.map(|p| p.inputs.as_slice()).unwrap_or_default() {
            let at = place(*from);
            let gauge = around
                .get(&at)
                .and_then(|s| host.block_state_string(*s))
                .is_some_and(|s| s.starts_with("create:factory_gauge"));
            let join = Tag::Compound(Compound::from([
                ("Pos".into(), Tag::IntArray(at.to_vec())),
                ("Slot".into(), Tag::Byte(*slot as i8)),
                ("Amount".into(), Tag::Int(1)),
                ("Bend".into(), Tag::Int(*bend)),
                ("Success".into(), byte(true)),
            ]));
            if gauge {
                inputs.push(join);
            } else {
                links.push(join);
            }
        }
        let mut panel = Compound::from([
            ("Slot".into(), Tag::Byte(slot as i8)),
            ("Count".into(), Tag::Int(count)),
            ("Satisfied".into(), byte(satisfied)),
            ("PromisedSatisfied".into(), byte(satisfied)),
            ("Powered".into(), byte(changed.is_some_and(|p| p.powered))),
            ("Restocker".into(), byte(held.flag("Restocker"))),
            ("Inputs".into(), Tag::List(inputs)),
            ("Links".into(), Tag::List(links)),
        ]);
        if let Some(stack) = item.and_then(|i| processing::stacks::stack(host, &i, 1)) {
            panel.insert("Filter".into(), packages::body::to_nbt(host, &stack));
        }
        list.push(Tag::Compound(panel));
    }
    list
}

/// How many a panel asks for and whether it has them: a scene's storage always holds one.
fn panel_count(saved: Option<&Nbt>, changed: Option<&Panel>) -> Option<(i32, bool)> {
    let kept = match saved.and_then(|s| s.get("FilterAmount")) {
        Some(Nbt::Int(n)) => *n,
        _ => 0,
    };
    let count = changed.and_then(|p| p.count).unwrap_or(kept);
    (saved.is_some() || changed.is_some()).then_some((count, count <= 1))
}

/// A station's flag and its marker on the track it was bound to.
fn station(host: &dyn ClientHost, held: Held<'_, '_>, around: &Around) -> Option<Compound> {
    let target = held.saved("TargetTrack")?;
    let mut track = [0; 3];
    for (to, key) in track.iter_mut().zip(["X", "Y", "Z"]) {
        let Nbt::Int(v) = target.get(key)? else {
            return None;
        };
        *to = *v;
    }
    let at = std::array::from_fn(|i| held.shown.pos[i] + track[i]);
    let text = host.block_state_string(*around.get(&place(at))?)?;
    let way = if held.flag("TargetDirection") { 1 } else { -1 };
    let dir = match text.contains("shape=zo") {
        true => [0, way],
        false => [way, 0],
    };
    Some(Compound::from([
        ("t".into(), Tag::IntArray(track.to_vec())),
        ("d".into(), Tag::IntArray(dir.to_vec())),
        ("p".into(), Tag::Byte(i8::from(held.flag("ForceFlag")))),
    ]))
}

/// A display board's lines, their flaps turning to each new text.
fn board(host: &dyn ClientHost, held: Held<'_, '_>, tick: f32) -> Option<Board> {
    held.flag("Controller").then_some(())?;
    let size = |key| held.number(key).unwrap_or(1.0) as i32;
    let (x_size, y_size) = (size("XSize"), size("YSize"));
    let mut board = display::Board::default();
    board.set_status(true, x_size, y_size);
    let options = crate::glue::display::client::options(host);
    let mut lines: Vec<(String, Vec<display::ShownSection>)> = board
        .lines()
        .iter()
        .map(|line| {
            let count = |s: &display::Section| options.get(s.cycle as usize).map_or(0, Vec::len);
            let sections = line.sections.iter();
            let shown = sections.map(|s| display::ShownSection::new(s.clone(), count(s)));
            (line.key.clone(), shown.collect())
        })
        .collect();
    let edits = &held.shown.board;
    for (i, (at, line, edit)) in edits.iter().enumerate() {
        let parts = match edit {
            BoardEdit::Dye(dye) => {
                if let Some(dye) = DyeColor::of_item(&format!("minecraft:{dye}_dye")) {
                    board.set_colour(*line, dye);
                }
                continue;
            }
            BoardEdit::Text(parts) => parts,
        };
        let Some(section) = lines.get_mut(*line).and_then(|l| l.1.first_mut()) else {
            continue;
        };
        let text = parts.iter().map(|(kind, v)| match kind.as_str() {
            "lang" => host.translate(v).unwrap_or_default(),
            "name" => processing::stacks::stack(host, v, 1)
                .map(|s| host.hover_name(&s))
                .unwrap_or_default(),
            _ => v.clone(),
        });
        section.section.text = Some(text.collect());
        section.refresh(true);
        let until = edits[i + 1..]
            .iter()
            .find(|(_, l, e)| l == line && matches!(e, BoardEdit::Text(_)))
            .map_or(tick, |e| e.0);
        let mut rng = Rng::new(at.to_bits().into());
        for _ in 0..((until - at) as i32).min(SETTLED) {
            section.tick(false, &mut |bound| (rng.next_float() * bound as f32) as i32);
        }
    }
    Some(Board {
        x_size,
        lines,
        colour: board.colour,
    })
}

/// Ticks after which every flap has come to rest.
const SETTLED: i32 = 200;

fn tunnel_filter(held: Held<'_, '_>, side: Dir) -> Option<String> {
    let set = held
        .set("Filters")
        .and_then(|f| f.get(kinetics::dir_name(side)));
    if let Some(item) = set {
        return item.text().map(str::to_owned);
    }
    let Some(Nbt::List(filters)) = held.saved("Filters") else {
        return None;
    };
    let own = filters
        .iter()
        .find(|f| matches!(f.get("Side"), Some(Nbt::Int(s)) if *s == side as i32))?;
    let id = own.get("Filter")?.get("id")?.text()?;
    (id != "minecraft:air").then(|| id.to_owned())
}

/// An animated value goes on from the one the schematic saved.
fn animated(held: Held<'_, '_>) -> f32 {
    let saved = ["Offset", "Angle"]
        .into_iter()
        .find_map(|key| match held.saved(key)? {
            Nbt::Float(v) => Some(f32::from_bits(*v)),
            nbt => match nbt.get("Value")? {
                Nbt::Float(v) => Some(f32::from_bits(*v)),
                _ => None,
            },
        });
    saved.unwrap_or(0.0) + held.shown.animated.unwrap_or(0.0)
}

/// What `piece`'s renderers are told besides its block entity.
pub fn posed(
    host: &dyn ClientHost,
    piece: &Piece,
    saved: Option<&Nbt>,
    shown: &Shown<'_>,
    tick: f32,
) -> Posed {
    let held = Held { shown, saved };
    let arm = shown.arm.as_ref();
    let dial = match piece.name.as_str() {
        "create:speedometer" => Some(create_engine::gauge::speed_dial(shown.rpm)),
        _ => held.number("Value"),
    };
    Posed {
        animated: animated(held),
        press: shown.press.unwrap_or(0.0),
        flap: shown.flap.map_or(0.0, |(age, outward)| {
            // `LerpedFloat` chasing 0 by a twentieth each tick.
            let way = if outward { 1.0 } else { -1.0 };
            way * 0.95_f32.powf(age)
        }),
        arm: arm.map(|a| a.angles),
        held: match arm {
            Some(a) => a.held.map(str::to_owned),
            None => held.item("HeldItem"),
        },
        punch: held.text("Mode").as_deref() == Some("PUNCH"),
        lever: held.number("State").unwrap_or(0.0),
        link: ["FrequencyFirst", "FrequencyLast"].map(|k| held.item(k).unwrap_or_default()),
        nixie: piece
            .name
            .ends_with("nixie_tube")
            .then(|| nixie(held).displayed()),
        dial: dial.unwrap_or(0.0),
        lid: ["ForceAngle", "Launch"]
            .into_iter()
            .filter_map(|key| held.set_at(key))
            .fold(0.0, |lid: f32, at| {
                // It winds back at `getWindUpSpeed`.
                let distance = ["HorizontalDistance", "VerticalDistance"]
                    .map(|k| held.number(k).unwrap_or(0.0))
                    .into_iter()
                    .fold(0.0, f32::hypot)
                    .max(1.0);
                lid.max(1.0 - (tick - at) * shown.rpm.abs() / 256.0 / distance)
            }),
        bulbs: std::array::from_fn(|slot| {
            let changed = shown.panels.get(&(slot as u8));
            let lit = panel_count(held.saved(PANEL_SLOTS[slot]), changed).is_some_and(|c| c.1)
                || changed.is_some_and(|p| p.powered);
            changed.map_or(f32::from(u8::from(lit)), |p| p.glow(lit, tick))
        }),
        board: (piece.name == "create:display_board")
            .then(|| board(host, held, tick))
            .flatten(),
        wheel: held
            .number("CreatePonderAnimatedSpeed")
            .map_or(0.0, |v| v * tick),
    }
}

fn nixie(held: Held<'_, '_>) -> create_engine::display::Nixie {
    let text = held.text("RawCustomText").filter(|t| !t.is_empty());
    create_engine::display::Nixie {
        custom: text,
        index: held.number("CustomTextIndex").unwrap_or(0.0) as i32,
        redstone: held.number("RedstoneStrength").unwrap_or(0.0) as i32,
    }
}

/// The item a depot was given through its data.
pub fn resting(piece: &Piece, saved: Option<&Nbt>, shown: &Shown<'_>) -> Option<String> {
    let held = Held { shown, saved };
    (piece.name == "create:depot")
        .then(|| held.item("HeldItem"))
        .flatten()
}

fn tag(value: &Json) -> Option<Tag> {
    let of = value.at(1)?;
    Some(match value.at(0)?.text()? {
        "b" => Tag::Byte(i8::from(of.bool()?)),
        "y" => Tag::Byte(of.int()? as i8),
        "i" => Tag::Int(of.int()?),
        "f" => float(of.number()?),
        "s" => string(of.text()?),
        _ => return None,
    })
}

/// A parrot's, mob's or cart's saved data.
pub fn creature(creature: &Creature<'_>) -> Compound {
    creature
        .data
        .iter()
        .filter_map(|(k, v)| Some(((*k).into(), tag(v)?)))
        .collect()
}

/// The particles that start in this tick.
pub fn particles(
    host: &dyn ClientHost,
    frame: &Frame<'_>,
    broken: &[([i32; 3], &Piece)],
    tick: f32,
) -> Vec<SceneParticle> {
    let Some(keys) = PARTICLES.get() else {
        return Vec::new();
    };
    // The same tick gives the same particles.
    let mut rng = Rng::new(tick.max(0.0) as u64 ^ 0x9E37_79B9);
    let mut out = Vec::new();
    for &emitter in &frame.emitters {
        let Some(options) = options(host, keys, &emitter.kind, frame) else {
            continue;
        };
        let count = emitter.per_tick.floor() as u32
            + u32::from(rng.next_float() < emitter.per_tick.fract());
        for _ in 0..count {
            let (at, way) = start(emitter, &mut rng);
            out.push(SceneParticle::new(
                options.clone(),
                at.map(f64::from),
                way.map(f64::from),
            ));
        }
    }
    for (pos, piece) in broken {
        let options = ParticleOptions {
            block: host
                .block_state_string(piece.state)
                .map(|state| (state, 0xFF_FFFF)),
            ..ParticleOptions::simple(keys.block)
        };
        for _ in 0..BROKEN {
            let at: [f32; 3] = std::array::from_fn(|_| rng.next_float());
            let way = at.map(|v| f64::from(v - 0.5) * 0.3);
            let at = std::array::from_fn(|i| f64::from(pos[i] as f32 + at[i]));
            out.push(SceneParticle::new(options.clone(), at, way));
        }
    }
    for pos in &frame.pulses {
        for _ in 0..10 {
            let at: [f64; 3] = std::array::from_fn(|i| f64::from(pos[i] as f32 + rng.next_float()));
            out.push(SceneParticle::new(
                ParticleOptions::dust(keys.dust, [1.0, 0.0, 0.0], 1.0),
                at,
                [0.0; 3],
            ));
        }
    }
    out.truncate(MOST);
    out
}

/// Particles a broken block leaves.
const BROKEN: usize = 24;
/// Particles a single tick may start, well under what a scene holds.
const MOST: usize = 128;

fn start(emitter: &Emitter, rng: &mut Rng) -> (V3, V3) {
    let mut at = emitter.at;
    if emitter.within {
        at = std::array::from_fn(|i| at[i].floor() + rng.next_float());
    }
    let way = emitter
        .motion
        .map(|v| v + (rng.next_float() - 0.5) * 2.0 * emitter.jitter);
    (at, way)
}

fn options(
    host: &dyn ClientHost,
    keys: &Particles,
    kind: &str,
    frame: &Frame<'_>,
) -> Option<ParticleOptions> {
    Some(match kind {
        "large_smoke" => ParticleOptions::simple(keys.large_smoke),
        "spit" => ParticleOptions::simple(keys.spit),
        "redstone" => ParticleOptions::dust(keys.dust, [1.0, 0.0, 0.0], 1.0),
        "chocolate" => processing::ambient::fluid_particle(Fluid::Chocolate)?,
        "honey" => processing::ambient::fluid_particle(Fluid::Honey)?,
        // Crumbs of what is being worked on.
        "item" => {
            let item = frame.items.first().map_or("minecraft:gravel", |(id, _)| id);
            host.item_particle_options(&processing::stacks::stack(host, item, 1)?)?
        }
        _ => return None,
    })
}
