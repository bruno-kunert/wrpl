//! Prints the header fields of one `.wrpl` file: format version, header
//! validation level, game version, part number and mission name.
//!
//! Uses [`wrpl::Replay::open`] and the accessors on [`wrpl::Replay::header`].
//!
//! Usage: `cargo run --example replay_info -- <file.wrpl>`
//!
//! Reads a single file only. Continuation parts of the same recording are not
//! opened (see the `match_summary` example for multipart recordings).

use std::env;
use std::fs::File;
use std::io::{self, Write};

use wrpl::{Limits, Replay};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: replay_info <file.wrpl>",
        )
        .into());
    };
    let replay = Replay::open(File::open(path)?, Limits::default())?;
    let header = replay.header();
    let mut out = io::stdout().lock();
    writeln!(out, "format={:#x}", header.version())?;
    writeln!(out, "validation={:?}", header.support().validation)?;
    writeln!(out, "game_version={}", header.game_version())?;
    writeln!(out, "part={}", header.part_number())?;
    writeln!(out, "mission={}", header.mission_name().escape_ascii())?;
    out.flush()?;
    Ok(())
}
