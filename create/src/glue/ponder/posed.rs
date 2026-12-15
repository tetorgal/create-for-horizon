//! What a scene says of the block being drawn. In the world these renderers keep such things by
//! position, from what the server tells; a scene's block has its own here while it is drawn.

use create_engine::arm::Angles;
use create_engine::display::ShownSection;
use mod_api::BlockState;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// The scene's blocks, by where they stand for renderers (`stage::place`).
pub type Around = Rc<HashMap<[i32; 3], BlockState>>;

#[derive(Clone, Debug, Default)]
pub struct Posed {
    /// A bearing's degrees, a pulley's rope or a deployer's hand, in blocks.
    pub animated: f32,
    /// How far down a press's head is.
    pub press: f32,
    /// How far a flap swings, 1 outward to -1 inward.
    pub flap: f32,
    pub arm: Option<Angles>,
    /// What an arm or deployer holds.
    pub held: Option<String>,
    /// A deployer's fist (`Mode.PUNCH`).
    pub punch: bool,
    /// An analog lever's signal.
    pub lever: f32,
    /// A redstone link's frequency.
    pub link: [String; 2],
    /// A nixie tube's two characters.
    pub nixie: Option<(String, String)>,
    /// A gauge's needle.
    pub dial: f32,
    /// How far up an ejector's lid is, 0 to 1.
    pub lid: f32,
    pub board: Option<Board>,
    /// A factory gauge's bulbs, by slot.
    pub bulbs: [f32; 4],
    /// How far a harvester's or roller's wheel has turned, in degrees.
    pub wheel: f32,
}

/// A display board as it stands.
#[derive(Clone, Debug)]
pub struct Board {
    pub x_size: i32,
    pub lines: Vec<(String, Vec<ShownSection>)>,
    pub colour: Vec<Option<u8>>,
}

thread_local! {
    static NOW: RefCell<Option<(Rc<Posed>, Around)>> = const { RefCell::new(None) };
}

/// Runs `draw` with `posed` for the block it draws.
pub fn with(posed: Rc<Posed>, around: Around, draw: impl FnOnce()) {
    NOW.set(Some((posed, around)));
    draw();
    NOW.set(None);
}

/// What the scene says of the block being drawn; `None` in the world.
pub fn posed() -> Option<Rc<Posed>> {
    NOW.with_borrow(|n| n.as_ref().map(|(p, _)| Rc::clone(p)))
}

/// The block at `pos`: the scene's when one is drawn, else the world's.
pub fn block_at(host: &dyn mod_api::ClientHost, pos: [i32; 3]) -> Option<BlockState> {
    match NOW.with_borrow(|n| n.as_ref().map(|(_, around)| around.get(&pos).copied())) {
        Some(state) => state,
        None => host.level(host.dimension())?.block_state(host, pos),
    }
}
