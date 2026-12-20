//! Prints the chat messages (packet type 3) of one `.wrpl` file.
//!
//! Uses [`wrpl::Replay::packets`], [`wrpl::Packet::packet_type`] and
//! [`wrpl::payload::chat`].
//!
//! Usage: `cargo run --example extract_chat -- <file.wrpl>`
//!
//! Reads a single file only, and only formats `0x18C2D` and `0x18C37`. Sender
//! and text are printed as ASCII-escaped bytes because the example does not
//! assume a text encoding.

use std::env;
use std::fs::File;
use std::io::{self, Write};

use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{Limits, PacketType, Replay, payload};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: extract_chat <file.wrpl>",
        )
        .into());
    };
    let replay = Replay::open(File::open(path)?, Limits::default())?;
    // Save the format now: `packets()` consumes the replay.
    let format = replay.header().version();
    // The same type-3 layout is verified for both formats.
    if !matches!(format, FORMAT_18C2D | FORMAT_18C37) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("chat is not verified for WRPL format {format:#x}"),
        )
        .into());
    }

    let mut packets = replay.packets()?;
    let mut out = io::stdout().lock();
    while let Some(packet) = packets.next_packet()? {
        if packet.packet_type() == Some(PacketType::Chat) {
            let chat = payload::chat(packet.payload)?;
            writeln!(
                out,
                "time_ms={} sender=\"{}\" text=\"{}\"",
                packet.time_ms,
                chat.sender.escape_ascii(),
                chat.text.escape_ascii(),
            )?;
        }
    }
    out.flush()?;
    Ok(())
}
