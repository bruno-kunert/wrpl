//! Lists every packet of one `.wrpl` file with its stream offset, kind,
//! timestamp and payload size, without decoding payloads.
//!
//! Uses [`wrpl::Replay::open`], [`wrpl::Replay::packets`] and the packet
//! iterator's `next_packet`.
//!
//! Usage: `cargo run --example list_packets -- <file.wrpl>`
//!
//! Reads a single file only. Packets in continuation parts are not listed, and
//! `time_ms` of a packet without its own timestamp is the carried clock value.

use std::env;
use std::fs::File;
use std::io::{self, Write};

use wrpl::{Limits, Replay};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: list_packets <file.wrpl>",
        )
        .into());
    };
    let replay = Replay::open(File::open(path)?, Limits::default())?;
    // `packets()` consumes the replay. Read any header fields before this call.
    let mut packets = replay.packets()?;
    let mut out = io::stdout().lock();
    while let Some(packet) = packets.next_packet()? {
        writeln!(
            out,
            "offset={} kind={} time_ms={} has_timestamp={} payload_bytes={}",
            packet.offset,
            packet.kind,
            packet.time_ms,
            packet.has_timestamp,
            packet.payload.len(),
        )?;
    }
    out.flush()?;
    Ok(())
}
