//! Prints the unit respawn MPI messages of one `.wrpl` file: recipient object,
//! position and the spawn fields the decoder exposes.
//!
//! Uses [`wrpl::Replay::packets`], [`wrpl::mpi::envelope`] and
//! [`wrpl::mpi::Envelope::decode_for_format`].
//!
//! Usage: `cargo run --example vehicle_spawns -- <file.wrpl>`
//!
//! Reads a single file only, and only formats `0x18C2D` and `0x18C37`. Respawn
//! messages are not a complete spawn list: they do not cover every vehicle that
//! appears in a match.

use std::env;
use std::fs::File;
use std::io::{self, Write};

use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{Limits, PacketType, Replay, mpi};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let (Some(path), None) = (args.next(), args.next()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: vehicle_spawns <file.wrpl>",
        )
        .into());
    };
    let replay = Replay::open(File::open(path)?, Limits::default())?;
    // Save the format now: `packets()` consumes the replay, and the MPI decoder
    // needs it.
    let format = replay.header().version();
    if !matches!(format, FORMAT_18C2D | FORMAT_18C37) {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!("unit respawn is not verified for WRPL format {format:#x}"),
        )
        .into());
    }

    let mut packets = replay.packets()?;
    let mut out = io::stdout().lock();
    while let Some(packet) = packets.next_packet()? {
        if packet.packet_type() != Some(PacketType::Mpi) {
            continue;
        }
        let Some(envelope) = mpi::envelope(packet.payload)? else {
            continue;
        };
        // Filter on the message id first so other messages are never decoded.
        if envelope.message != mpi::id::UNIT_RESPAWN {
            continue;
        }
        if let Some(mpi::Message::UnitRespawn(respawn)) = envelope.decode_for_format(format)? {
            writeln!(
                out,
                "time_ms={} recipient_raw={:#06x} recipient_ext={:?} position={:?} unit_version={:?} spawn_base={:?} spawn_area={:?}",
                packet.time_ms,
                envelope.object.raw,
                envelope.object.ext,
                respawn.position,
                respawn.unit_version,
                respawn.spawn_base,
                respawn.spawn_area,
            )?;
        }
    }
    out.flush()?;
    Ok(())
}
