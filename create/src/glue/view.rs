//! A read-only view of a level, the same on the server and the client: the placement helpers'
//! targets read the world through it, so the client works out their ghosts itself each tick
//! (`PlacementClient.tick`) and the server places with the very same rules.

use super::states;
use create_engine::Block;
use create_engine::kinetics::Axis;
use create_engine::parts::StateInfo;
use mod_api::{BlockState, ClientHost, Host, HostBlockStates, LevelRef};

pub(crate) trait View {
    /// The host to read block facts and names through.
    fn view_host(&self) -> &dyn Host;
    /// The level read.
    fn view_level(&self) -> LevelRef;
    /// Create's block and its state info for an engine state id.
    fn info_of(&self, id: u32) -> Option<(Block, StateInfo)>;
    /// The server world's dimension index (its saved Create data), None on the client.
    fn server_dim(&self) -> Option<usize> {
        None
    }

    /// The state at `pos`, or `None` where nothing is loaded.
    fn block_state(&self, pos: [i32; 3]) -> Option<BlockState> {
        self.view_level().block_state(self.view_host(), pos)
    }

    /// The engine id at `pos`: Create's state, or 0 for anything else.
    fn block(&self, pos: [i32; 3]) -> u32 {
        self.block_state(pos).map_or(0, states::id_or_none)
    }

    /// Create's block at `pos` and its state info.
    fn info(&self, pos: [i32; 3]) -> Option<(Block, StateInfo)> {
        let id = self.block(pos);
        (id != 0).then(|| self.info_of(id)).flatten()
    }

    /// Whether the block at `pos` can be replaced (`canBeReplaced`).
    fn free(&self, pos: [i32; 3]) -> bool {
        let facts = self.view_host().block_states();
        self.block_state(pos)
            .is_some_and(|s| facts.replaceable(s) == Some(true))
    }

    /// The registry name of `state`'s block.
    fn state_name(&self, state: BlockState) -> Option<String> {
        use mod_api::BlockMetadata;
        self.view_host()
            .block_states()
            .name(state.block())
            .ok()
            .map(str::to_owned)
    }
}

/// The cog at `pos` (`ICogWheel`): whether it is large, and its axis.
pub(crate) fn cog_at(v: &(impl View + ?Sized), pos: [i32; 3]) -> Option<(bool, Axis)> {
    let read = |p| v.info(p);
    create_engine::place::Neighbours(&read).cog_at(pos)
}

/// `CogWheelBlock.isValidCogwheelPosition` read through `v`.
pub(crate) fn valid_cog_position(
    v: &(impl View + ?Sized),
    pos: [i32; 3],
    large: bool,
    axis: Axis,
) -> bool {
    let read = |p| v.info(p);
    create_engine::place::Neighbours(&read).valid_cog_position(pos, large, axis)
}

impl View for super::server::ServerLevel<'_> {
    fn view_host(&self) -> &dyn Host {
        &*self.host
    }

    fn view_level(&self) -> LevelRef {
        self.level
    }

    fn info_of(&self, id: u32) -> Option<(Block, StateInfo)> {
        super::world::with_world(|w| w.table.get(id).map(|(b, i)| (b, *i))).flatten()
    }

    fn server_dim(&self) -> Option<usize> {
        Some(self.dim)
    }
}

/// The client's own level, as it shows it.
pub(crate) struct ClientView<'a> {
    pub host: &'a dyn ClientHost,
    pub level: LevelRef,
}

impl<'a> ClientView<'a> {
    /// The level the client is in.
    pub(crate) fn new(host: &'a dyn ClientHost) -> Option<Self> {
        let level = host.level(host.dimension())?;
        Some(ClientView { host, level })
    }
}

impl View for ClientView<'_> {
    fn view_host(&self) -> &dyn Host {
        self.host
    }

    fn view_level(&self) -> LevelRef {
        self.level
    }

    fn info_of(&self, id: u32) -> Option<(Block, StateInfo)> {
        super::client_table(self.host, |t| t.get(id).map(|(b, i)| (b, *i))).flatten()
    }
}
