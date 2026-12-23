//! Typed `player` rows of the results DataBlock ([`crate::Replay::results_blk`],
//! [`crate::recording::Recording::last_results`]). The DataBlock stays
//! generic. This module types its established row keys. Semantics:
//! `docs/format/players.md`.
//!
//! A row is session data as written, not an identity. `user_id` is an account
//! ID, never a player slot. Other keys, including display names, remain
//! available through [`PlayerResult::block`].
//!
//! ```no_run
//! use wrpl::{Limits, Replay, results};
//!
//! let mut replay = Replay::open(std::fs::File::open("replay.wrpl")?, Limits::default())?;
//! if let Some(blk) = replay.results_blk()? {
//!     for row in results::players(&blk) {
//!         println!("team {:?}: kills {:?}", row.team, row.counter("kills"));
//!     }
//! }
//! # Ok::<(), wrpl::Error>(())
//! ```

use crate::blk::{Blk, Block, Value};

/// Integer counter keys of a `player` row with established semantics, in the
/// writer's order. The spelling `shellIntgerceptions` is the game's.
pub const COUNTER_KEYS: [&str; 16] = [
    "score",
    "kills",
    "teamKills",
    "deaths",
    "groundKills",
    "humanKills",
    "navalKills",
    "aiKills",
    "aiGroundKills",
    "aiNavalKills",
    "assists",
    "captureZone",
    "damageZone",
    "awardDamage",
    "missileEvades",
    "shellIntgerceptions",
];

/// One `player` child block. Each value comes from the first parameter with
/// its key. An absent or differently typed parameter is `None`, never zero.
#[derive(Debug, Clone, Copy)]
pub struct PlayerResult<'a> {
    /// `userId`: the signed decimal account ID string. `None` when absent, not
    /// a string, or not a decimal `i64`. Zero and negative IDs are kept but do
    /// not identify a human account.
    pub user_id: Option<i64>,
    /// `team`. The game can write `-1` in some modes.
    pub team: Option<i32>,
    /// The row, including keys this type does not interpret.
    pub block: Block<'a>,
}

impl<'a> PlayerResult<'a> {
    pub fn from_block(block: Block<'a>) -> Self {
        let user_id = match block.param(b"userId") {
            Some(Value::Str(s)) => std::str::from_utf8(s).ok().and_then(|s| s.parse().ok()),
            _ => None,
        };
        let team = match block.param(b"team") {
            Some(Value::Int(v)) => Some(v),
            _ => None,
        };
        Self {
            user_id,
            team,
            block,
        }
    }

    /// An integer parameter by key, such as one of [`COUNTER_KEYS`].
    pub fn counter(&self, key: &str) -> Option<i32> {
        match self.block.param(key.as_bytes()) {
            Some(Value::Int(v)) => Some(v),
            _ => None,
        }
    }

    /// The [`COUNTER_KEYS`] present as integers, in that order.
    pub fn counters(&self) -> impl Iterator<Item = (&'static str, i32)> + '_ {
        COUNTER_KEYS
            .iter()
            .filter_map(|&key| Some((key, self.counter(key)?)))
    }
}

/// The `player` child blocks of the root, in file order.
pub fn players(blk: &Blk) -> impl Iterator<Item = PlayerResult<'_>> {
    blk.root()
        .blocks()
        .filter(|b| b.name() == Some(b"player".as_slice()))
        .map(PlayerResult::from_block)
}
