//! Summarizes a recording that may span several `.wrpl` parts: header metadata,
//! which parts were traversed, packet counts per kind, the timestamp range,
//! chat and unit respawn counts with decode failures, and the player rows of
//! one results section.
//!
//! Uses [`wrpl::recording::Recording`] to group the parts, follow ordinary
//! continuation links and skip seek snapshots, plus [`wrpl::payload::chat`],
//! [`wrpl::mpi::envelope`] and the results DataBlock.
//!
//! Usage: `cargo run --example match_summary -- <file.wrpl> [more-parts.wrpl ...]`
//!
//! Counts are occurrences of decoded packets and messages, not game statistics:
//! respawn messages are not a complete spawn list, and results counters are
//! printed as stored, never summed. Only formats `0x18C2D` and `0x18C37` are
//! accepted.

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fmt::{self, Display};
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use wrpl::blk::Value;
use wrpl::recording::{
    ContinuationBoundary, PartRole, Recording, RecordingPacket, StreamCompletion, StreamEvent,
    StreamOutcome,
};
use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{Limits, PacketType, mpi, payload};

fn main() -> ExitCode {
    match summarize(&mut io::stdout().lock()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("match_summary: {error}");
            ExitCode::FAILURE
        }
    }
}

enum TraversalEnd {
    Finished(StreamCompletion),
    SeekTarget(ContinuationBoundary),
    ReadError(wrpl::Error),
}

fn summarize(out: &mut impl Write) -> Result<(), Box<dyn std::error::Error>> {
    let paths: BTreeSet<_> = env::args_os().skip(1).map(PathBuf::from).collect();
    if paths.is_empty() {
        return Err("usage: match_summary <file.wrpl> [more-parts.wrpl ...]".into());
    }
    // Identical path arguments are coalesced. `Recording` rejects conflicting part numbers
    // and checks that every supplied file belongs to the same recording.
    let recording = Recording::from_paths(paths, Limits::default())?;
    let identity = recording.identity();
    let format = identity.version;
    if !matches!(format, FORMAT_18C2D | FORMAT_18C37) {
        return Err(format!("match summary is not verified for WRPL format {format:#x}").into());
    }

    let first_ordinary = recording
        .parts()
        .find(|part| part.role() != PartRole::SeekSnapshot);
    let source = if identity.is_server() {
        "server"
    } else {
        "client"
    };
    writeln!(
        out,
        "{source} replay | game {} | WRPL {format:#x}",
        identity.game_version
    )?;
    let header = first_ordinary.map(|part| part.header());
    let mission = header.map(|h| h.mission_name()).filter(|s| !s.is_empty());
    let level = header.map(|h| h.level()).filter(|s| !s.is_empty());
    writeln!(
        out,
        "Mission: {}",
        Available(mission.map(<[u8]>::escape_ascii))
    )?;
    writeln!(out, "Level: {}", Available(level.map(<[u8]>::escape_ascii)))?;

    // If part 0 is absent, count the reachable suffix rather than opening seek snapshots.
    let start = first_ordinary.map_or(0, |part| part.part_number());
    let mut stream = recording.stream_from(start);
    let mut visited = Vec::new();
    let mut counts = Counts::default();
    let end = loop {
        match stream.next_event() {
            Ok(Some(StreamEvent::PartStart(event))) => visited.push(event.part.part_number()),
            Ok(Some(StreamEvent::Packet(packet))) => counts.observe(packet, format),
            // Continuation is emitted before the target is opened. Do not follow a
            // malformed ordinary link into a seek snapshot, even to reach later parts.
            Ok(Some(StreamEvent::Continuation(link))) if link.to_role == PartRole::SeekSnapshot => {
                break TraversalEnd::SeekTarget(link);
            }
            Ok(Some(StreamEvent::StreamEnd(done))) => break TraversalEnd::Finished(done),
            Ok(Some(_)) => {}
            Ok(None) => return Err("traversal ended without a completion event".into()),
            Err(error) => break TraversalEnd::ReadError(error),
        }
    };
    drop(stream);

    let seek_parts: Vec<_> = recording
        .seek_snapshots()
        .map(|part| part.part_number())
        .collect();
    writeln!(out, "Parts supplied: {}", recording.part_count())?;
    writeln!(out, "Ordinary parts traversed: {visited:?}")?;
    writeln!(out, "Seek snapshots excluded: {seek_parts:?}")?;
    if start != 0 {
        writeln!(
            out,
            "Part 0 unavailable; traversal started at part {start}."
        )?;
    }
    match &end {
        TraversalEnd::Finished(done) => {
            let status = if start != 0
                || done.outcome != StreamOutcome::Completed
                || !done.unvisited_ordinary_parts.is_empty()
            {
                "incomplete"
            } else if done.is_clean_complete() {
                "complete"
            } else {
                "reached the end with anomalies"
            };
            writeln!(out, "Ordinary traversal: {status} ({:?})", done.outcome)?;
            if !done.unvisited_ordinary_parts.is_empty() {
                writeln!(
                    out,
                    "Unvisited ordinary parts: {:?}",
                    done.unvisited_ordinary_parts
                )?;
            }
            if !done.seek_anchors_missing.is_empty() {
                writeln!(
                    out,
                    "Missing seek snapshots: {:?}",
                    done.seek_anchors_missing
                )?;
            }
            for anomaly in done.anomalies.iter().take(8) {
                writeln!(out, "  {anomaly:?}")?;
            }
            let hidden = done.anomalies.len().saturating_sub(8) as u64 + done.omitted_anomalies;
            if hidden != 0 {
                writeln!(out, "  {hidden} more traversal anomalies")?;
            }
        }
        TraversalEnd::SeekTarget(link) => writeln!(
            out,
            "Ordinary traversal: incomplete (part {} points to seek snapshot {})",
            link.from_part, link.to_part
        )?,
        TraversalEnd::ReadError(error) => {
            writeln!(out, "Ordinary traversal: incomplete (read error: {error})")?
        }
    }

    if let Some((first, last)) = counts.clock_bounds {
        writeln!(
            out,
            "Observed recording duration: {:.3} s (explicit packet clock {first}–{last} ms)",
            f64::from(last - first) / 1000.0
        )?;
    } else {
        writeln!(
            out,
            "Observed recording duration: unavailable (no explicit packet timestamps)"
        )?;
    }
    if counts.packets.is_empty() {
        writeln!(
            out,
            "Packet and message counts: unavailable (no ordinary packets read)"
        )?;
    } else {
        writeln!(
            out,
            "Packets in traversed ordinary parts: {}",
            counts.packets.values().sum::<u64>()
        )?;
        for (kind, count) in counts.packets {
            match PacketType::from_raw(kind) {
                Some(packet_type) => writeln!(out, "  {packet_type:?} ({kind}): {count}")?,
                None => writeln!(out, "  Unknown ({kind}): {count}")?,
            }
        }
        writeln!(out, "Decoded chat messages: {}", counts.chat)?;
        counts.chat_errors.write(out, "Chat decode failures")?;
        writeln!(
            out,
            "Decoded UnitRespawn messages (not a vehicle spawn total): {}",
            counts.respawns
        )?;
        counts
            .respawn_errors
            .write(out, "UnitRespawn body decode failures")?;
        counts
            .envelope_errors
            .write(out, "Unclassifiable MPI envelopes")?;
    }
    write_player_results(out, &recording, &visited)?;
    out.flush()?;
    if let TraversalEnd::ReadError(error) = end {
        return Err(error.into());
    }
    Ok(())
}

#[derive(Default)]
struct Counts {
    packets: BTreeMap<u16, u64>,
    clock_bounds: Option<(u32, u32)>,
    chat: u64,
    respawns: u64,
    chat_errors: DecodeFailures,
    respawn_errors: DecodeFailures,
    envelope_errors: DecodeFailures,
}

impl Counts {
    fn observe(&mut self, entry: RecordingPacket<'_>, format: u32) {
        let packet = entry.packet;
        *self.packets.entry(packet.kind).or_default() += 1;
        if packet.has_timestamp {
            let time = packet.time_ms;
            let (first, last) = self.clock_bounds.unwrap_or((time, time));
            self.clock_bounds = Some((first.min(time), last.max(time)));
        }
        match packet.packet_type() {
            Some(PacketType::Chat) => match payload::chat(packet.payload) {
                Ok(_) => self.chat += 1,
                Err(error) => self.chat_errors.record(entry, error),
            },
            Some(PacketType::Mpi) => self.observe_mpi(entry, format),
            _ => {}
        }
    }

    fn observe_mpi(&mut self, entry: RecordingPacket<'_>, format: u32) {
        let envelope = match mpi::envelope(entry.packet.payload) {
            Ok(Some(envelope)) if envelope.message == mpi::id::UNIT_RESPAWN => envelope,
            Ok(_) => return,
            Err(error) => {
                self.envelope_errors.record(entry, error);
                return;
            }
        };
        match envelope.decode_for_format(format) {
            Ok(Some(mpi::Message::UnitRespawn(_))) => self.respawns += 1,
            Ok(_) => {}
            Err(error) => self.respawn_errors.record(entry, error),
        }
    }
}

#[derive(Default)]
struct DecodeFailures {
    failures: u64,
    first_failure: Option<(u16, u64, wrpl::Error)>,
}

impl DecodeFailures {
    fn record(&mut self, entry: RecordingPacket<'_>, error: wrpl::Error) {
        self.failures += 1;
        self.first_failure.get_or_insert((
            entry.provenance.part_number,
            entry.packet.offset,
            error,
        ));
    }

    fn write(&self, out: &mut impl Write, label: &str) -> io::Result<()> {
        if let Some((part, offset, error)) = &self.first_failure {
            writeln!(
                out,
                "  {label}: {}; first at part {part}, stream offset {offset}: {error}",
                self.failures
            )?;
        }
        Ok(())
    }
}

fn write_player_results(
    out: &mut impl Write,
    recording: &Recording<PathBuf>,
    visited: &[u16],
) -> io::Result<()> {
    let candidates: Vec<_> = recording
        .parts()
        .filter(|part| part.role() != PartRole::SeekSnapshot && part.has_results())
        .collect();
    // The results section can be repeated or precede the terminal part. Choose one
    // readable section with player rows; never merge rows or resolve their identities.
    for part in candidates.into_iter().rev() {
        let number = part.part_number();
        let results = recording.open_part(number).and_then(|replay| match replay {
            // As with packet traversal, use only parts that match the validated metadata.
            Some(mut replay)
                if replay.header().raw() == part.header().raw()
                    && replay.layout() == part.layout() =>
            {
                replay.results_blk()
            }
            Some(_) => Err(wrpl::Error::PartChanged { part: number }),
            None => Ok(None),
        });
        let blk = match results {
            Ok(Some(blk)) => blk,
            Ok(None) => continue,
            Err(error) => {
                writeln!(
                    out,
                    "Results DataBlock in part {number} unreadable: {error}"
                )?;
                continue;
            }
        };
        let root = blk.root();
        let mut players = root
            .blocks()
            .filter(|block| block.name() == Some(b"player"))
            .peekable();
        if players.peek().is_none() {
            continue;
        }
        let note = if visited.contains(&number) {
            ""
        } else {
            "; not traversed"
        };
        writeln!(out, "Player results (DataBlock in part {number}{note}):")?;
        for player in players {
            writeln!(out, "  {}", PlayerRow::from_block(player))?;
        }
        return Ok(());
    }
    writeln!(
        out,
        "Player results: unavailable (no readable results DataBlock with player rows)"
    )
}

/// One results `player` row. Each counter is read from exactly one DataBlock key:
/// `kills` is the scoreboard's aircraft-kill column, not a total; `groundKills`,
/// `navalKills`, `assists`, `captureZone`, `deaths` and `score` are reported as
/// stored. Counters are not summed: the native counters are not a proven disjoint
/// partition. A missing or differently typed key is `unavailable`, never zero.
#[derive(Default)]
struct PlayerRow<'a> {
    name: Option<&'a [u8]>,
    score: Option<i32>,
    air_kills: Option<i32>,
    ground_kills: Option<i32>,
    naval_kills: Option<i32>,
    assists: Option<i32>,
    zone_captures: Option<i32>,
    deaths: Option<i32>,
}

impl<'a> PlayerRow<'a> {
    fn from_block(player: wrpl::blk::Block<'a>) -> Self {
        let mut row = Self::default();
        for param in player.params() {
            let slot = match (param.name, param.value) {
                (b"name", Value::Str(value)) if !value.is_empty() => {
                    row.name = Some(value);
                    continue;
                }
                (b"score", Value::Int(value)) => (&mut row.score, value),
                (b"kills", Value::Int(value)) => (&mut row.air_kills, value),
                (b"groundKills", Value::Int(value)) => (&mut row.ground_kills, value),
                (b"navalKills", Value::Int(value)) => (&mut row.naval_kills, value),
                (b"assists", Value::Int(value)) => (&mut row.assists, value),
                (b"captureZone", Value::Int(value)) => (&mut row.zone_captures, value),
                (b"deaths", Value::Int(value)) => (&mut row.deaths, value),
                _ => continue,
            };
            *slot.0 = Some(slot.1);
        }
        row
    }
}

impl Display for PlayerRow<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "name={} | score={} | air kills={} | ground kills={} | naval kills={} \
             | assists={} | zone captures={} | deaths={}",
            Available(self.name.map(DisplayName)),
            Available(self.score),
            Available(self.air_kills),
            Available(self.ground_kills),
            Available(self.naval_kills),
            Available(self.assists),
            Available(self.zone_captures),
            Available(self.deaths),
        )
    }
}

/// Renders stored name bytes: valid UTF-8 is shown as text, invalid bytes as `\xNN`,
/// and control, bidirectional-override and other invisible format characters as
/// `\u{...}`, so names cannot drive the terminal or reorder the line. A literal
/// backslash is doubled to keep escapes unambiguous.
struct DisplayName<'a>(&'a [u8]);

impl Display for DisplayName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.0.utf8_chunks() {
            for c in chunk.valid().chars() {
                match c {
                    '\\' => f.write_str("\\\\")?,
                    c if is_unsafe_char(c) => write!(f, "\\u{{{:x}}}", u32::from(c))?,
                    c => fmt::Write::write_char(f, c)?,
                }
            }
            for byte in chunk.invalid() {
                write!(f, "\\x{byte:02x}")?;
            }
        }
        Ok(())
    }
}

fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{180e}'
                | '\u{200b}'..='\u{200f}'
                | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{034f}'
                | '\u{115f}'
                | '\u{1160}'
                | '\u{17b4}'
                | '\u{17b5}'
                | '\u{3164}'
                | '\u{fe00}'..='\u{fe0f}'
                | '\u{feff}'
                | '\u{ffa0}'
                | '\u{fff9}'..='\u{fffc}'
                | '\u{1d173}'..='\u{1d17a}'
                | '\u{e0000}'..='\u{e0fff}'
        )
}

struct Available<T>(Option<T>);

impl<T: Display> Display for Available<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            Some(value) => value.fmt(f),
            None => f.write_str("unavailable"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn varint(out: &mut Vec<u8>, mut v: usize) {
        while v >= 0x80 {
            out.push(v as u8 | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
    }

    /// Plain binary DataBlock `{ player { params } }` per docs/format/datablock.md.
    /// `params` are (name, type, raw value); string values index `data`.
    fn results_blk(names: &[&str], data: &[u8], params: &[(u32, u8, u32)]) -> wrpl::blk::Blk {
        let mut out = vec![1];
        let map: Vec<u8> = names.iter().flat_map(|n| n.bytes().chain([0])).collect();
        varint(&mut out, names.len());
        varint(&mut out, map.len());
        out.extend(map);
        varint(&mut out, 2);
        varint(&mut out, params.len());
        varint(&mut out, data.len());
        out.extend_from_slice(data);
        for &(name, ty, value) in params {
            out.extend((name | u32::from(ty) << 24).to_le_bytes());
            out.extend(value.to_le_bytes());
        }
        // Root (unnamed, one child starting at block 1), then `player` (name id 0).
        out.extend([0, 0, 1, 1]);
        varint(&mut out, 1);
        varint(&mut out, params.len());
        out.push(0);
        wrpl::blk::decode(&out, &Limits::default()).unwrap()
    }

    #[test]
    fn reports_each_counter_from_its_own_key() {
        // Invented row. Distinct values show that each column reads its own key.
        let names = [
            "player",
            "name",
            "kills",
            "groundKills",
            "assists",
            "captureZone",
            "deaths",
            "score",
            "navalKills",
            "humanKills",
        ];
        let int = |name, v: i32| (name, 2, v as u32);
        let blk = results_blk(
            &names,
            "Tester\u{417}#1\0".as_bytes(),
            &[
                (1, 1, 0),
                int(2, 1),
                int(3, 4),
                int(4, 2),
                int(5, 0),
                int(6, 3),
                int(7, 1520),
                (8, 3, 1.0f32.to_bits()), // wrong type: not a naval-kill count
                int(9, 6),                // not reported
            ],
        );
        let player = blk.root().blocks().next().unwrap();
        assert_eq!(
            PlayerRow::from_block(player).to_string(),
            "name=Tester\u{417}#1 | score=1520 | air kills=1 | ground kills=4 \
             | naval kills=unavailable | assists=2 | zone captures=0 | deaths=3"
        );
    }

    #[test]
    fn missing_keys_are_unavailable_not_zero() {
        let blk = results_blk(&["player", "kills", "name"], b"\0", &[(1, 2, 0), (2, 1, 0)]);
        let player = blk.root().blocks().next().unwrap();
        assert_eq!(
            PlayerRow::from_block(player).to_string(),
            "name=unavailable | score=unavailable | air kills=0 | ground kills=unavailable \
             | naval kills=unavailable | assists=unavailable | zone captures=unavailable \
             | deaths=unavailable"
        );
    }

    #[test]
    fn names_keep_utf8_and_escape_unsafe_bytes() {
        let show = |bytes: &[u8]| DisplayName(bytes).to_string();
        assert_eq!(show("Pilot".as_bytes()), "Pilot");
        assert_eq!(
            show("Ace\u{417}#1 ✈ 日本".as_bytes()),
            "Ace\u{417}#1 ✈ 日本"
        );
        assert_eq!(show(b"a\xffb\xe2\x82"), "a\\xffb\\xe2\\x82");
        assert_eq!(
            show(b"\x1b[31mx\x07\r\n\t"),
            "\\u{1b}[31mx\\u{7}\\u{d}\\u{a}\\u{9}"
        );
        assert_eq!(show("\u{9b}2J".as_bytes()), "\\u{9b}2J");
        assert_eq!(
            show("a\u{202e}b\u{2066}\u{200b}".as_bytes()),
            "a\\u{202e}b\\u{2066}\\u{200b}"
        );
        assert_eq!(show(b"a\\x41"), "a\\\\x41");
        assert_eq!(
            show("a\u{3164}\u{fe0f}\u{e0041}".as_bytes()),
            "a\\u{3164}\\u{fe0f}\\u{e0041}"
        );
    }
}
