//! Ponder: Create's scenes that show what its blocks do, played from its own storyboards.
//!
//! [`catalog`] is the index (tags, items, scenes), [`scene`] a storyboard over its schematic, worked
//! out at any tick, and [`timeline`] the clock. The storyboards' instructions are generated from
//! Create's Java; its schematics and captions are read from the player's jar by the glue.
//!
//! The scene format and much of the replay are adapted from leanwrldd's Create-Horizon (MIT,
//! <https://github.com/leanwrldd/Create-Horizon>).

pub mod catalog;
pub mod json;
pub mod machines;
pub mod scene;
mod storyboards;
pub mod timeline;
