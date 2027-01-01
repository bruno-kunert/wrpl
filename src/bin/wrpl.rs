//! Offline command-line inspector for WRPL recordings.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use wrpl::bits::BitBlock;
use wrpl::version::{FORMAT_18C2D, FORMAT_18C37};
use wrpl::{
    Limits, Packet, PacketType, Replay, aircraft, damage_model, ecs, ground_sync, mpi, payload,
};

const USAGE: &str = "\
usage:
  wrpl info <file.wrpl>          header fields and section ranges
  wrpl settings <file.wrpl>      decoded settings DataBlock
  wrpl packets <file.wrpl>       packet totals per packet type
  wrpl dump [--raw] <file.wrpl>  one line per packet (--raw: first 32 payload bytes)
  wrpl coverage <file|dir>...    decoding coverage of one or more recordings
  wrpl --help

Coverage orders each recording by header part number and reports ambiguous or
incomplete recordings without silently joining them. Settings and raw output
can contain recording data that is not safe to share.";

const COMMANDS: [&str; 5] = ["info", "settings", "packets", "dump", "coverage"];

fn main() -> ExitCode {
    // Paths are handled as `&str` throughout, so reject non-UTF-8 arguments
    // instead of panicking in `std::env::args`.
    let Some(args) = std::env::args_os()
        .map(|arg| arg.into_string().ok())
        .collect::<Option<Vec<String>>>()
    else {
        return usage_error("arguments must be valid UTF-8");
    };
    if matches!(
        args.as_slice(),
        [_, flag] if matches!(flag.as_str(), "-h" | "--help" | "help")
    ) {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let (cmd, paths) = match args.as_slice() {
        [_, cmd, paths @ ..] => (cmd.as_str(), paths),
        _ => return usage_error("missing command"),
    };
    if !COMMANDS.contains(&cmd) {
        return usage_error(&format!("unknown command {cmd:?}"));
    }
    let Some(path) = paths.first().map(String::as_str) else {
        return usage_error(&format!("missing file argument for {cmd:?}"));
    };
    let (result, error_path) = match (cmd, paths) {
        ("info", [_]) => (info(path), path),
        ("settings", [_]) => (settings(path), path),
        ("packets", [_]) => (packets(path, PacketOutput::Summary), path),
        ("dump", [flag, file]) if flag == "--raw" => {
            (packets(file, PacketOutput::Raw), file.as_str())
        }
        ("dump", [file]) if file != "--raw" => (packets(path, PacketOutput::Metadata), path),
        ("coverage", _) => (coverage(paths), path),
        _ => return usage_error(&format!("wrong arguments for {cmd:?}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            if cmd == "coverage" {
                eprintln!("{e}");
            } else {
                eprintln!("{error_path}: {e}");
            }
            ExitCode::FAILURE
        }
    }
}

fn usage_error(message: &str) -> ExitCode {
    eprintln!("{message}\n\n{USAGE}");
    ExitCode::from(2)
}

fn open(path: impl AsRef<Path>) -> wrpl::Result<Replay<BufReader<File>>> {
    Replay::open(BufReader::new(File::open(path)?), Limits::default())
}

fn info(path: &str) -> wrpl::Result<()> {
    let r = open(path)?;
    let h = r.header();
    let s = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let support = h.support();
    println!(
        "version        {:#x} ({:?} validation, {:?} payload decoding)",
        h.version(),
        support.validation,
        support.payload
    );
    println!("level          {}", s(h.level()));
    println!("mission_file   {}", s(h.mission_file()));
    println!("mission_name   {}", s(h.mission_name()));
    println!("environment    {}", s(h.environment()));
    println!("weather        {}", s(h.weather()));
    println!("loc_name       {}", s(h.loc_name()));
    println!("part_number    {}", h.part_number());
    println!("segment_sec    {}", h.segment_length_sec());
    println!(
        "recorder       {}",
        if h.is_server() { "server" } else { "client" }
    );
    println!("num_players    {}", h.num_players());
    println!("start_time     {}", h.start_time());
    println!("time_limit     {}", h.time_limit());
    println!("score_limit    {}", h.score_limit());
    println!("max_respawns   {}", h.max_respawns());
    println!("game_mode      {}", h.game_mode());
    println!("game_version   {}", h.game_version());
    println!("settings       {:?}", r.layout().settings);
    println!("stream         {:?}", r.layout().stream);
    println!("results        {:?}", r.layout().results);
    Ok(())
}

fn settings(path: &str) -> wrpl::Result<()> {
    let mut out = std::io::stdout().lock();
    match open(path)?.settings_blk()? {
        Some(blk) => {
            write!(out, "{blk}")?;
            if !blk.trailing().is_empty() {
                writeln!(out, "# {} trailing bytes after BLK", blk.trailing().len())?;
            }
        }
        None => writeln!(out, "# no settings BLK")?,
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PacketOutput {
    Summary,
    Metadata,
    Raw,
}

fn packets(path: &str, mode: PacketOutput) -> wrpl::Result<()> {
    let mut reader = open(path)?.packets()?;
    let compression = reader.compression();
    let mut stats: BTreeMap<u16, (u64, u64)> = BTreeMap::new();
    let mut out = std::io::stdout().lock();
    let (mut count, mut first, mut last) = (0u64, None, 0u32);
    while let Some(p) = reader.next_packet()? {
        count += 1;
        first.get_or_insert(p.time_ms);
        last = p.time_ms;
        let e = stats.entry(p.kind).or_default();
        e.0 += 1;
        e.1 += p.payload.len() as u64;
        if mode != PacketOutput::Summary {
            write!(
                out,
                "{:>10} {:>8}ms {:>3} {:>6}",
                p.offset,
                p.time_ms,
                p.kind,
                p.payload.len(),
            )?;
            if mode == PacketOutput::Raw {
                write!(out, " {}", hex(&p.payload[..p.payload.len().min(32)]))?;
            }
            writeln!(out)?;
        }
    }
    writeln!(
        out,
        "compression {compression:?}, {count} packets, {} decompressed bytes, time {}..{} ms",
        reader.offset(),
        first.unwrap_or(0),
        last
    )?;
    for (kind, (n, bytes)) in stats {
        let name = PacketType::from_raw(kind).map_or_else(|| "?".into(), |t| format!("{t:?}"));
        writeln!(
            out,
            "  type {kind:>3} {name:<16} {n:>8} packets {bytes:>10} payload bytes"
        )?;
    }
    Ok(())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// What a non-decoded logical bit is (see docs/architecture.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Cat {
    /// Inside a structure that decoded, skipped by length or extent without
    /// being interpreted.
    Opaque,
    /// No decoder for the packet type, format version, message class or
    /// embedded variant.
    Unsupported,
    /// A decoder rejected the data.
    Malformed,
}

/// Logical accounting of one packet, in bits. Reused across packets.
/// Logical bits are the payload bits with its compressed block (at most one
/// per packet) replaced by the decompressed bits. Each logical bit is
/// counted once: as decoded (typed fields and framing), padding, or in one
/// item.
#[derive(Debug, Default)]
struct Logical {
    wire: u64,
    /// Compressed block: (codec, wire bits, decompressed bits).
    block: Option<(&'static str, u64, u64)>,
    /// Nested packed DataBlocks: (count, compressed frame bits, expanded bits).
    blks: (u64, u64, u64),
    padding: u64,
    /// (category, label, key, bits).
    items: Vec<(Cat, &'static str, u32, u64)>,
    /// The packet is unsupported or malformed as a whole.
    whole: bool,
    /// Type 4: (object category, message id, body is field-table-shaped),
    /// for the per-message table of `wrpl coverage`.
    mpi: Option<(u8, u16, bool)>,
}

impl Logical {
    fn reset(&mut self, wire_bytes: usize) {
        self.wire = wire_bytes as u64 * 8;
        self.block = None;
        self.blks = (0, 0, 0);
        self.padding = 0;
        self.items.clear();
        self.whole = false;
        self.mpi = None;
    }

    fn add(&mut self, cat: Cat, label: &'static str, key: u32, bits: u64) {
        if bits > 0 {
            self.items.push((cat, label, key, bits));
        }
    }

    /// Records an item even when `bits == 0` so zero-body unsupported or
    /// malformed messages remain visible in diagnostics without changing
    /// bit-level accounting invariants.
    fn add_always(&mut self, cat: Cat, label: &'static str, key: u32, bits: u64) {
        self.items.push((cat, label, key, bits));
    }

    /// Records that `wire_bytes` of the payload are a `codec` block whose
    /// `logical_bytes` decompressed bytes the decoder walked.
    fn expand(&mut self, codec: &'static str, wire_bytes: u64, logical_bytes: u64) {
        self.block = Some((codec, wire_bytes * 8, logical_bytes * 8));
    }

    /// Marks the whole packet (its wire bits: a failed or absent decoder
    /// gives no trustworthy decompressed size) as one item, dropping
    /// partial results.
    fn set_whole(&mut self, cat: Cat, label: &'static str, key: u32) {
        self.block = None;
        self.blks = (0, 0, 0);
        self.padding = 0;
        self.items.clear();
        self.items.push((cat, label, key, self.wire));
        self.whole = true;
    }

    /// Logical bits. `None` if the compressed block exceeds the payload.
    fn bits(&self) -> Option<u64> {
        let outer = match self.block {
            None => self.wire,
            Some((_, w, l)) => self.wire.checked_sub(w)?.checked_add(l)?,
        };
        outer.checked_sub(self.blks.1)?.checked_add(self.blks.2)
    }

    /// Decoded bits. `None` if padding and items exceed the logical size
    /// (an accounting error, reported as an invariant violation).
    fn decoded(&self) -> Option<u64> {
        let mut rest = self.bits()?.checked_sub(self.padding)?;
        for i in &self.items {
            rest = rest.checked_sub(i.3)?;
        }
        Some(rest)
    }

    /// Bits after the last decoded record of a byte-aligned structure: the
    /// bits up to the next byte boundary are padding, whole bytes after it
    /// were not read (opaque).
    fn trailing(&mut self, label: &'static str, key: u32, bits: u64) {
        self.padding += bits % 8;
        self.add(Cat::Opaque, label, key, bits / 8 * 8);
    }
}

/// Key of a type-4 message in the inventory: category and message id.
fn mpi_key(e: &mpi::Envelope<'_>) -> u32 {
    u32::from(e.object.category()) << 16 | u32::from(e.message)
}

/// Payload bytes of `p` parsed by this crate into typed fields (meanings may
/// still be unknown): `None` = no decoder for the type (or format version),
/// `Some(Ok(n))` = decoder succeeded, `n` excluding opaque blocks (length-skipped
/// or undecoded data). `Some(Err(()))` = decoder failed. This is the
/// historical wire metric and is kept unchanged. `lg` receives the logical
/// accounting of the same pass.
fn parsed_bytes(
    p: &Packet<'_>,
    version: u32,
    ecs: &mut EcsState,
    lg: &mut Logical,
) -> Option<Result<u64, ()>> {
    lg.reset(p.payload.len());
    let all = p.payload.len() as u64;
    let ok = |b: bool| if b { Ok(all) } else { Err(()) };
    let Some(kind) = p.packet_type() else {
        lg.set_whole(Cat::Unsupported, "unknown packet type", u32::from(p.kind));
        return None;
    };
    let result = match kind {
        PacketType::Mpi => mpi_parsed(p.payload, version, ecs, lg),
        _ if version != FORMAT_18C2D
            && !(version == FORMAT_18C37
                && matches!(
                    kind,
                    PacketType::AircraftSmall
                        | PacketType::Chat
                        | PacketType::Ecs
                        | PacketType::ReplayHeaderInfo
                        | PacketType::EndMarker
                        | PacketType::StartMarker
                        | PacketType::NextSegment
                )) =>
        {
            None
        }
        PacketType::EndMarker | PacketType::StartMarker => Some(ok(p.payload.is_empty())),
        PacketType::NextSegment => Some(ok(payload::next_segment(p.payload).is_ok())),
        PacketType::Chat => Some(match payload::chat(p.payload) {
            Ok(c) => {
                lg.padding += u64::from(c.padding_bits);
                Ok(all)
            }
            Err(_) => Err(()),
        }),
        PacketType::ReplayHeaderInfo => Some(match payload::msg_id_sync(p.payload) {
            Ok(sync) => {
                if sync == payload::MsgIdSync::Unchanged {
                    // The reader stops after the 0xFFFF count.
                    let rest = (all - 2) * 8;
                    lg.add(Cat::Opaque, "type-8 bytes after the 0xFFFF count", 0, rest);
                }
                ecs.classes = ecs::MessageClasses::from_sync(&sync);
                Ok(all)
            }
            Err(_) => {
                // The table is per part: never resolve ids through another part's.
                ecs.classes = None;
                Err(())
            }
        }),
        PacketType::AircraftSmall => {
            let Ok(mut units) = aircraft::decode_for_format(p.payload, version) else {
                return Some(malformed(lg, "aircraft payload", 0));
            };
            let mut wire_opaque = 0u64;
            for u in units.by_ref() {
                match u {
                    Ok(u) => {
                        if version == FORMAT_18C37 {
                            lg.padding += u
                                .body
                                .as_ref()
                                .map_or(0, |b| u64::from(b.controls_padding_bits));
                        }
                        if let Some((block, mut locks)) =
                            u.body.and_then(|b| b.length_block.zip(b.guidance_locks()))
                        {
                            let mut block_failed = false;
                            for slot in &mut locks {
                                match slot {
                                    Ok(s) => match s.lock {
                                        aircraft::GuidanceLockValue::Decoded(_) => {}
                                        aircraft::GuidanceLockValue::Unsupported {
                                            tag,
                                            remaining,
                                        } => {
                                            wire_opaque += remaining.len();
                                            lg.add_always(
                                                Cat::Unsupported,
                                                "aircraft guidance-lock tag",
                                                u32::from(tag),
                                                remaining.len(),
                                            );
                                        }
                                    },
                                    Err(_) => {
                                        block_failed = true;
                                        break;
                                    }
                                }
                            }
                            if block_failed || locks.finish().is_err() {
                                wire_opaque += block.len();
                                lg.add(Cat::Malformed, "aircraft length block", 0, block.len());
                            }
                        }
                    }
                    Err(_) => return Some(malformed(lg, "aircraft unit", 0)),
                }
            }
            Some(match units.finish() {
                Ok(t) => {
                    let tail = u64::from(t.padding_bits);
                    lg.trailing("aircraft grid unread bytes", 0, tail);
                    Ok(all.saturating_sub((wire_opaque + tail / 8 * 8).div_ceil(8)))
                }
                _ => malformed(lg, "aircraft tail", 0),
            })
        }
        PacketType::Ecs => {
            let message = matches!(
                p.payload.first(),
                Some(&(ecs::kind::ENTITY_MSG | ecs::kind::ENTITY_MSG_COMPRESSED))
            );
            // The id width comes from this part's type-8 table. Decode only
            // when it is the width the decoders are established for.
            let width = ecs.classes.as_ref().map(ecs::MessageClasses::id_bits);
            if message && width != Some(ecs::OBSERVED_MESSAGE_ID_BITS) {
                lg.set_whole(
                    Cat::Unsupported,
                    "type-6 message-id width",
                    width.unwrap_or(0),
                );
                return None;
            }
            match ecs_opaque_bits(p.payload, version, ecs, lg) {
                Ok(bits) => Some(Ok(all.saturating_sub(bits.div_ceil(8)))),
                Err(wrpl::Error::UnsupportedLayout(_)) => {
                    let kind = p.payload.first().map_or(0, |&b| u32::from(b));
                    lg.set_whole(Cat::Unsupported, "type-6 packet kind", kind);
                    None
                }
                Err(_) => Some(Err(())),
            }
        }
        _ => None,
    };
    match result {
        None if !lg.whole => lg.set_whole(
            Cat::Unsupported,
            "packet type or format version",
            u32::from(p.kind),
        ),
        Some(Err(())) if !lg.whole => lg.set_whole(Cat::Malformed, "packet", u32::from(p.kind)),
        _ => {}
    }
    result
}

fn malformed(lg: &mut Logical, label: &'static str, key: u32) -> Result<u64, ()> {
    lg.set_whole(Cat::Malformed, label, key);
    Err(())
}

/// Raw (game-skipped) field bits of a field-table message.
fn raw_field_bits(other: &[(u8, mpi::Value<'_>)]) -> u64 {
    other
        .iter()
        .map(|(_, v)| match v {
            mpi::Value::Raw { len_bits, .. } => *len_bits,
            _ => 0,
        })
        .sum()
}

/// Accounts for one already framed DataBlock and returns its undecoded wire bits.
fn account_blk(
    b: ecs::StorageBlk<'_>,
    limits: &Limits,
    lg: &mut Logical,
    label: &'static str,
    key: u32,
) -> u64 {
    match b.decode(limits) {
        Ok(None) => 0,
        Ok(Some(blk)) => {
            let a = blk.byte_accounting();
            lg.padding += a.padding as u64 * 8;
            let opaque = a.opaque as u64 * 8;
            lg.add(Cat::Opaque, label, key, opaque);
            if blk.format() == wrpl::blk::Format::Zstd {
                let frame = b.data().len() - 32; // format byte + u24 length
                lg.blks.0 += 1;
                lg.blks.1 += frame;
                lg.blks.2 += a.body as u64 * 8;
                if opaque > 0 { frame } else { 0 }
            } else {
                opaque
            }
        }
        Err(e) => {
            // The game's loader rejects param types outside 1..=13, all of which are decoded: such
            // a BLK is invalid.
            let cat = match e {
                wrpl::Error::BlkUnsupportedFormat(_) => Cat::Unsupported,
                _ => Cat::Malformed,
            };
            let n = b.data().len();
            lg.add(cat, label, key, n);
            n
        }
    }
}

fn mpi_parsed(
    payload: &[u8],
    version: u32,
    ecs: &mut EcsState,
    lg: &mut Logical,
) -> Option<Result<u64, ()>> {
    let all = payload.len() as u64;
    let e = match mpi::envelope(payload) {
        Ok(Some(e)) => e,
        Ok(None) => {
            // Bounded and never interpreted, not a missing decoder.
            lg.set_whole(Cat::Opaque, "type-4 object 0xFFFF (ignored by the game)", 0);
            return None;
        }
        Err(_) => return Some(malformed(lg, "type-4 envelope", 0)),
    };
    let key = mpi_key(&e);
    let category = e.object.category();
    if e.message == 0xFFFF {
        lg.mpi = Some((category, e.message, false));
        lg.add(
            Cat::Opaque,
            "type-4 message 0xFFFF (ignored by the game)",
            key,
            e.body.len() as u64 * 8,
        );
        return Some(Ok(all - e.body.len() as u64));
    }
    let raw = "type-4 raw field-table field";
    // Also used for the shape diagnostic. A matching field table is not
    // proof that the message uses that framing.
    let legacy = version == FORMAT_18C2D;
    let (decoded, padding) = if legacy {
        let table = mpi::FieldTable::parse(e.body).ok();
        (
            mpi_legacy_message(&e, table.as_ref()),
            table.as_ref().map(mpi::FieldTable::padding_bits),
        )
    } else {
        match e.decode_for_format_with_padding(version) {
            Ok((message, padding)) => (Ok(message), padding),
            Err(error) => (Err(error), None),
        }
    };
    lg.mpi = Some((category, e.message, padding.is_some()));
    let table_padding = || padding.unwrap_or_default();
    Some(match decoded {
        Ok(Some(mpi::Message::GroundSync(g))) => {
            match ground_sync_opaque(&g, &mut ecs.ground, false, key, lg) {
                Ok((wire_opaque, state_padding)) => {
                    lg.padding += g.padding_bits() + state_padding;
                    Ok(all.saturating_sub(wire_opaque.div_ceil(8)))
                }
                Err(()) => {
                    // A rejected packet may already have overwritten one or more
                    // bases. Do not resolve later deltas against that history.
                    ecs.ground = ground_sync::History::new(&ecs.limits);
                    malformed(lg, "type-4 message", key)
                }
            }
        }
        Ok(Some(mpi::Message::ClientGroundSync(g))) => {
            match ground_sync_opaque(&g, &mut ecs.client_ground, true, key, lg) {
                Ok((wire_opaque, state_padding)) => {
                    lg.padding += g.padding_bits() + state_padding;
                    Ok(all.saturating_sub(wire_opaque.div_ceil(8)))
                }
                Err(()) => {
                    // A rejected packet may already have overwritten one or more
                    // bases. Reset only the F073 history, leaving F074 intact.
                    ecs.client_ground = ground_sync::History::new(&ecs.limits);
                    malformed(lg, "type-4 message", key)
                }
            }
        }
        Ok(Some(mpi::Message::ProjectileSync(s))) => match projectile_sync_opaque(&s, key, lg) {
            Ok(wire_opaque) => {
                lg.padding += s.padding_bits();
                Ok(all.saturating_sub(wire_opaque.div_ceil(8)))
            }
            Err(()) => malformed(lg, "type-4 message", key),
        },
        Ok(Some(mpi::Message::Reflectables(r))) => {
            match reflectables_opaque(&r, version, ecs, lg) {
                Ok(wire_opaque) => Ok(all - wire_opaque),
                Err(()) => malformed(lg, "type-4 message", key),
            }
        }
        Ok(Some(mpi::Message::Replicas(r))) => match replicas_opaque(&r, version, ecs, lg) {
            Ok(wire_opaque) => Ok(all - wire_opaque),
            Err(()) => malformed(lg, "type-4 message", key),
        },
        Ok(Some(mpi::Message::F0cc(m))) => {
            lg.add(Cat::Opaque, raw, key, m.raw_bits());
            lg.padding += table_padding();
            Ok(all - m.raw_bits().div_ceil(8))
        }
        Ok(Some(mpi::Message::GunAngles(m))) => {
            lg.add(Cat::Opaque, raw, key, m.raw_bits());
            lg.padding += table_padding();
            Ok(all - m.raw_bits().div_ceil(8))
        }
        Ok(Some(mpi::Message::GunnerTarget(m))) => {
            let bits = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::ShellEffect(m))) => {
            let bits = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::AirExplosionEffect(m))) => {
            let bits = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::RunTriggerAction(m))) => {
            let bits = m.raw_bits();
            let remaining = m.parameters.map_or(0, |b| {
                account_blk(b, &ecs.limits, lg, "trigger action DataBlock", key)
            });
            // A filter that is not a whole number of unit ids is a form
            // without a decoder. The other raw bits are unknown fields.
            let filter = m
                .filter
                .filter(|f| f.len() % 16 != 0)
                .map_or(0, |f| f.len());
            lg.add(Cat::Unsupported, "trigger filter length", key, filter);
            lg.add(Cat::Opaque, raw, key, bits - filter);
            lg.padding += m.padding_bits();
            Ok(all - (bits + remaining).div_ceil(8))
        }
        Ok(Some(mpi::Message::AircraftContactEffects(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        Ok(Some(
            mpi::Message::AircraftRpm(_)
            | mpi::Message::UnitRepair
            | mpi::Message::UnitRearm
            | mpi::Message::UnitRefuel
            | mpi::Message::CaptureZoneReset
            | mpi::Message::RespawnBaseDestroyed
            | mpi::Message::RespawnBaseResurrected
            | mpi::Message::GroundSimpleDeath
            | mpi::Message::UnitDead
            | mpi::Message::Bailout
            | mpi::Message::FriendlyFireWarning
            | mpi::Message::AirfieldServiceReady
            | mpi::Message::PostImpactNotice
            | mpi::Message::FadeToDebriefing
            | mpi::Message::AreaEffects(_)
            | mpi::Message::ReplayFloatBank(_),
        )) => Ok(all),
        Ok(Some(
            mpi::Message::AmmoCount(mpi::AmmoCount { other, .. })
            | mpi::Message::HitDirection(mpi::HitDirection { other, .. })
            | mpi::Message::ExplosionHit(mpi::ExplosionHit { other, .. })
            | mpi::Message::EffectiveHits(mpi::EffectiveHits { other, .. })
            | mpi::Message::WeaponGroupOn(mpi::WeaponGroup { other, .. })
            | mpi::Message::WeaponGroupOff(mpi::WeaponGroup { other, .. })
            | mpi::Message::AircraftPartEffect(mpi::AircraftPartEffect { other, .. })
            | mpi::Message::AircraftPartBreak(mpi::AircraftPartBreak { other, .. })
            | mpi::Message::GroundWeaponGroupAction(mpi::GroundWeaponGroupAction { other, .. })
            | mpi::Message::UnitSingleShot(mpi::UnitSingleShot { other, .. })
            | mpi::Message::UnitWeaponMisfire(mpi::UnitWeaponMisfire { other, .. })
            | mpi::Message::UnitRespawn(mpi::UnitRespawn { other, .. })
            | mpi::Message::UnitWeaponReset(mpi::UnitWeaponReset { other, .. })
            | mpi::Message::UnitDelayedStatus(mpi::UnitDelayedStatus { other, .. })
            | mpi::Message::UnitPositionMarker(mpi::UnitPositionMarker { other, .. })
            | mpi::Message::UnitDetected(mpi::UnitDetected { other, .. })
            | mpi::Message::PartDamageNotice(mpi::PartDamageNotice { other, .. })
            | mpi::Message::PlayerPositionMarker(mpi::PlayerPositionMarker { other, .. })
            | mpi::Message::GunnerAim(mpi::GunnerAim { other, .. })
            | mpi::Message::GunnerAimAlternate(mpi::GunnerAim { other, .. })
            | mpi::Message::ScoutingResult(mpi::ScoutingResult { other, .. })
            | mpi::Message::RespawnBaseReset(mpi::RespawnBaseReset { other, .. })
            | mpi::Message::GroundPartDamage(mpi::GroundPartDamage { other, .. })
            | mpi::Message::GroundExplosionVectors(mpi::GroundExplosionVectors { other, .. })
            | mpi::Message::GroundDeathDetails(mpi::GroundDeathDetails { other, .. })
            | mpi::Message::GroundDamageSequence(mpi::GroundDamageSequence { other, .. })
            | mpi::Message::GroundWeaponMemberAction(mpi::GroundWeaponMemberAction { other, .. })
            | mpi::Message::ReplayNotice(mpi::ReplayNotice { other, .. })
            | mpi::Message::ReplayCameraState(mpi::ReplayCameraState { other, .. })
            | mpi::Message::ReplayLocalPlayer(mpi::ReplayLocalPlayer { other, .. })
            | mpi::Message::ArmyMapPoint(mpi::ArmyMapPoint { other, .. })
            | mpi::Message::WeaponGroupStreamToggle(mpi::WeaponGroupStreamToggle { other, .. })
            | mpi::Message::OrderRequestResult(mpi::OrderRequestResult { other, .. })
            | mpi::Message::PlayerStringNotice(mpi::PlayerStringNotice { other, .. })
            | mpi::Message::EconUpdateModification(mpi::EconUpdateModification { other, .. })
            | mpi::Message::EconInitAmmo(mpi::EconInitAmmo { other, .. })
            | mpi::Message::UnitWinchDetach(mpi::UnitWinchDetach { other, .. })
            | mpi::Message::AircraftDestructionEffect(mpi::AircraftDestructionEffect {
                other, ..
            })
            | mpi::Message::AircraftDeathPosition(mpi::AircraftDeathPosition { other, .. })
            | mpi::Message::AircraftIndexedDamageEffect(mpi::AircraftIndexedDamageEffect {
                other,
                ..
            })
            | mpi::Message::AircraftControlGroups(mpi::AircraftControlGroups { other, .. })
            | mpi::Message::GunReloaded(mpi::GunReloaded { other, .. })
            | mpi::Message::TriggerReloadSchedule(mpi::TriggerReloadSchedule { other, .. })
            | mpi::Message::GroupedDamageEffect(mpi::GroupedDamageEffect { other, .. })
            | mpi::Message::UnitTargetSelection(mpi::UnitTargetSelection { other, .. })
            | mpi::Message::UnitHitEvent(mpi::UnitHitEvent { other, .. })
            | mpi::Message::GroundKillEffect(mpi::GroundKillEffect { other, .. })
            | mpi::Message::GroundModelAction(mpi::GroundModelAction { other, .. })
            | mpi::Message::SpecialHitEvent(mpi::SpecialHitEvent { other, .. })
            | mpi::Message::UnitAttachedEffect(mpi::UnitAttachedEffect { other, .. })
            | mpi::Message::AirfieldServiceCompleted(mpi::AirfieldServiceCompleted { other, .. })
            | mpi::Message::GroundIndexedDamageEffect(mpi::GroundIndexedDamageEffect {
                other, ..
            })
            | mpi::Message::CrewHit(mpi::CrewHit { other, .. })
            | mpi::Message::ArtilleryOrder(mpi::ArtilleryOrder { other, .. })
            | mpi::Message::GroundAimAxis1(mpi::GroundAimAxis { other, .. })
            | mpi::Message::GroundAimAxis2(mpi::GroundAimAxis { other, .. })
            | mpi::Message::HeavyDamageEffectA(mpi::HeavyVehicleDamageEffect { other, .. })
            | mpi::Message::HeavyDamageEffectB(mpi::HeavyVehicleDamageEffect { other, .. })
            | mpi::Message::UnitSlotAction(mpi::UnitSlotAction { other, .. })
            | mpi::Message::GroundModelState(mpi::GroundModelState { other, .. })
            | mpi::Message::IndexedEffectPoint(mpi::IndexedEffectPoint { other, .. })
            | mpi::Message::GroundWeaponState(mpi::GroundWeaponState { other, .. }),
        )) => {
            let bits = other.iter().map(|(_, b)| b.len()).sum::<u64>();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::IndicatorValues(m))) => {
            let bits = m.other.iter().map(|(_, b)| b.len()).sum::<u64>();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding() + m.padding_bits();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::TimedEffects(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        Ok(Some(mpi::Message::VisualTorpedoes(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        Ok(Some(mpi::Message::StartGame(m))) => {
            let bits = m.other.iter().map(|(_, b)| b.len()).sum::<u64>();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding() + m.padding_bits();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::HudHint(m))) => {
            let bits = m.other.iter().map(|(_, b)| b.len()).sum::<u64>();
            lg.add(Cat::Opaque, raw, key, bits);
            let remaining = m.parameters.map_or(0, |b| {
                account_blk(b, &ecs.limits, lg, "HUD hint DataBlock", key)
            });
            lg.padding += table_padding();
            Ok(all - (bits + remaining).div_ceil(8))
        }
        Ok(Some(mpi::Message::UnitResync(m))) => {
            let bits = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::TargetIndicators(m))) => {
            let bits = m.raw_bits();
            let values = m.unsupported_values.map_or(0, |v| v.len());
            lg.add(
                Cat::Unsupported,
                "target-indicator value count",
                key,
                values,
            );
            lg.add(Cat::Opaque, raw, key, bits - values);
            lg.padding += m.padding_bits();
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::WeatherState(m))) => {
            let remaining: u64 = [m.current, m.target]
                .into_iter()
                .flatten()
                .map(|b| account_blk(b, &ecs.limits, lg, "weather DataBlock", key))
                .sum();
            lg.add(Cat::Opaque, raw, key, m.raw_bits());
            lg.padding += m.padding_bits();
            Ok(all - (m.raw_bits() + remaining).div_ceil(8))
        }
        Ok(Some(mpi::Message::TerrainDeformation(m))) => {
            let checked = m.patches(&mut ecs.buf, &ecs.limits).and_then(|p| {
                p.validate()?;
                Ok(p.bytes().len() as u64)
            });
            let Ok(size) = checked else {
                return Some(malformed(lg, "type-4 terrain patch stream", key));
            };
            let compressed = m.compressed_bytes() as u64;
            if compressed != 0 {
                lg.expand("zstd", compressed, size);
            }
            Ok(all - compressed)
        }
        Ok(Some(mpi::Message::TerrainUpdate(m))) => {
            let checked = m.groups(&mut ecs.buf, &ecs.limits).and_then(|g| {
                g.validate()?;
                Ok(g.bytes().len() as u64)
            });
            let Ok(size) = checked else {
                return Some(malformed(lg, "type-4 terrain cell groups", key));
            };
            let compressed = m.compressed_bytes() as u64;
            if compressed != 0 {
                lg.expand("zstd", compressed, size);
            }
            Ok(all - compressed)
        }
        Ok(Some(mpi::Message::InteractivePhysState(m))) => match m.snapshot() {
            Ok(s) => {
                let tail = s.tail.len();
                lg.add(Cat::Opaque, "interactive physics syncer suffix", key, tail);
                lg.padding += m.padding_bits();
                Ok(all - tail.div_ceil(8))
            }
            Err(_) => malformed(lg, "type-4 message", key),
        },
        Ok(Some(mpi::Message::InteractivePartialState(m))) => match m.state() {
            Ok(s) => {
                let tail = s.tail.len();
                lg.add(Cat::Opaque, "interactive physics syncer suffix", key, tail);
                lg.padding += m.padding_bits();
                Ok(all - tail.div_ceil(8))
            }
            Err(_) => malformed(lg, "type-4 message", key),
        },
        Ok(Some(mpi::Message::WeaponPhysState(m))) => match m.state() {
            Ok(s) => {
                let tail = s.tail.len();
                lg.add(Cat::Opaque, "weapon physics syncer suffix", key, tail);
                lg.padding += m.padding_bits();
                Ok(all - tail.div_ceil(8))
            }
            Err(_) => malformed(lg, "type-4 message", key),
        },
        Ok(Some(mpi::Message::HitCamera(m))) => match m.data() {
            Some(Err(_)) => malformed(lg, "type-4 message", key),
            _ => {
                lg.add(Cat::Opaque, raw, key, m.raw_bits());
                lg.padding += m.padding_bits();
                Ok(all - m.raw_bits().div_ceil(8))
            }
        },
        Ok(Some(mpi::Message::DamageModelEvents(m))) => match m.data() {
            Some(Err(_)) => malformed(lg, "type-4 message", key),
            _ => {
                let bits = m.raw_bits();
                lg.add(Cat::Opaque, raw, key, bits);
                lg.padding += m.padding_bits();
                Ok(all - bits.div_ceil(8))
            }
        },
        Ok(Some(mpi::Message::HitContext(m))) => {
            let mut unsupported = 0;
            if let Some(Err(_)) = m.data() {
                let Some(stream) = m.stream.filter(|s| {
                    s.bits
                        .reader()
                        .u16_le()
                        .is_ok_and(|v| v > wrpl::hit_context::MAX_VERSION)
                }) else {
                    return Some(malformed(lg, "type-4 message", key));
                };
                unsupported = stream.bits.len() - 16; // known version prefix
                lg.items
                    .push((Cat::Unsupported, "hit-context version", key, unsupported));
            }
            let opaque = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, opaque);
            lg.padding += m.padding_bits();
            Ok(all - (opaque + unsupported).div_ceil(8))
        }
        Ok(Some(mpi::Message::ClientHitContext(m))) => {
            let mut unsupported = 0;
            if let Some(Err(_)) = m.data() {
                let Some(stream) = m.stream.filter(|s| {
                    s.bits
                        .reader()
                        .u16_le()
                        .is_ok_and(|v| v > wrpl::hit_context::MAX_VERSION)
                }) else {
                    return Some(malformed(lg, "type-4 message", key));
                };
                unsupported = stream.bits.len() - 16; // known version prefix
                lg.items.push((
                    Cat::Unsupported,
                    "client hit-context version",
                    key,
                    unsupported,
                ));
            }
            let opaque = m.raw_bits();
            lg.add(Cat::Opaque, raw, key, opaque);
            lg.padding += m.padding_bits();
            Ok(all - (opaque + unsupported).div_ceil(8))
        }
        Ok(Some(mpi::Message::BulletStreamSync(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        Ok(Some(mpi::Message::HitEffect(m))) => match m.data() {
            Some(Err(_)) => malformed(lg, "type-4 message", key),
            _ => {
                lg.add(Cat::Opaque, raw, key, m.raw_bits());
                lg.padding += m.padding_bits();
                Ok(all - m.raw_bits().div_ceil(8))
            }
        },
        Ok(Some(mpi::Message::DetailedHealth(m))) => {
            let Ok(frame) = m.frame(&mut ecs.buf, &ecs.limits) else {
                return Some(malformed(lg, "type-4 message", key));
            };
            let compressed = m.compressed_bytes() as u64;
            if compressed != 0 {
                lg.expand("Carpinus lz4", compressed, frame.expanded_bytes() as u64);
            }
            let bits = frame.encoded_body().len();
            let alignment = bits.next_multiple_of(8) - bits;
            match ecs.damage.apply(e.object, &frame) {
                Ok(Some(snapshot)) => {
                    if frame.encoding == damage_model::HealthEncoding::ReplaceBytes {
                        // The resolved state is the base's length, not wire bits.
                        lg.padding += alignment;
                    } else {
                        // Full and XOR states span the encoded body: bits after
                        // the last one read are wire bits.
                        let unread = snapshot.padding_bits + alignment;
                        lg.trailing("Carpinus state unread bytes", key, unread);
                    }
                    Ok(all - compressed)
                }
                Ok(None) => {
                    // Report missing bases even for empty replacement lists.
                    lg.items
                        .push((Cat::Opaque, "Carpinus delta without base", key, bits));
                    lg.padding += alignment;
                    // Undecoded wire bytes: the LZ4 block, or the plain body.
                    let opaque = if compressed != 0 {
                        compressed
                    } else {
                        bits.div_ceil(8)
                    };
                    Ok(all - opaque)
                }
                Err(_) => malformed(lg, "type-4 message", key),
            }
        }
        Ok(Some(mpi::Message::CompactHealth(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        Ok(Some(mpi::Message::CompactHealthNotice(m))) => {
            let bits = m.other.iter().map(|(_, b)| b.len()).sum::<u64>();
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding() + m.health.map_or(0, |h| h.padding_bits());
            Ok(all - bits.div_ceil(8))
        }
        Ok(Some(mpi::Message::DamageVisuals(m))) => {
            lg.padding += m.padding_bits();
            Ok(all)
        }
        // The historical metric counts the raw fields of these as parsed.
        Ok(Some(mpi::Message::Kill(m))) => {
            lg.add(Cat::Opaque, raw, key, raw_field_bits(&m.other));
            lg.padding += table_padding();
            Ok(all)
        }
        Ok(Some(mpi::Message::SevereDamage(m) | mpi::Message::CriticalDamage(m))) => {
            lg.add(Cat::Opaque, raw, key, raw_field_bits(&m.other));
            lg.padding += table_padding();
            Ok(all)
        }
        Ok(Some(mpi::Message::Award(m))) => {
            lg.add(Cat::Opaque, raw, key, raw_field_bits(&m.other));
            lg.padding += table_padding();
            Ok(all)
        }
        Ok(Some(mpi::Message::F17a(mpi::F17a { other, .. })))
        | Ok(Some(mpi::Message::F0d2(mpi::F0d2 { other, .. }))) => {
            let bits = raw_field_bits(&other);
            lg.add(Cat::Opaque, raw, key, bits);
            lg.padding += table_padding();
            Ok(all - bits.div_ceil(8))
        }
        Ok(None) | Ok(Some(_)) => {
            let label = if legacy {
                "type-4 message class"
            } else {
                "type-4 message format version"
            };
            lg.set_whole(Cat::Unsupported, label, key);
            return None;
        }
        Err(_) => malformed(lg, "type-4 message", key),
    })
}

/// Legacy fast path reuses the already parsed table when its class requires one.
fn mpi_legacy_message<'a>(
    e: &mpi::Envelope<'a>,
    table: Option<&mpi::FieldTable<'a>>,
) -> wrpl::Result<Option<mpi::Message<'a>>> {
    use mpi::{Message as M, id};
    let category = e.object.category();
    let raw = e.object.raw;
    let decode: fn(&mpi::FieldTable<'a>) -> wrpl::Result<M<'a>> = match e.message {
        id::GUNNER_TARGET if category == 0 => |t| mpi::GunnerTarget::decode(t).map(M::GunnerTarget),
        id::SHELL_EFFECT if raw == mpi::GAME_OBJECT => {
            |t| mpi::ShellEffect::decode(t).map(M::ShellEffect)
        }
        id::AIR_EXPLOSION_EFFECT if raw == mpi::GAME_OBJECT => {
            |t| mpi::AirExplosionEffect::decode(t).map(M::AirExplosionEffect)
        }
        id::HIT_CONTEXT if category <= 1 => {
            |t| wrpl::hit_context::HitContext::decode_table(t).map(M::HitContext)
        }
        id::CLIENT_HIT_CONTEXT if category <= 1 => {
            |t| wrpl::hit_context::ClientHitContext::decode_table(t).map(M::ClientHitContext)
        }
        id::F0D2 if raw == mpi::GAME_OBJECT => |t| mpi::F0d2::decode_table(t).map(M::F0d2),
        id::HIT_EFFECT if category <= 1 => |t| mpi::HitEffect::decode_table(t).map(M::HitEffect),
        mpi::RunTriggerAction::ID if raw == mpi::GAME_OBJECT => {
            |t| mpi::RunTriggerAction::decode(t).map(M::RunTriggerAction)
        }
        id::DAMAGE_MODEL_EVENTS if category == 1 => {
            |t| wrpl::hit_camera::DamageModelEvents::decode(t).map(M::DamageModelEvents)
        }
        id::UNIT_RESYNC if raw == mpi::GAME_OBJECT => {
            |t| mpi::UnitResync::decode(t).map(M::UnitResync)
        }
        id::TARGET_INDICATORS if raw == mpi::GAME_OBJECT => {
            |t| mpi::TargetIndicators::decode(t).map(M::TargetIndicators)
        }
        id::WEATHER_STATE if raw == mpi::SESSION_OBJECT => {
            |t| mpi::WeatherState::decode(t).map(M::WeatherState)
        }
        id::COMPACT_HEALTH_NOTICE if matches!(category, 16 | 17) => {
            |t| wrpl::damage_model::CompactHealthNotice::decode(t).map(M::CompactHealthNotice)
        }
        id::ORDER_REQUEST_RESULT if raw == mpi::ORDERS_OBJECT => {
            |t| mpi::OrderRequestResult::decode(t).map(M::OrderRequestResult)
        }
        id::PLAYER_STRING_NOTICE if raw == mpi::PLAYER_NOTICE_OBJECT => {
            |t| mpi::PlayerStringNotice::decode(t).map(M::PlayerStringNotice)
        }
        id::ECON_UPDATE_MODIFICATION if raw == mpi::PLAYER_NOTICE_OBJECT => {
            |t| mpi::EconUpdateModification::decode(t).map(M::EconUpdateModification)
        }
        id::ECON_INIT_AMMO if raw == mpi::PLAYER_NOTICE_OBJECT => {
            |t| mpi::EconInitAmmo::decode(t).map(M::EconInitAmmo)
        }
        id::UNIT_WINCH_DETACH if category == mpi::WINCH_CATEGORY => {
            |t| mpi::UnitWinchDetach::decode(t).map(M::UnitWinchDetach)
        }
        id::RESPAWN_BASE_RESET if category == 4 => {
            |t| mpi::RespawnBaseReset::decode(t).map(M::RespawnBaseReset)
        }
        id::REPLAY_CAMERA_STATE if raw == mpi::REPLAY_OBJECT => {
            |t| mpi::ReplayCameraState::decode(t).map(M::ReplayCameraState)
        }
        id::REPLAY_LOCAL_PLAYER if raw == mpi::REPLAY_OBJECT => {
            |t| mpi::ReplayLocalPlayer::decode(t).map(M::ReplayLocalPlayer)
        }
        message => {
            if mpi::is_unit_table(category, message) {
                return M::unit_table(category, message, require_field_table(table)?);
            }
            if raw == mpi::GAME_OBJECT && mpi::is_game_event(message) {
                return M::game_event(message, require_field_table(table)?);
            }
            if raw == mpi::REPLAY_OBJECT && mpi::is_replay_notice(message) {
                return mpi::ReplayNotice::decode(message, require_field_table(table)?)
                    .map(|m| m.map(M::ReplayNotice));
            }
            return e.decode();
        }
    };
    decode(require_field_table(table)?).map(Some)
}

fn require_field_table<'t, 'a>(
    table: Option<&'t mpi::FieldTable<'a>>,
) -> wrpl::Result<&'t mpi::FieldTable<'a>> {
    table.ok_or(wrpl::Error::BadPayload {
        kind: 4,
        reason: "invalid field table",
    })
}

/// Decoding state of one match (server recording) carried across its parts:
/// the type-6 template registry, the received message-class table (type 8,
/// one per part), reused decompression storage, both MPI delta histories,
/// the unit types of live entities and the established category-5 zone types.
struct EcsState {
    registry: ecs::TemplateRegistry,
    /// Whether `registry` holds every definition since part 0. Without it a
    /// construction block cannot be told from a template definition, so
    /// construction and replication bodies stay opaque.
    registry_complete: bool,
    classes: Option<ecs::MessageClasses>,
    buf: Vec<u8>,
    limits: Limits,
    ground: ground_sync::History,
    client_ground: ground_sync::History,
    damage: damage_model::History,
    /// UnitStorage field 3 of each created entity, keyed by entity index:
    /// (generation, unit type). At most one entry per index (2^20).
    unit_types: HashMap<u32, (u32, u8)>,
    /// Established category-5 zone subclass type per object index (11 bits).
    zone_types: HashMap<u16, u8>,
}

impl EcsState {
    fn new() -> Self {
        Self::new_for_format(FORMAT_18C2D)
    }

    fn new_for_format(version: u32) -> Self {
        let limits = Limits::default();
        EcsState {
            registry: ecs::TemplateRegistry::new_for_format(version, &limits)
                .unwrap_or_else(|| ecs::TemplateRegistry::new(&limits)),
            registry_complete: true,
            classes: None,
            buf: Vec::new(),
            limits,
            ground: ground_sync::History::new(&limits),
            client_ground: ground_sync::History::new(&limits),
            damage: damage_model::History::new(&limits),
            unit_types: HashMap::new(),
            zone_types: HashMap::new(),
        }
    }

    fn begin_ordinary_part(&mut self, version: u32, part: u16, continues: bool) {
        if !continues {
            *self = Self::new_for_format(version);
            self.registry_complete = part == 0;
        } else if version == FORMAT_18C37 {
            // The component registry persists, but the receive map is local
            // to the current part's type-8 sync.
            self.classes = None;
        }
    }

    /// Unit type of the live entity `e`, if its UnitStorage was received.
    fn unit_type(types: &HashMap<u32, (u32, u8)>, e: ecs::EntityId) -> Option<u8> {
        let &(generation, t) = types.get(&e.index())?;
        (generation == e.generation()).then_some(t)
    }
}

/// Records the unit type of entity `e` if `v` is its UnitStorage.
fn note_unit_type(
    types: &mut HashMap<u32, (u32, u8)>,
    e: ecs::EntityId,
    v: &ecs::ComponentValue<'_>,
) {
    if let ecs::ComponentValue::UnitStorage(s) = v
        && let Some(t) = s.unit_type
    {
        types.insert(e.index(), (e.generation(), t));
    }
}

/// Decodes an `0xF074` or `0xF073` message completely (resolving deltas and
/// decoding per-unit pre-launch guidance-lock blocks). Returns undecoded wire
/// bits (unsupported or malformed length blocks) and the final-byte padding of
/// complete state payloads (a resolved delta state is not wire data).
fn ground_sync_opaque(
    g: &ground_sync::GroundSync<'_>,
    h: &mut ground_sync::History,
    client: bool,
    key: u32,
    lg: &mut Logical,
) -> Result<(u64, u64), ()> {
    let (mut wire_opaque, mut padding) = (0, 0);
    let mut units = g.units();
    let (lock_label, block_label, base_label) = if client {
        (
            "0xF073 guidance-lock tag",
            "0xF073 unit length block",
            "0xF073 delta missing base",
        )
    } else {
        (
            "0xF074 guidance-lock tag",
            "0xF074 unit length block",
            "0xF074 delta missing base",
        )
    };
    for rec in &mut units {
        let rec = rec.map_err(|_| ())?;
        if let (Some(block), Some(mut locks)) = (rec.opaque, rec.guidance_locks()) {
            let mut block_failed = false;
            for slot in &mut locks {
                match slot {
                    Ok(s) => match s.lock {
                        ground_sync::GuidanceLockValue::Decoded(_) => {}
                        ground_sync::GuidanceLockValue::Unsupported { tag, remaining } => {
                            wire_opaque += remaining.len();
                            lg.add_always(
                                Cat::Unsupported,
                                lock_label,
                                u32::from(tag),
                                remaining.len(),
                            );
                        }
                    },
                    Err(_) => {
                        block_failed = true;
                        break;
                    }
                }
            }
            if block_failed || locks.finish().is_err() {
                wire_opaque += block.len();
                lg.add(Cat::Malformed, block_label, key, block.len());
            }
        }
        let applied = if client {
            h.apply_with_full_reset(&rec)
        } else {
            h.apply(&rec)
        };
        match applied {
            Ok(Some(data)) => {
                let s = rec.read_state(data).map_err(|_| ())?;
                match rec.payload {
                    ground_sync::Payload::Full { .. } => padding += u64::from(s.padding_bits),
                    ground_sync::Payload::Delta { data, .. } => {
                        padding += ground_sync::rle0_padding_bits(data);
                    }
                    _ => {}
                }
            }
            Ok(None) => {}
            Err(wrpl::Error::GroundDeltaBaseMissing { .. }) => {
                let ground_sync::Payload::Delta { data, .. } = rec.payload else {
                    unreachable!("only a delta has a base");
                };
                let n = data.len() as u64 * 8;
                wire_opaque += n;
                lg.add(Cat::Opaque, base_label, key, n);
            }
            Err(_) => return Err(()),
        }
    }
    padding += units.tail_padding_bits();
    if let Some(tail) = units.finish_with_tail().map_err(|_| ())? {
        padding += u64::from(tail.padding_bits);
    }
    Ok((wire_opaque, padding))
}

/// Counts opaque bits in a decoded type-6 payload for the wire metric
/// (compressed packet bodies are checked after decompression, but the whole
/// stored LZ4 block is opaque) and fills the logical accounting of `lg`.
fn ecs_opaque_bits(
    payload: &[u8],
    version: u32,
    st: &mut EcsState,
    lg: &mut Logical,
) -> wrpl::Result<u64> {
    let lz4 = |c: Option<usize>, bits: u64| c.map_or(bits, |c| c as u64 * 8);
    let packet = ecs::decode(
        payload,
        ecs::OBSERVED_MESSAGE_ID_BITS,
        &mut st.buf,
        &st.limits,
    )?;
    let (wire, compressed) = match packet {
        ecs::Packet::Message(m) => {
            let class = st.classes.as_ref().and_then(|c| c.class(m.message_id));
            let key = class.unwrap_or(0);
            use ecs::MessageBody::*;
            // Category, label and key of the `opaque` bits below.
            let mut item = (Cat::Opaque, "type-6 message unread stream bits", key);
            let (opaque, trailing) = match class
                .map(|c| ecs::MessageBody::read_for_format(version, c, &m.body))
                .transpose()?
            {
                Some(Msg5EF9D823(m)) => (0, m.padding_bits),
                Some(SpawnBullet(m)) => (0, m.padding_bits),
                Some(ShellVisualExplosion(m)) => (0, m.padding_bits),
                Some(UnitLaunchShell(m)) => {
                    let opaque = if matches!(m.shell_type, 0 | 2..=6) {
                        lg.padding += 16;
                        0
                    } else {
                        item = (Cat::Opaque, "launch shell bytes 6–7", key);
                        16
                    };
                    (opaque, m.padding_bits)
                }
                Some(DamagePartKilled(m)) => (0, m.padding_bits),
                Some(RepairSystemNetSync(m)) => (0, m.padding_bits),
                Some(FuelLeakEffectStart(m)) => (0, m.padding_bits),
                Some(RocketSurvivedEngineVisualFxStart(m)) => (0, m.padding_bits),
                Some(ShipAddBreach(m)) => (0, m.padding_bits),
                Some(BrakeTrack(m)) => (0, m.padding_bits),
                Some(StartBurnWithOffenderInPos(m)) => (0, m.padding_bits),
                Some(DoAmmoExplode(m)) => (0, m.padding_bits),
                Some(DamagePartRestored(m)) => (0, m.padding_bits),
                Some(CreateNotLockedFx(m)) => (0, m.padding_bits),
                Some(WarheadVisualExplosion(m)) => (0, m.padding_bits),
                Some(
                    GmFireTypeChanged { padding_bits, .. }
                    | BombingZoneStateChanged { padding_bits, .. }
                    | ExhaustBackfireFxStart { padding_bits }
                    | FinishAssist { padding_bits }
                    | CantReloadingFromBox { padding_bits }
                    | SupportUnitStatusHint { padding_bits, .. }
                    | ShipRemoveBreach { padding_bits, .. }
                    | ShellToggleGuidance { padding_bits, .. }
                    | RepairAssistantChanged { padding_bits, .. }
                    | TeamKill { padding_bits, .. },
                ) => (0, padding_bits),
                Some(DasNetEvent(e)) => {
                    let event = e.event_type().unwrap_or(0);
                    item = (Cat::Opaque, "das_net event tail", event);
                    let mut nested = |inner: BitBlock<'_>, outer: BitBlock<'_>| {
                        // The inner stream is copied through its final byte.
                        // Bits between its declared end and that byte are padding.
                        lg.padding += outer.start() - (inner.start() + inner.len());
                        outer.len() + inner.len()
                    };
                    let opaque = if let Some(p) = e.proximity_visual_damage()? {
                        nested(p.stream_tail, p.fields_tail)
                    } else if let Some(a) = e.ammo_stowage()? {
                        nested(a.stream_tail, a.fields_tail)
                    } else if let Some((_, tail)) = e.simple_event()? {
                        tail.len()
                    } else if e.stream.len() >= 32 {
                        item = (Cat::Unsupported, "das_net event type", event);
                        e.stream.len() - 32
                    } else {
                        // The game fails to read an event without a type
                        // hash: the whole body is malformed (logical only).
                        item = (Cat::Malformed, "das_net event without type", 0);
                        e.stream.len()
                    };
                    (opaque, e.padding_bits)
                }
                Some(RiDestrUpdate(u)) => (u.stream_trailing_bits, u.padding_bits),
                Some(PropsRegistryInitial(d) | PropsRegistryDiff(d)) => {
                    (d.stream_trailing_bits, d.padding_bits)
                }
                Some(ProjectilePhysState(p)) => (p.snapshot()?.tail.len(), p.padding_bits),
                Some(ProjectilePhysPartialState(p)) => {
                    (p.partial_state()?.tail.len(), p.padding_bits)
                }
                Some(RiExtraPoolSync(p)) => (p.stream_trailing_bits, p.padding_bits),
                Some(MsgC15AE071(m)) => (m.stream_trailing_bits, m.padding_bits),
                Some(RiDestrSnapshot(s)) => (s.stream_trailing_bits, s.padding_bits),
                Some(Undecoded) | Some(_) => {
                    item = (Cat::Unsupported, "type-6 message class", key);
                    (m.body.len(), 0)
                }
                None => {
                    let id = m.message_id;
                    item = (Cat::Unsupported, "type-6 message id without class", id);
                    (m.body.len(), 0)
                }
            };
            if item.0 == Cat::Malformed {
                lg.add_always(item.0, item.1, item.2, m.body.len());
            } else {
                if item.0 == Cat::Unsupported {
                    lg.add_always(item.0, item.1, item.2, opaque);
                } else {
                    lg.add(item.0, item.1, item.2, opaque);
                }
                // Only the bits up to the final byte boundary are padding. Any
                // full bytes after that boundary were not decoded.
                lg.trailing("type-6 message trailing bytes", key, trailing);
            }
            (opaque + trailing / 8 * 8, m.compressed)
        }
        ecs::Packet::Replication(mut r) => {
            let mut bits = 0;
            for u in &mut r {
                let u = u?;
                if !st.registry_complete {
                    lg.add(
                        Cat::Opaque,
                        "replication without template registry",
                        0,
                        u.data.len(),
                    );
                    bits += u.data.len();
                    continue;
                }
                let mut changes = u.changes(&st.registry);
                for c in &mut changes {
                    let c = c?;
                    note_unit_type(&mut st.unit_types, u.entity, &c.value);
                    bits += component_raw(&c.value, c.def.type_hash, &st.limits, lg);
                }
                let padding = changes.remaining_bits();
                if let Some(u) = changes.finish()? {
                    lg.add_always(
                        Cat::Unsupported,
                        "component type",
                        u.def.type_hash,
                        u.data.len(),
                    );
                    bits += u.data.len();
                } else {
                    lg.padding += padding;
                }
            }
            let c = r.compressed;
            let rest = r.finish()?;
            lg.trailing("type-6 trailing bits", 0, rest);
            (bits, c)
        }
        ecs::Packet::Creation(mut c) => {
            let mut bits = 0;
            for e in &mut c {
                let e = e?;
                if !st.registry_complete {
                    lg.add(
                        Cat::Opaque,
                        "construction without template registry",
                        0,
                        e.block.len(),
                    );
                    bits += e.block.len();
                    continue;
                }
                let k = st.registry.construction(&e.block)?;
                let mut comps = st.registry.components(&k)?;
                for v in &mut comps {
                    let v = v?;
                    note_unit_type(&mut st.unit_types, e.entity, &v.value);
                    bits += component_raw(&v.value, v.def.type_hash, &st.limits, lg);
                }
                let padding = comps.remaining_bits();
                if let Some(u) = comps.finish()? {
                    lg.add_always(
                        Cat::Unsupported,
                        "component type",
                        u.def.type_hash,
                        u.data.len(),
                    );
                    bits += u.data.len();
                } else {
                    lg.padding += padding;
                }
            }
            let z = c.compressed;
            let rest = c.finish()?;
            lg.trailing("type-6 trailing bits", 0, rest);
            (bits, z)
        }
        ecs::Packet::Destruction(mut d) => {
            for e in &mut d {
                let e = e?;
                if st
                    .unit_types
                    .get(&e.index())
                    .is_some_and(|v| v.0 == e.generation())
                {
                    st.unit_types.remove(&e.index());
                }
            }
            let rest = d.finish()?;
            lg.trailing("type-6 trailing bits", 0, rest);
            (0, None)
        }
    };
    if let Some(c) = compressed {
        // The LZ4 block (everything after the header) is replaced by its
        // decompressed bytes, which the decoder walked above.
        lg.expand("lz4", c as u64, st.buf.len() as u64);
    }
    Ok(lz4(compressed, wire))
}

/// Raw bits of a decoded component value for the wire metric
/// ([`ecs::ComponentValue::raw_bits`]). Itemizes them for `lg`.
fn component_raw(
    v: &ecs::ComponentValue<'_>,
    type_hash: u32,
    limits: &Limits,
    lg: &mut Logical,
) -> u64 {
    let raw = v.raw_bits();
    // `raw_bits` includes each framed DataBlock body and undecoded guidance
    // stream exactly once, also in nested values: no underflow.
    let opaque = raw.saturating_sub(walk_value(v, limits, lg));
    lg.add(
        Cat::Opaque,
        "component raw bits (type hash)",
        type_hash,
        opaque,
    );
    raw
}

/// Logical-only classification inside a decoded value, recursing into
/// `ecs::Array` / `ecs::Object`. Returns the bits it itemizes that
/// `raw_bits` also counts: unit-storage DataBlock bodies (decoded here, or
/// malformed if the BLK fails) and undecoded projectile guidance streams.
/// Adds tail padding of byte-rounded sub-streams.
fn walk_value(v: &ecs::ComponentValue<'_>, limits: &Limits, lg: &mut Logical) -> u64 {
    use ecs::ComponentValue as V;
    let tail = |len: u64| len.next_multiple_of(8) - len;
    match v {
        V::UnitStorage(s) => {
            lg.padding += s.padding_bits();
            let mut blk = 0;
            for id in [52, 62, 64, 67] {
                if let Some(b) = s.blk_field(id) {
                    let len = b.data().len();
                    blk += len;
                    account_blk(b, limits, lg, "unit-storage DataBlock field", u32::from(id));
                }
            }
            blk
        }
        V::Rocket(p) | V::Bomb(p) | V::Jettisoned(p) | V::Torpedo(p) | V::Payload(p) => {
            lg.padding += p.streams.iter().map(|s| tail(s.len())).sum::<u64>();
            let s = p.streams[2];
            if s.is_empty() || p.guidance().is_some() {
                return 0;
            }
            let (cat, label, key) = guidance_class(s.reader());
            lg.add(cat, label, key, s.len());
            s.len()
        }
        V::BufferedHudData(b) => {
            lg.padding += u64::from(b.padding_bits);
            0
        }
        V::Array(a) => a
            .items()
            .filter_map(|i| Some(walk_value(&i.value?, limits, lg)))
            .sum(),
        V::Object(o) => o
            .entries()
            .filter_map(|e| Some(walk_value(&e.value.value?, limits, lg)))
            .sum(),
        _ => 0,
    }
}

/// Class of a projectile guidance stream (`streams[2]`) that did not decode.
/// As for `0xF11A` attached guidance, tags >= 8 have no decoder, nor has the
/// props-handler form (first bit 0). Any other form was rejected.
fn guidance_class(mut r: wrpl::bits::BitReader<'_>) -> (Cat, &'static str, u32) {
    match r.bit() {
        Ok(false) => (
            Cat::Unsupported,
            "projectile guidance props-handler form",
            0,
        ),
        Ok(true) => match r.bit().and_then(|_| r.u8()) {
            Ok(tag) if tag >= 8 => (Cat::Unsupported, "projectile guidance tag", u32::from(tag)),
            _ => (Cat::Malformed, "projectile guidance stream", 0),
        },
        Err(_) => (Cat::Malformed, "projectile guidance stream", 0),
    }
}

/// Drains an `0xF11A` message, decodes every non-empty attached guidance
/// payload and fills `lg` for any undecoded attached blocks. Returns the total
/// undecoded attached bit count for the wire metric when every record decodes
/// and the sub-stream is consumed exactly.
fn projectile_sync_opaque(
    s: &wrpl::projectile_sync::ProjectileSync<'_>,
    key: u32,
    lg: &mut Logical,
) -> Result<u64, ()> {
    let mut records = s.records();
    let mut wire_opaque = 0u64;
    for rec in &mut records {
        let rec = rec.map_err(|_| ())?;
        if let Some(st) = rec.state
            && let Some(attached) = st.attached()
        {
            let p = attached.payload;
            if !p.is_empty() && attached.guidance().is_none() {
                let tag = (p.len() >= 8).then(|| p.reader().u8().ok()).flatten();
                if let Some(tag) = tag.filter(|&t| t >= 8) {
                    lg.add(
                        Cat::Unsupported,
                        "0xF11A guidance tag",
                        u32::from(tag),
                        p.len(),
                    );
                } else {
                    lg.add(Cat::Malformed, "0xF11A attached guidance", key, p.len());
                }
                wire_opaque += p.len();
            }
        }
    }
    records.finish().map_err(|_| ())?;
    Ok(wire_opaque)
}

/// Checks a reflectable list completely and fills the logical accounting of
/// `lg`: container framing and typed variables (including category-1
/// subclass variables when own ids or the entity's unit type establish the
/// subclass, and category-5 zone subclass variables when `0xD039` replica
/// creation or own ids establish the zone type (tracked per object index across
/// the match)) decoded, other variables opaque (keyed by object category
/// and variable id). DataBlock variables count as decoded when their BLK
/// decodes, otherwise as malformed. Returns the wire metric's opaque bytes:
/// object payloads of a plain list, or the whole zstd frame (its
/// decompressed bytes are not payload bytes).
fn reflectables_opaque(
    r: &wrpl::reflection::Reflection<'_>,
    version: u32,
    ecs: &mut EcsState,
    lg: &mut Logical,
) -> Result<u64, ()> {
    use wrpl::reflection::{
        Coder, VarValue, indexed_var, indexed_var_for_format, object_var, object_var_for_format,
        subclass_unit_type, subclass_var, subclass_var_for_format, zone_subclass_type,
        zone_subclass_var, zone_subclass_var_for_format,
    };
    let data = r.data_into(&mut ecs.buf, &ecs.limits).map_err(|_| ())?;
    let mut objects = wrpl::reflection::reflectables(data).map_err(|_| ())?;
    let legacy = version == FORMAT_18C2D;
    let mut pending_zones = HashMap::new();
    let mut payload = 0u64;
    for o in &mut objects {
        let o = o.map_err(|_| ())?;
        payload += o.payload.len() as u64;
        let category = o.object.category();
        if o.object.is_ignored() {
            lg.add(
                Cat::Opaque,
                "reflectable object 0xFFFF (skipped by the game)",
                u32::from(category) << 16,
                o.payload.len() as u64 * 8,
            );
            continue;
        }
        let Ok(vars) = o.vars() else {
            let label = "reflectable payload not an id-field container";
            lg.add(
                Cat::Malformed,
                label,
                u32::from(category) << 16,
                o.payload.len() as u64 * 8,
            );
            continue;
        };
        lg.padding += vars.padding_bits;
        let join_context = matches!(version, FORMAT_18C2D | FORMAT_18C37);
        let unit_type = if category == 1 {
            // Join established UnitStorage unit types (0x18C2D and 0x18C37).
            // Entities without an observed UnitStorage stay None (unresolved).
            let entity = if join_context {
                o.object
                    .unit_entity()
                    .and_then(|e| EcsState::unit_type(&ecs.unit_types, e))
            } else {
                None
            };
            subclass_unit_type(&vars, entity)
        } else {
            None
        };
        let zone_type = if join_context && category == 5 {
            let index = o.object.index();
            let known = pending_zones
                .get(&index)
                .or_else(|| ecs.zone_types.get(&index))
                .copied();
            let zt = zone_subclass_type(&vars, known);
            if let Some(t) = zt.filter(|t| Some(*t) != known) {
                pending_zones.insert(index, t);
            }
            zt
        } else if category == 5 {
            zone_subclass_type(&vars, None)
        } else {
            None
        };
        for &(id, field) in &vars.fields {
            let key = u32::from(category) << 16 | u32::from(id);
            let def = if legacy {
                match category {
                    11 | 15 => indexed_var(category, o.object.index(), id),
                    5 => object_var(5, id).or_else(|| zone_subclass_var(zone_type?, id)),
                    _ => object_var(category, id).or_else(|| subclass_var(unit_type?, id)),
                }
            } else {
                match category {
                    11 | 15 => indexed_var_for_format(version, category, o.object.index(), id),
                    5 => object_var_for_format(version, 5, id)
                        .or_else(|| zone_subclass_var_for_format(version, zone_type?, id)),
                    _ => object_var_for_format(version, category, id)
                        .or_else(|| subclass_var_for_format(version, unit_type?, id)),
                }
            };
            let Some(def) = def else {
                // A subclass id of a subclass that this update's ids allow but
                // do not single out: missing context, not a missing coder.
                // Contradicting ids keep the plain label.
                let label = match category {
                    1 if unit_type.is_none()
                        && (0..=u8::MAX).any(|t| {
                            subclass_var_for_format(version, t, id).is_some()
                                && subclass_unit_type(&vars, Some(t)) == Some(t)
                        }) =>
                    {
                        "reflectable variable, subclass unknown"
                    }
                    5 if zone_type.is_none()
                        && (0..=u8::MAX).any(|t| {
                            zone_subclass_var_for_format(version, t, id).is_some()
                                && zone_subclass_type(&vars, Some(t)) == Some(t)
                        }) =>
                    {
                        "reflectable variable, zone type unknown"
                    }
                    _ => "reflectable variable",
                };
                lg.add(Cat::Opaque, label, key, field.len());
                continue;
            };
            match def.read(field) {
                None if def.coder == Coder::EnergyShieldHits => {
                    lg.add_always(
                        Cat::Unsupported,
                        "reflectable variable coder",
                        key,
                        field.len(),
                    );
                }
                // A form the game's reader accepts but its writer never
                // sends stays raw (`docs/format/mpi.md`).
                None if def.native_accepts(field) => lg.add(
                    Cat::Opaque,
                    "reflectable variable outside the writer's form",
                    key,
                    field.len(),
                ),
                // The game rejects a field its coder does not consume exactly.
                None => lg.add_always(
                    Cat::Malformed,
                    "reflectable variable value",
                    key,
                    field.len(),
                ),
                Some(VarValue::DataBlock(b)) => {
                    account_blk(b, &ecs.limits, lg, "reflectable DataBlock variable", key);
                }
                Some(VarValue::PlayerUid(uid)) => {
                    lg.padding += uid.padding_bits();
                    lg.add(Cat::Opaque, "player UID member", key, uid.residual.len());
                }
                Some(_) => {}
            }
        }
    }
    objects.finish().map_err(|_| ())?;
    ecs.zone_types.extend(pending_zones);
    Ok(match r {
        wrpl::reflection::Reflection::Plain(_) => payload,
        wrpl::reflection::Reflection::Zstd { frame, .. } => {
            lg.expand("zstd", frame.len() as u64, data.len() as u64);
            frame.len() as u64
        }
    })
}

/// Decodes a `0xD039` replica creation message, records established category-5
/// `MissionZone` subclass types in `ecs.zone_types` and fills `lg`. Returns
/// the wire metric's opaque bytes (undecoded field/class bytes for plain
/// messages, or the whole zstd frame when compressed).
fn replicas_opaque(
    r: &wrpl::replica::Replicas<'_>,
    version: u32,
    ecs: &mut EcsState,
    lg: &mut Logical,
) -> Result<u64, ()> {
    use wrpl::replica::{FieldValue, Payload, RecordBody, records_for_format};
    let EcsState {
        buf,
        limits,
        zone_types,
        ..
    } = ecs;
    let data = r.data_into(buf, limits).map_err(|_| ())?;
    let mut iter = records_for_format(data, r.count, version).map_err(|_| ())?;
    let mut wire_opaque_bits = 0u64;
    let mut pending_zones = Vec::new();
    for rec in &mut iter {
        let rec = rec.map_err(|_| ())?;
        if let Some(z) = rec.mission_zone() {
            pending_zones.push(z);
        }
        match &rec.body {
            RecordBody::Empty | RecordBody::OrderPlayerProgress(_) => {}
            RecordBody::Unsupported(rest) => {
                lg.add_always(
                    Cat::Unsupported,
                    "replica class",
                    u32::from(rec.class_id),
                    rest.len(),
                );
                wire_opaque_bits += rest.len();
            }
            RecordBody::Containers(cs) => {
                for (cidx, c) in cs.iter().enumerate() {
                    lg.padding += c.padding_bits;
                    for &(id, field) in &c.fields {
                        let key =
                            (u32::from(rec.class_id) << 16) | ((cidx as u32) << 12) | u32::from(id);
                        match rec.field_coder(cidx, id) {
                            None => {
                                lg.add(Cat::Opaque, "replica field", key, field.len());
                                wire_opaque_bits += field.len();
                            }
                            Some(coder) => match coder.read(field) {
                                None => {
                                    lg.add_always(
                                        Cat::Malformed,
                                        "replica field value",
                                        key,
                                        field.len(),
                                    );
                                    wire_opaque_bits += field.len();
                                }
                                Some(FieldValue::DataBlock(b)) => {
                                    wire_opaque_bits +=
                                        account_blk(b, limits, lg, "replica DataBlock field", key);
                                }
                                Some(_) => {}
                            },
                        }
                    }
                }
            }
        }
    }
    let pad = iter.finish().map_err(|_| ())?;
    for z in pending_zones {
        zone_types.insert(u16::from(z.zone_id), z.zone_type);
    }
    lg.padding += u64::from(pad);
    Ok(match r.payload {
        Payload::Plain(_) => wire_opaque_bits.div_ceil(8),
        Payload::Zstd { frame, .. } => {
            lg.expand("zstd", frame.len() as u64, data.len() as u64);
            frame.len() as u64
        }
    })
}

/// Adds the `.wrpl` files at or below `path` to `out`. Symbolic links are
/// followed, but each directory is read once (by canonical path, across
/// calls sharing `dirs`), so link cycles and repeated links terminate.
/// Entries are visited in sorted order without recursion.
fn collect(
    path: &Path,
    out: &mut Vec<PathBuf>,
    dirs: &mut std::collections::HashSet<PathBuf>,
) -> std::io::Result<()> {
    let mut stack = vec![path.to_path_buf()];
    while let Some(path) = stack.pop() {
        if path.is_dir() {
            if !dirs.insert(path.canonicalize()?) {
                continue;
            }
            let mut entries = std::fs::read_dir(&path)?
                .map(|e| e.map(|e| e.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            entries.sort_unstable_by(|a, b| b.cmp(a));
            stack.extend(entries);
        } else if path.extension().is_some_and(|e| e == "wrpl") {
            out.push(path);
        }
    }
    Ok(())
}

#[derive(Default)]
struct TypeStats {
    packets: u64,
    payload: u64,
    decoded: u64,
    /// Payload bytes of successfully decoded packets left in opaque blocks.
    opaque: u64,
    failed: u64,
}

#[derive(Default)]
struct MpiStats {
    packets: u64,
    payload: u64,
    field_table: u64,
}

/// Logical totals of one packet type, in bits.
#[derive(Default)]
struct LogicalStats {
    wire: u64,
    bits: u64,
    decoded: u64,
    padding: u64,
    /// Opaque, unsupported, malformed (indexed by `Cat as usize`).
    cat: [u64; 3],
}

/// Distinct inventory keys kept. Further keys (input-chosen hashes) are
/// summed into one `other keys` entry per (category, packet type, label).
const MAX_INVENTORY_KEYS: usize = 4096;

/// Inventory key: category, packet type, label, key (`None` for other keys).
type ItemKey = (Cat, u16, &'static str, Option<u32>);

/// Logical accounting over all input recordings: per packet type, per
/// inventory item (occurrences and bits) and per codec (blocks, wire bits,
/// decompressed bits).
#[derive(Default)]
struct LogicalReport {
    types: BTreeMap<u16, LogicalStats>,
    items: HashMap<ItemKey, (u64, u64)>,
    codecs: BTreeMap<&'static str, (u64, u64, u64)>,
    violations: u64,
}

impl LogicalReport {
    fn add(&mut self, kind: u16, lg: &Logical) {
        let Some(decoded) = lg.decoded() else {
            self.violations += 1;
            return;
        };
        let t = self.types.entry(kind).or_default();
        t.wire += lg.wire;
        t.bits += lg.bits().unwrap_or(0);
        t.decoded += decoded;
        t.padding += lg.padding;
        for &(cat, label, key, bits) in &lg.items {
            t.cat[cat as usize] += bits;
            let mut k = (cat, kind, label, Some(key));
            if self.items.len() >= MAX_INVENTORY_KEYS && !self.items.contains_key(&k) {
                k.3 = None;
            }
            let e = self.items.entry(k).or_default();
            e.0 += 1;
            e.1 += bits;
        }
        if let Some((codec, wire, logical)) = lg.block {
            let c = self.codecs.entry(codec).or_default();
            c.0 += 1;
            c.1 += wire;
            c.2 += logical;
        }
        if lg.blks.0 != 0 {
            let c = self.codecs.entry("BLK zstd").or_default();
            c.0 += lg.blks.0;
            c.1 += lg.blks.1;
            c.2 += lg.blks.2;
        }
    }

    fn write(&self, out: &mut impl Write) -> std::io::Result<()> {
        writeln!(
            out,
            "logical payload (bits; compressed blocks counted decompressed):\n\
             type name                 wire_bits  logical_bits  decoded_bits  padding  \
             opaque_bits  unsupported_bits  malformed_bits"
        )?;
        let mut sum = LogicalStats::default();
        for (kind, t) in &self.types {
            let name = PacketType::from_raw(*kind).map_or_else(|| "?".into(), |t| format!("{t:?}"));
            writeln!(
                out,
                "{kind:>4} {name:<16} {:>13} {:>13} {:>13} {:>8} {:>12} {:>17} {:>15}",
                t.wire, t.bits, t.decoded, t.padding, t.cat[0], t.cat[1], t.cat[2]
            )?;
            sum.wire += t.wire;
            sum.bits += t.bits;
            sum.decoded += t.decoded;
            sum.padding += t.padding;
            for i in 0..3 {
                sum.cat[i] += t.cat[i];
            }
        }
        let pct = |n: u64| {
            if sum.bits == 0 {
                0.0
            } else {
                n as f64 * 100.0 / sum.bits as f64
            }
        };
        writeln!(
            out,
            "logical payload decoded: {} / {} bits ({:.4} %); padding {} ({:.4} %), opaque {} \
             ({:.4} %), unsupported {} ({:.4} %), malformed {} ({:.4} %); wire {} bits",
            sum.decoded,
            sum.bits,
            pct(sum.decoded),
            sum.padding,
            pct(sum.padding),
            sum.cat[0],
            pct(sum.cat[0]),
            sum.cat[1],
            pct(sum.cat[1]),
            sum.cat[2],
            pct(sum.cat[2]),
            sum.wire
        )?;
        for (codec, (n, wire, logical)) in &self.codecs {
            writeln!(
                out,
                "  {codec} blocks: {n}, {wire} wire bits -> {logical} decompressed bits"
            )?;
        }
        writeln!(out, "accounting invariant violations: {}", self.violations)?;
        let cat = |c: &Cat| format!("{c:?}").to_lowercase();
        // (retained keys, overflow bucket present, occurrences, bits)
        type Group = (u64, bool, u64, u64);
        let mut groups: BTreeMap<(Cat, u16, &str), Group> = BTreeMap::new();
        for ((c, kind, label, key), (n, bits)) in &self.items {
            let g = groups.entry((*c, *kind, label)).or_default();
            match key {
                Some(_) => g.0 += 1,
                None => g.1 = true,
            }
            g.2 += n;
            g.3 += bits;
        }
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_by_key(|(k, v)| (std::cmp::Reverse(v.3), *k));
        writeln!(
            out,
            "remaining payload by kind (keys: distinct keys kept, + = more in `other keys`):\n \
             category    type label                                         keys    \
             count          bits  share"
        )?;
        for ((c, kind, label), (keys, overflow, n, bits)) in &groups {
            let keys = format!("{keys}{}", if *overflow { "+" } else { "" });
            writeln!(
                out,
                " {:<11} {kind:>4} {label:<44} {keys:>5} {n:>8} {bits:>13} {:>5.2} %",
                cat(c),
                pct(*bits)
            )?;
        }
        let mut top: Vec<_> = self.items.iter().collect();
        top.sort_by_key(|(k, v)| (std::cmp::Reverse(v.1), **k));
        writeln!(
            out,
            "remaining payload, ranked ({} items; key meaning depends on label):\n \
             rank category    type label                                        \
             key                count          bits",
            top.len()
        )?;
        for (i, ((c, kind, label, key), (n, bits))) in top.iter().enumerate() {
            let key = match key {
                None => "other keys".to_string(),
                Some(k) if *kind == 4 => format!("cat {} {:#06x}", k >> 16, k & 0xFFFF),
                Some(k) => format!("{k:#010x}"),
            };
            writeln!(
                out,
                "{:>5} {:<11} {kind:>4} {label:<44} {key:<16} {n:>7} {bits:>13}",
                i + 1,
                cat(c),
            )?;
        }
        Ok(())
    }
}

/// Byte classes of the settings or results DataBlock sections. A packed (zstd)
/// section counts decompressed, like packed DataBlocks inside packets.
#[derive(Debug, Default, PartialEq, Eq)]
struct SectionStats {
    sections: u64,
    wire: u64,
    logical: u64,
    padding: u64,
    /// Unassigned pool bytes, unowned parameter records and bytes after the BLK.
    opaque: u64,
    unsupported: u64,
    malformed: u64,
}

impl SectionStats {
    fn unread(&mut self, n: u64) {
        self.sections += 1;
        self.wire += n;
        self.logical += n;
        self.opaque += n;
    }

    fn add(&mut self, raw: &[u8], limits: &Limits) {
        if raw.is_empty() {
            return;
        }
        let n = raw.len() as u64;
        self.sections += 1;
        self.wire += n;
        match wrpl::blk::decode(raw, limits) {
            Ok(blk) => {
                let a = blk.byte_accounting();
                let trailing = blk.trailing().len() as u64;
                // A packed BLK is its 4-byte label and size, then the frame,
                // replaced by the decompressed body.
                let outer = if blk.format() == wrpl::blk::Format::Zstd {
                    4
                } else {
                    0
                };
                self.logical += outer + a.body as u64 + trailing;
                self.padding += a.padding as u64;
                self.opaque += a.opaque as u64 + trailing;
            }
            Err(wrpl::Error::BlkUnsupportedFormat(_)) => {
                self.logical += n;
                self.unsupported += n;
            }
            Err(_) => {
                self.logical += n;
                self.malformed += n;
            }
        }
    }

    /// Decoded bytes. `None` if the classes exceed the logical size.
    fn decoded(&self) -> Option<u64> {
        self.logical
            .checked_sub(self.padding)?
            .checked_sub(self.opaque)?
            .checked_sub(self.unsupported)?
            .checked_sub(self.malformed)
    }
}

/// The ordinary part that continues part `p`: server recordings play
/// `0 → 1 → 3 → …` (nonzero even parts are seek snapshots), client
/// recordings `0 → 1 → 2 → …`.
fn next_ordinary_part(server: bool, p: u16) -> Option<u16> {
    match (server, p) {
        (true, 0) => Some(1),
        (true, p) => p.checked_add(2),
        (false, p) => p.checked_add(1),
    }
}

fn format_part_list(parts: &[u16]) -> String {
    parts
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

type GroupKey = (PathBuf, u64, i32, u32);
type RecordingKey = (u64, i32, u32);

struct PartEntry {
    path: PathBuf,
    part_number: u16,
    is_server: bool,
}

/// Reproducible coverage report over a set of recordings.
fn coverage(paths: &[String]) -> wrpl::Result<()> {
    let mut files = Vec::new();
    let mut dirs = std::collections::HashSet::new();
    for p in paths {
        let path = Path::new(p);
        if let Err(e) = std::fs::metadata(path) {
            return Err(std::io::Error::new(e.kind(), format!("{p}: {e}")).into());
        }
        collect(path, &mut files, &mut dirs)
            .map_err(|e| std::io::Error::new(e.kind(), format!("{p}: {e}")))?;
    }
    files.sort();
    // A part named twice (however spelled) would be decoded on top of its
    // own state. Keep the given spelling: it groups parts by directory.
    let mut seen = std::collections::HashSet::new();
    files.retain(|f| seen.insert(f.canonicalize().unwrap_or_else(|_| f.clone())));
    if files.is_empty() {
        return Err(std::io::Error::other("no .wrpl files found for coverage").into());
    }

    // Group strictly by (directory, session_id, player_no, version) and order
    // each group by header part_number. Never silently join recordings across
    // directories or across duplicate part numbers.
    let mut groups: BTreeMap<GroupKey, Vec<PartEntry>> = BTreeMap::new();
    let mut split_dirs: BTreeMap<RecordingKey, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut dir_numbers: HashMap<PathBuf, usize> = HashMap::new();
    let mut unreadable: Vec<(PathBuf, wrpl::Error)> = Vec::new();
    for path in &files {
        match open(path) {
            Ok(replay) => {
                let header = replay.header();
                let raw_parent = path.parent().unwrap_or_else(|| Path::new(""));
                let parent_for_canon = if raw_parent.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    raw_parent
                };
                let parent = parent_for_canon
                    .canonicalize()
                    .unwrap_or_else(|_| parent_for_canon.to_path_buf());
                let ordinal = dir_numbers.len() + 1;
                dir_numbers.entry(parent.clone()).or_insert(ordinal);
                let session_id = header.session_id();
                let player_no = header.player_no();
                let version = header.version();
                let part_number = header.part_number();
                let is_server = header.is_server();
                split_dirs
                    .entry((session_id, player_no, version))
                    .or_default()
                    .insert(parent.clone());
                groups
                    .entry((parent, session_id, player_no, version))
                    .or_default()
                    .push(PartEntry {
                        path: path.clone(),
                        part_number,
                        is_server,
                    });
            }
            Err(e) => unreadable.push((path.clone(), e)),
        }
    }
    for ((_, _, version), dirs) in &split_dirs {
        if dirs.len() > 1 {
            let dir_list: Vec<String> = dirs
                .iter()
                .map(|d| format!("directory #{}", dir_numbers[d]))
                .collect();
            eprintln!(
                "note: recording (format {version:#x}) is split across {} directories ({}); \
                 keeping directories separate",
                dirs.len(),
                dir_list.join(", ")
            );
        }
    }

    let mut versions: BTreeMap<(u32, wrpl::version::GameVersion, String), u64> = BTreeMap::new();
    let mut types: BTreeMap<u16, TypeStats> = BTreeMap::new();
    let mut msgs: BTreeMap<(u8, u16), MpiStats> = BTreeMap::new();
    let mut logical = LogicalReport::default();
    let mut lg = Logical::default();
    let (mut ok, mut failed, mut framed, mut stream) = (0u64, 0u64, 0u64, 0u64);
    // Header bits: field, padding, unassigned, opaque, layout not established.
    let mut head = [0u64; 5];
    // File bytes: total, header, settings section, results section.
    let mut file = [0u64; 4];
    let mut sections = [SectionStats::default(), SectionStats::default()];
    let mut unread_sections = 0;
    // Carry state only along the ordinary part chain of one directory-scoped
    // recording (`0 → 1 → 3 → …` for server recordings, by header part number).
    // Seek snapshots get throwaway state. A chain not starting at part 0, with
    // a gap, or blocked by duplicate part numbers gets fresh state without a
    // complete template registry.
    let mut ecs = EcsState::new();
    let mut snapshot = EcsState::new();
    for ((parent, _, _, version), mut entries) in groups {
        let dir_number = dir_numbers[&parent];
        entries.sort_by(|a, b| {
            a.part_number
                .cmp(&b.part_number)
                .then_with(|| a.path.cmp(&b.path))
        });
        let mut part_counts: BTreeMap<u16, usize> = BTreeMap::new();
        for entry in &entries {
            *part_counts.entry(entry.part_number).or_default() += 1;
        }
        let dup_parts: Vec<u16> = part_counts
            .iter()
            .filter_map(|(&part, &count)| (count > 1).then_some(part))
            .collect();
        if !dup_parts.is_empty() {
            eprintln!(
                "note: recording in directory #{dir_number} (format {version:#x}): \
                 duplicate part number(s) {}; not chaining across ambiguous duplicates",
                format_part_list(&dup_parts),
            );
        }

        let is_server = entries.first().is_some_and(|e| e.is_server);
        let mut previous_ordinary: Option<u16> = None;
        let mut duplicate_blocked = false;
        let mut ordinary_parts: BTreeSet<u16> = BTreeSet::new();
        let mut missing_targets: BTreeSet<u16> = BTreeSet::new();
        let mut ended_without_marker = false;
        let mut group_had_error = false;

        for entry in &entries {
            let path = &entry.path;
            let is_seek = entry.is_server && entry.part_number != 0 && entry.part_number % 2 == 0;
            let is_dup = part_counts.get(&entry.part_number).copied().unwrap_or(0) > 1;
            let mut linked = false;
            let mut saw_end = false;
            let mut saw_next = false;
            let result = (|| -> wrpl::Result<()> {
                let mut replay = open(path)?;
                let limits = Limits::default();
                let layout = replay.layout().clone();
                file[0] += layout.results.as_ref().map_or(layout.stream.end, |r| r.end);
                file[1] += layout.settings.start;
                file[2] += layout.settings.end - layout.settings.start;
                file[3] += layout.results.as_ref().map_or(0, |r| r.end - r.start);
                stream += layout.stream.end - layout.stream.start;
                let header = replay.header();
                match header.accounting() {
                    Some(a) => {
                        for (t, v) in
                            head.iter_mut()
                                .zip([a.field, a.padding, a.unassigned, a.opaque])
                        {
                            *t += u64::from(v);
                        }
                    }
                    None => head[4] += wrpl::HEADER_LEN as u64 * 8,
                }
                let version = header.version();
                let game = header.game_version();
                let part = header.part_number();
                let server = header.is_server();
                let settings_size = layout.settings.end - layout.settings.start;
                let results_size = layout.results.as_ref().map_or(0, |r| r.end - r.start);
                let mut add_section =
                    |index: usize, name: &str, size, bytes: wrpl::Result<Option<Vec<u8>>>| {
                        match bytes {
                            Ok(Some(raw)) => sections[index].add(&raw, &limits),
                            Ok(None) => {}
                            Err(error) => {
                                sections[index].unread(size);
                                unread_sections += 1;
                                eprintln!("{}: {name}: {error}", path.display());
                            }
                        }
                    };
                add_section(0, "settings", settings_size, replay.settings().map(Some));
                add_section(1, "results", results_size, replay.results());
                let ecs = if is_seek {
                    snapshot = EcsState::new();
                    snapshot.registry_complete = false;
                    &mut snapshot
                } else {
                    ordinary_parts.insert(part);
                    if is_dup {
                        duplicate_blocked = true;
                    }
                    let continues = !duplicate_blocked
                        && matches!(
                            previous_ordinary,
                            Some(prev) if next_ordinary_part(server, prev) == Some(part)
                        );
                    ecs.begin_ordinary_part(version, part, continues);
                    previous_ordinary = if duplicate_blocked { None } else { Some(part) };
                    linked = true;
                    &mut ecs
                };
                let mut r = replay.packets()?;
                *versions
                    .entry((version, game, format!("{:?}", r.compression())))
                    .or_default() += 1;
                let mut end = 0;
                while let Some(p) = match r.next_packet() {
                    Ok(packet) => packet,
                    Err(error) => {
                        framed += end;
                        return Err(error);
                    }
                } {
                    match p.packet_type() {
                        Some(PacketType::EndMarker) => saw_end = true,
                        Some(PacketType::NextSegment) => {
                            saw_next = true;
                            if !is_seek
                                && let Ok(target) = payload::next_segment(p.payload)
                                && !part_counts.contains_key(&target)
                            {
                                missing_targets.insert(target);
                            }
                        }
                        _ => {}
                    }
                    let t = types.entry(p.kind).or_default();
                    t.packets += 1;
                    t.payload += p.payload.len() as u64;
                    match parsed_bytes(&p, version, ecs, &mut lg) {
                        Some(Ok(n)) => {
                            t.decoded += n;
                            t.opaque += p.payload.len() as u64 - n;
                        }
                        Some(Err(())) => t.failed += 1,
                        None => {}
                    }
                    logical.add(p.kind, &lg);
                    if let Some((c, id, field_table)) = lg.mpi {
                        let m = msgs.entry((c, id)).or_default();
                        m.packets += 1;
                        m.payload += p.payload.len() as u64;
                        if field_table {
                            m.field_table += p.payload.len() as u64;
                        }
                    }
                    end = r.offset();
                }
                framed += end;
                Ok(())
            })();
            match result {
                Ok(()) => {
                    ok += 1;
                    if !is_seek && !saw_end && !saw_next {
                        ended_without_marker = true;
                    }
                }
                Err(e) => {
                    failed += 1;
                    group_had_error = true;
                    if linked {
                        previous_ordinary = None; // don't carry partially decoded state into another part
                    }
                    eprintln!("{}: {e}", path.display());
                }
            }
        }

        if !group_had_error {
            let mut issues = Vec::new();
            let present_parts: Vec<u16> = part_counts.keys().copied().collect();
            if !part_counts.contains_key(&0) {
                issues.push(format!(
                    "missing part 0 (present: {})",
                    format_part_list(&present_parts)
                ));
            }
            if let (Some(&first_ord), Some(&last_ord)) =
                (ordinary_parts.first(), ordinary_parts.last())
                && first_ord == 0
            {
                let mut cur = 0u16;
                while let Some(next) = next_ordinary_part(is_server, cur) {
                    if next > last_ord {
                        break;
                    }
                    if !ordinary_parts.contains(&next) {
                        missing_targets.insert(next);
                    }
                    cur = next;
                }
            }
            if !missing_targets.is_empty() {
                let missing: Vec<u16> = missing_targets.into_iter().collect();
                issues.push(format!(
                    "missing continuation part(s) {}",
                    format_part_list(&missing)
                ));
            }
            if is_server && let Some(&max_ord) = ordinary_parts.last() {
                let missing_seeks: Vec<u16> = (2..max_ord)
                    .step_by(2)
                    .filter(|p| !part_counts.contains_key(p))
                    .collect();
                if !missing_seeks.is_empty() {
                    issues.push(format!(
                        "missing seek snapshot part(s) {}",
                        format_part_list(&missing_seeks)
                    ));
                }
            }
            if ended_without_marker {
                issues.push("part ended without EndMarker or NextSegment".to_string());
            }
            if !issues.is_empty() {
                eprintln!(
                    "note: incomplete recording in directory #{dir_number} (format {version:#x}): {}",
                    issues.join("; ")
                );
            }
        }
    }
    for (path, e) in unreadable {
        failed += 1;
        eprintln!("{}: {e}", path.display());
    }
    let mut out = std::io::stdout().lock();
    writeln!(
        out,
        "files: {} ({ok} framed completely, {failed} failed)",
        files.len()
    )?;
    for ((v, g, c), n) in &versions {
        let s = wrpl::version::support(*v);
        writeln!(
            out,
            "  version {v:#x} ({:?} validation, {:?} payload decoding), game {g}, {c}: {n} files",
            s.validation, s.payload
        )?;
    }
    let payload: u64 = types.values().map(|t| t.payload).sum();
    writeln!(
        out,
        "file bytes: {} = header {} + settings {} + packet stream {stream} + results {}",
        file[0], file[1], file[2], file[3]
    )?;
    writeln!(
        out,
        "packet stream: {stream} compressed bytes; successfully framed {framed} decompressed \
         bytes = packet framing {} + payload {payload}",
        framed - payload
    )?;
    let mut section_violations = 0;
    for (name, s) in ["settings", "results"].iter().zip(&sections) {
        let Some(decoded) = s.decoded() else {
            section_violations += 1;
            continue;
        };
        writeln!(
            out,
            "{name} DataBlocks: {} sections, {} stored bytes ({} logical): decoded {decoded}, \
             padding {}, opaque {}, unsupported {}, malformed {}",
            s.sections, s.wire, s.logical, s.padding, s.opaque, s.unsupported, s.malformed
        )?;
    }
    let [field, padding, unassigned, opaque, unknown] = head;
    writeln!(
        out,
        "header bits (not in the payload metrics): field {field}, padding {padding}, \
         unassigned {unassigned}, opaque {opaque}, layout not established {unknown}"
    )?;
    writeln!(
        out,
        "type name              packets  payload_bytes  parsed_bytes  opaque_bytes  parse_failures"
    )?;
    let (mut all, mut dec) = (0u64, 0u64);
    for (kind, t) in &types {
        let name = PacketType::from_raw(*kind).map_or_else(|| "?".into(), |t| format!("{t:?}"));
        writeln!(
            out,
            "{kind:>4} {name:<16} {:>9} {:>14} {:>13} {:>13} {:>15}",
            t.packets, t.payload, t.decoded, t.opaque, t.failed
        )?;
        all += t.payload;
        dec += t.decoded;
    }
    let pct = if all == 0 {
        0.0
    } else {
        dec as f64 * 100.0 / all as f64
    };
    writeln!(
        out,
        "fully parsed payload: {dec} / {all} bytes ({pct:.4} %)"
    )?;
    let mpi_total: u64 = msgs.values().map(|m| m.payload).sum();
    let ft: u64 = msgs.values().map(|m| m.field_table).sum();
    writeln!(
        out,
        "type-4: {} (category, message) pairs; field-table-shaped {ft} / {mpi_total} bytes",
        msgs.len()
    )?;
    let mut top: Vec<_> = msgs.iter().collect();
    top.sort_by_key(|(_, m)| std::cmp::Reverse(m.payload));
    writeln!(
        out,
        " cat message  packets  payload_bytes  field_table_shaped_bytes"
    )?;
    for ((c, id), m) in top.iter().take(40) {
        writeln!(
            out,
            "{c:>4} {id:#06x} {:>8} {:>14} {:>18}",
            m.packets, m.payload, m.field_table
        )?;
    }
    logical.write(&mut out)?;
    if logical.violations > 0 || section_violations > 0 {
        return Err(std::io::Error::other("logical accounting invariant violated").into());
    }
    if failed != 0 || unread_sections != 0 {
        return Err(std::io::Error::other(format!(
            "coverage report is incomplete: {failed} framing failures, {unread_sections} unread sections"
        ))
        .into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(kind: u16, payload: &[u8]) -> Packet<'_> {
        Packet {
            kind,
            payload,
            offset: 0,
            time_ms: 0,
            has_timestamp: false,
        }
    }

    /// Runs `parsed_bytes` and checks the logical invariant: decoded,
    /// padding and items add up to the logical size.
    fn parse(p: &Packet<'_>, state: &mut EcsState, lg: &mut Logical) -> Option<Result<u64, ()>> {
        parse_for_format(p, FORMAT_18C2D, state, lg)
    }

    fn parse_for_format(
        p: &Packet<'_>,
        format: u32,
        state: &mut EcsState,
        lg: &mut Logical,
    ) -> Option<Result<u64, ()>> {
        let r = parsed_bytes(p, format, state, lg);
        let items: u64 = lg.items.iter().map(|i| i.3).sum();
        assert_eq!(
            lg.decoded().unwrap() + lg.padding + items,
            lg.bits().unwrap()
        );
        r
    }

    /// A type-8 table of 32 receive classes (6-bit ids) whose id 0 is `hash`.
    fn synced(hash: u32) -> EcsState {
        let mut state = EcsState::new();
        let mut sync = vec![32, 0];
        sync.extend_from_slice(&hash.to_le_bytes());
        for i in 1..32u32 {
            sync.extend_from_slice(&(0xFFFF_FF00 | i).to_le_bytes());
        }
        sync.extend_from_slice(&[0, 0]);
        let r = parse(&packet(8, &sync), &mut state, &mut Logical::default());
        assert!(matches!(r, Some(Ok(_))));
        assert_eq!(state.classes.as_ref().unwrap().id_bits(), 6);
        state
    }

    #[test]
    fn format_18c37_coverage_uses_synced_hash_without_enabling_other_bodies() {
        let hash = ecs::message_class::SPAWN_BULLET;
        let mut state = synced(hash);
        let mut lg = Logical::default();
        let mut bullet = vec![ecs::kind::ENTITY_MSG, 1, 0, 0]; // class index 0, parity 0
        // All varints take one byte and kind 0 carries the final float.
        bullet.extend([0; 46]); // 3 flag bits + 45 bytes + 5 padding bits
        let p = packet(6, &bullet);
        assert_eq!(
            parsed_bytes(&p, FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(bullet.len() as u64)),
        );
        assert_eq!(lg.padding, 5);
        assert!(lg.items.is_empty());

        // The same receive ID in a linked continuation must stay raw until
        // that part receives its own sync. Preserve registry completeness.
        state.begin_ordinary_part(FORMAT_18C37, 1, true);
        assert!(state.registry_complete);
        assert_eq!(parsed_bytes(&p, FORMAT_18C37, &mut state, &mut lg), None);
        assert_eq!(lg.items[0].0, Cat::Unsupported);
        assert_eq!(lg.items[0].3, bullet.len() as u64 * 8);

        state = synced(0xDEAD_C0DE);
        assert_eq!(
            parsed_bytes(&p, FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(4))
        );
        assert_eq!(lg.items[0].0, Cat::Unsupported);
        assert_eq!(lg.items[0].3, 46 * 8);
        assert_eq!(
            parsed_bytes(&packet(2, &[0]), FORMAT_18C37, &mut state, &mut lg),
            Some(Err(())),
        );
        assert_eq!(
            parsed_bytes(&p, FORMAT_18C37 + 1, &mut state, &mut lg),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn collect_reads_each_directory_once_through_symlinks() {
        let root = std::env::temp_dir().join(format!("wrpl_collect_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let sub = root.join("a");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("0000.wrpl"), b"").unwrap();
        std::fs::write(sub.join("notes.txt"), b"").unwrap();
        // A link cycle back to the root and two more links to `a`.
        std::os::unix::fs::symlink(&root, sub.join("up")).unwrap();
        std::os::unix::fs::symlink(&sub, root.join("b")).unwrap();
        std::os::unix::fs::symlink(&sub, root.join("c")).unwrap();
        let (mut files, mut dirs) = (Vec::new(), std::collections::HashSet::new());
        let r = collect(&root, &mut files, &mut dirs);
        let _ = std::fs::remove_dir_all(&root);
        r.unwrap();
        assert_eq!(files, [sub.join("0000.wrpl")]);
    }

    #[test]
    fn decoder_state_follows_only_the_ordinary_part_chain() {
        assert_eq!(next_ordinary_part(true, 0), Some(1));
        assert_eq!(next_ordinary_part(true, 1), Some(3)); // part 2 is a seek snapshot
        assert_eq!(next_ordinary_part(true, u16::MAX), None);
        assert_eq!(next_ordinary_part(false, 1), Some(2));
    }

    #[test]
    fn entity_messages_need_an_established_id_width() {
        let payload = [ecs::kind::ENTITY_MSG, 5, 0, 0];
        let label = "type-6 message-id width";
        // No type-8 table in this part: the width is unknown.
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &payload), &mut EcsState::new(), &mut lg),
            None
        );
        assert_eq!(lg.items, [(Cat::Unsupported, label, 0, 32)]);
        // A table of 64 receive classes implies 7-bit ids.
        let mut sync = 64u16.to_le_bytes().to_vec();
        sync.extend((0..64u32).flat_map(u32::to_le_bytes));
        sync.extend([0, 0]);
        let mut state = EcsState::new();
        assert!(matches!(
            parse(&packet(8, &sync), &mut state, &mut Logical::default()),
            Some(Ok(_))
        ));
        let mut lg = Logical::default();
        assert_eq!(parse(&packet(6, &payload), &mut state, &mut lg), None);
        assert_eq!(lg.items, [(Cat::Unsupported, label, 7, 32)]);
    }

    #[test]
    fn construction_without_complete_registry_stays_opaque() {
        // One construction block of one byte: template id 0. With a complete
        // registry it starts a definition and is truncated. After a missing
        // part it may be a reference, so it must not be read as a definition.
        let payload = [ecs::kind::CREATION, 0, 5, 0, 1, 0];
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &payload), &mut state, &mut lg),
            Some(Err(()))
        );
        let mut state = EcsState::new();
        state.registry_complete = false;
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &payload), &mut state, &mut lg),
            Some(Ok(5))
        );
        assert_eq!(lg.items.iter().map(|i| i.3).sum::<u64>(), 8);
        assert_eq!(state.registry.template_slots(), 0);
    }

    #[test]
    fn malformed_type8_drops_the_previous_message_table() {
        let mut state = synced(ecs::message_class::BOMBING_ZONE_STATE_CHANGED);
        assert!(state.classes.is_some());
        let r = parse(&packet(8, &[1]), &mut state, &mut Logical::default());
        assert_eq!(r, Some(Err(())));
        assert!(state.classes.is_none());
    }

    #[test]
    fn ecs_coverage_does_not_count_unread_message_bytes_as_typed() {
        // Full 930-bit snapshot, then nine uninterpreted bits inside the stream.
        let mut physics = [0; 125];
        physics[..7].copy_from_slice(&[4, 1, 2, 3, 4, 0xAB, 7]); // 939 bits
        physics[123..].copy_from_slice(&[0x35, 0xE0]);
        let mut lg = Logical::default();
        for (hash, body, opaque, padding) in [
            (
                ecs::message_class::BOMBING_ZONE_STATE_CHANGED,
                &[1, 2, 3, 4][..],
                0,
                0,
            ),
            (
                ecs::message_class::PROJECTILE_PHYS_STATE,
                &physics[..],
                2, // nine opaque suffix bits, five final-byte padding bits
                5,
            ),
        ] {
            let mut state = synced(hash);
            let mut payload = vec![ecs::kind::ENTITY_MSG, 5, 0, 0];
            payload.extend_from_slice(body);
            let typed = payload.len() as u64 - opaque;
            assert_eq!(
                parse(&packet(6, &payload), &mut state, &mut lg),
                Some(Ok(typed))
            );
            let unread = if opaque == 0 { 0 } else { 9 };
            assert_eq!(lg.items.iter().map(|i| i.3).sum::<u64>(), unread);
            assert_eq!(lg.padding, padding);
            payload.push(0xAB);
            assert_eq!(
                parse(&packet(6, &payload), &mut state, &mut lg),
                Some(Ok(typed))
            );
            // The extra byte is opaque in the logical metric, not padding.
            let last = lg.items.last().unwrap();
            assert_eq!(
                (last.0, last.1, last.3),
                (Cat::Opaque, "type-6 message trailing bytes", 8)
            );
            assert_eq!(lg.padding, padding);
        }
    }

    #[test]
    fn logical_counts_compressed_blocks_decompressed() {
        let mut state = synced(ecs::message_class::BOMBING_ZONE_STATE_CHANGED);
        let mut lg = Logical::default();
        // Literal-only LZ4 block holding the 4-byte body.
        let payload = [ecs::kind::ENTITY_MSG_COMPRESSED, 5, 0, 0, 0x40, 1, 2, 3, 4];
        // Wire metric: the stored block stays opaque.
        assert_eq!(
            parse(&packet(6, &payload), &mut state, &mut lg),
            Some(Ok(4))
        );
        // Logical: 4 header bytes + 4 decompressed bytes, all decoded. The
        // 5 block bytes are not counted a second time.
        assert_eq!((lg.wire, lg.bits(), lg.decoded()), (72, Some(64), Some(64)));
        assert_eq!(lg.block, Some(("lz4", 40, 32)));
        let mut report = LogicalReport::default();
        report.add(6, &lg);
        assert_eq!(report.codecs["lz4"], (1, 40, 32));
        assert_eq!(report.types[&6].decoded, 64);
    }

    #[test]
    fn terrain_frame_is_opaque_on_wire_but_decoded_logically() {
        let snapshot = [
            0, 0x58, 0x23, 0xf1, // session object and terrain snapshot message
            0xa8, 1, 1, 18, 9, // 168 bits, zstd tag, compressed/expanded sizes
            0x28, 0xb5, 0x2f, 0xfd, 0x20, 9, 73, 0, 0, // zstd, one raw block
            3, 0, 56, 0, 0, 0, 127, 5, 1, // tile 3, one run at cell 5
        ];
        let update = [
            0, 0x58, 0x22, 0xf1, // session object and terrain update message
            0x90, 1, 1, 15, 6, // 144 bits, zstd tag, compressed/expanded sizes
            0x28, 0xb5, 0x2f, 0xfd, 0x20, 6, 49, 0, 0, // zstd, one raw block
            1, 3, 0, 127, 1, 5, // one group: tile 3, height 127, cell 5
        ];
        for (payload, block) in [(&snapshot[..], (144, 72)), (&update[..], (120, 48))] {
            let mut lg = Logical::default();
            assert_eq!(
                parse(&packet(4, payload), &mut EcsState::new(), &mut lg),
                Some(Ok(9))
            );
            assert_eq!(lg.decoded(), Some(72 + block.1));
            assert_eq!(lg.block, Some(("zstd", block.0, block.1)));
            assert!(lg.items.is_empty());
        }
    }

    #[test]
    fn logical_categories_for_unsupported_and_malformed() {
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        // Unknown type-4 class: the whole packet, keyed by category/message.
        let mpi = [0x01, 0x00, 0x34, 0x12, 1, 2];
        assert_eq!(parse(&packet(4, &mpi), &mut state, &mut lg), None);
        let key = mpi_key(&mpi::envelope(&mpi).unwrap().unwrap());
        assert_eq!(key & 0xFFFF, 0x1234);
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "type-4 message class", key, 48)]
        );
        // Unknown packet type.
        assert_eq!(parse(&packet(99, &[1, 2]), &mut state, &mut lg), None);
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "unknown packet type", 99, 16)]
        );
        // A type-6 kind replays do not use: malformed.
        assert_eq!(
            parse(&packet(6, &[0x99, 0]), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(lg.items, [(Cat::Malformed, "packet", 6, 16)]);
        assert_eq!((lg.block, lg.decoded()), (None, Some(0)));
        let mut report = LogicalReport::default();
        report.add(6, &lg);
        assert_eq!(report.types[&6].cat, [0, 0, 16]);
    }

    #[test]
    fn logical_invariant_violations_are_counted() {
        let mut lg = Logical::default();
        lg.reset(2);
        lg.add(Cat::Opaque, "x", 0, 17);
        assert_eq!(lg.decoded(), None);
        lg.reset(2);
        lg.expand("lz4", 3, 100);
        assert_eq!(lg.bits(), None);
        let mut report = LogicalReport::default();
        report.add(6, &lg);
        assert_eq!((report.violations, report.types.len()), (1, 0));
    }

    #[test]
    fn set_whole_drops_partial_results() {
        let mut lg = Logical::default();
        lg.reset(10);
        lg.expand("lz4", 6, 20);
        lg.padding = 3;
        lg.add(Cat::Opaque, "x", 1, 40);
        lg.set_whole(Cat::Malformed, "packet", 6);
        assert_eq!((lg.block, lg.padding, lg.bits()), (None, 0, Some(80)));
        assert_eq!(lg.items, [(Cat::Malformed, "packet", 6, 80)]);
    }

    #[test]
    fn failing_packet_drops_partial_results() {
        // Replication: update 1 (entity 5, one byte: end flag + 7 padding
        // bits) decodes and adds padding. Update 2 holds a change flag and
        // a truncated component index, so the packet fails.
        let mut bits: Vec<bool> = Vec::new();
        let mut put = |v: u32, n: u32| bits.extend((0..n).rev().map(|i| v >> i & 1 == 1));
        for data in [0x00, 0x80] {
            put(1, 1);
            put(0x0500, 16);
            put(1, 8);
            put(data, 8);
        }
        let mut payload = vec![ecs::kind::REPLICATION, 0, 0, 0, 0, 0, 0];
        for byte in bits.chunks(8) {
            payload.push(
                byte.iter()
                    .enumerate()
                    .fold(0, |b, (i, &x)| b | u8::from(x) << (7 - i)),
            );
        }
        let (mut state, mut lg) = (EcsState::new(), Logical::default());
        assert_eq!(
            parse(&packet(6, &payload), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(lg.padding, 0);
        assert_eq!(
            lg.items,
            [(Cat::Malformed, "packet", 6, payload.len() as u64 * 8)]
        );
        // The same packet with an end flag instead of update 2 keeps its
        // padding: 7 bits in the update, 6 after the end flag (bit 89).
        payload.truncate(7 + 4);
        payload.push(0);
        assert_eq!(
            parse(&packet(6, &payload), &mut state, &mut lg),
            Some(Ok(12))
        );
        assert_eq!((lg.padding, lg.items.len()), (13, 0));
    }

    /// Exact decoded / padding / item totals of small packets, derived from
    /// their layouts.
    #[test]
    fn logical_padding_and_unread_bits() {
        let mut lg = Logical::default();
        let totals = |lg: &Logical| {
            let items: Vec<_> = lg.items.iter().map(|i| (i.0, i.3)).collect();
            (lg.decoded().unwrap(), lg.padding, items)
        };
        let mut state = EcsState::new();
        // Chat: "ab", "c", code 1, flags 1 0, "" then 6 padding bits.
        let chat = [2, b'a', b'b', 1, b'c', 1, 0b1000_0000, 0];
        assert_eq!(parse(&packet(3, &chat), &mut state, &mut lg), Some(Ok(8)));
        assert_eq!(totals(&lg), (58, 6, vec![]));
        // 2.63.0.9 keeps the chat reader: same layout.
        let p = packet(3, &chat);
        assert_eq!(
            parsed_bytes(&p, FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(8))
        );
        assert_eq!(totals(&lg), (58, 6, vec![]));
        // Type 8 "unchanged": the reader stops after the 16-bit count.
        let sync = [0xFF, 0xFF, 0xAB];
        assert_eq!(parse(&packet(8, &sync), &mut state, &mut lg), Some(Ok(3)));
        assert_eq!(totals(&lg), (16, 0, vec![(Cat::Opaque, 8)]));
        // Empty replication: kind, time, sequence, end flag (decoded, 57 bits),
        // 7 bits to the byte boundary (padding), one unread byte (opaque).
        let repl = [ecs::kind::REPLICATION, 0, 0, 0, 0, 0, 0, 0, 0xAB];
        assert_eq!(parse(&packet(6, &repl), &mut state, &mut lg), Some(Ok(9)));
        assert_eq!(totals(&lg), (57, 7, vec![(Cat::Opaque, 8)]));
        // `0xF0CC` with field 6 (1 bit): u16 table offset 4, mask 0x40, the
        // bit and 7 padding bits, size code 1 (3 bits) and 5 padding bits.
        let f0cc = [0x01, 0x00, 0xCC, 0xF0, 4, 0, 0x40, 0x80, 0x20];
        assert_eq!(parse(&packet(4, &f0cc), &mut state, &mut lg), Some(Ok(9)));
        assert_eq!(totals(&lg), (60, 12, vec![]));
        // EventOnUnitLaunchShell copies two native gap bytes without
        // initializing them. Final byte after its fixed payload stays opaque.
        let mut state = synced(ecs::message_class::UNIT_LAUNCH_SHELL);
        let mut launch = [0; 25];
        launch[..2].copy_from_slice(&[ecs::kind::ENTITY_MSG, 5]);
        launch[7] = 2; // event body +3, bomb strategy
        launch[10..12].copy_from_slice(&[0x53, 3]);
        assert_eq!(
            parse(&packet(6, &launch), &mut state, &mut lg),
            Some(Ok(24))
        );
        assert_eq!(totals(&lg), (176, 16, vec![(Cat::Opaque, 8)]));
        launch[7] = 1; // unestablished layout gap for this type
        assert_eq!(
            parse(&packet(6, &launch), &mut state, &mut lg),
            Some(Ok(22))
        );
        assert_eq!(
            totals(&lg),
            (176, 0, vec![(Cat::Opaque, 16), (Cat::Opaque, 8)])
        );

        // das_net event with a zero-bit stream (no type hash): the 8-bit body
        // is malformed. The wire metric is unchanged (whole packet parsed).
        let mut state = synced(ecs::message_class::DAS_NET_EVENT);
        let das = [ecs::kind::ENTITY_MSG, 5, 0, 0, 0];
        assert_eq!(parse(&packet(6, &das), &mut state, &mut lg), Some(Ok(5)));
        assert_eq!(totals(&lg), (32, 0, vec![(Cat::Malformed, 8)]));
        // Ammo event: no timers, one empty slot (17 significant bits in
        // the embedded stream). Seven sentinel-valued fill bits, one unread
        // byte at the outer event level, no outer rounding.
        let mut ammo = vec![ecs::kind::ENTITY_MSG, 5, 0, 0, 72];
        ammo.extend(0x68E5_3F5Du32.to_le_bytes());
        ammo.extend([17, 0, 2, 0xFF, 0xA5]);
        assert_eq!(
            parse(&packet(6, &ammo), &mut state, &mut lg),
            Some(Ok(ammo.len() as u64 - 1))
        );
        assert_eq!(totals(&lg), (97, 7, vec![(Cat::Opaque, 8)]));
        // Proximity event: the 32-bit part count is zero. One unread
        // significant bit in the embedded stream is distinct from its padding.
        let mut proximity = vec![ecs::kind::ENTITY_MSG, 5, 0, 0, 0xD0, 1];
        proximity.extend(0xB99F_9703u32.to_le_bytes());
        proximity.extend([0; 16]);
        proximity.extend([33, 0, 0, 0, 0, 0xFF]);
        assert_eq!(
            parse(&packet(6, &proximity), &mut state, &mut lg),
            Some(Ok(proximity.len() as u64 - 1))
        );
        assert_eq!(totals(&lg), (248, 7, vec![(Cat::Opaque, 1)]));

        // `0xF0AA` with one category-1 object: `invulnerable` (id 17, 1 bit,
        // typed) and id 140 (3 bits, subclass variable: opaque). 4 data
        // padding bits and 2 bits after the size table (codes 1 and 0 + 3).
        let obj = [7, 0, 2, 0x80, 0xD0, 17, 140, 0x20, 0x0C];
        let mut refl = vec![0x02, 0x58, 0xAA, 0xF0, 1, 0, 12, 0, 0xFF, 0x0F, 0x01];
        refl.extend(obj);
        assert_eq!(parse(&packet(4, &refl), &mut state, &mut lg), Some(Ok(11)));
        assert_eq!(totals(&lg), (151, 6, vec![(Cat::Opaque, 3)]));
        assert_eq!(lg.items[0].1, "reflectable variable, subclass unknown");
        assert_eq!(lg.items[0].2, 1 << 16 | 140);
    }

    #[test]
    fn logical_blk_pools_and_nested_compression() {
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            check_logical_weather_accounting(format);
        }
    }

    fn check_logical_weather_accounting(format: u32) {
        // Plain BLK with one bool slot and one unused name-map byte.
        let blk = [
            1, 1, 3, b'n', 0, 0xCC, 1, 1, 0, 0, 0, 0, 9, 1, 0xAA, 0xBB, 0xCC, 0, 1, 0,
        ];
        let weather = |b: &[u8]| {
            let mut p = vec![0, 0x58, 0xDF, 0xF0, 4 + b.len() as u8, 0, 2, b.len() as u8];
            p.extend_from_slice(b);
            let len = (1 + b.len() as u16) * 8;
            let v = (len as u8 & 0x7F) | 0x80;
            p.extend([
                v >> 3,
                (v << 5) | ((len >> 10) as u8),
                ((len >> 7) as u8) << 5,
            ]);
            p
        };
        let mut st = EcsState::new_for_format(format);
        let mut lg = Logical::default();
        let plain = weather(&blk);
        assert_eq!(
            parse_for_format(&packet(4, &plain), format, &mut st, &mut lg),
            Some(Ok(plain.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "weather DataBlock", 0x000B_F0DF, 8)]
        );
        assert_eq!(lg.padding, 29);
        let decoded = lg.decoded().unwrap();

        let mut packed = vec![
            2,
            (9 + blk.len()) as u8,
            0,
            0,
            0x28,
            0xB5,
            0x2F,
            0xFD,
            0x20,
            blk.len() as u8,
        ];
        packed.extend_from_slice(&(1 | (blk.len() as u32) << 3).to_le_bytes()[..3]);
        packed.extend(blk);
        let p = weather(&packed);
        assert_eq!(
            parse_for_format(&packet(4, &p), format, &mut st, &mut lg),
            Some(Ok(15))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "weather DataBlock", 0x000B_F0DF, 8)]
        );
        assert_eq!(lg.padding, 29);
        assert_eq!(lg.decoded(), Some(decoded + 32));

        // Another category-11 recipient does not share the session codec.
        let mut other = plain;
        other[0] = 2;
        assert_eq!(
            parse_for_format(&packet(4, &other), format, &mut st, &mut lg),
            None
        );
    }

    #[test]
    fn player_uid_accounts_for_only_the_native_unknown_member() {
        // One category-14 object, one IdFields entry (id 2), 90-byte UID.
        let mut p = vec![2, 0x58, 0xAA, 0xF0, 1, 0, 100, 0, 1, 0x70];
        p.extend([95, 0, 1, 0x80]); // table offset, one 8-bit id
        p.extend(1234i64.to_le_bytes());
        p.extend([b'n', 0]);
        p.extend([0xA5; 63]); // name-slot fill, not its name or opaque member
        p.extend([0xEB; 16]); // opaque even when this member contains all zeroes
        p.extend([9, 2, 0x1A, 0, 0xA0]); // tag, id, explicit field size 720 bits
        let mut lg = Logical::default();
        let mut st = EcsState::new();
        assert_eq!(parse(&packet(4, &p), &mut st, &mut lg), Some(Ok(10)));
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "player UID member", 14 << 16 | 2, 128)]
        );
        assert_eq!(lg.padding, 63 * 8 + 5);
        assert_eq!(lg.decoded(), Some(227));
    }

    #[test]
    fn aircraft_grid_suffix_is_not_padding() {
        // Explicit end-of-units id, 12-byte trailer, grid sentinel, then
        // one unrelated byte (not enough for a pair), all one bit unaligned.
        let mut payload = vec![0x80];
        for b in [0xFF, 0x7F]
            .into_iter()
            .chain([0; 12])
            .chain([0xFF, 0x7F, 0xA5])
        {
            *payload.last_mut().unwrap() |= b >> 1;
            payload.push(b << 7);
        }
        let mut lg = Logical::default();
        let mut state = EcsState::new();
        assert_eq!(
            parse(&packet(2, &payload), &mut state, &mut lg),
            Some(Ok(17))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "aircraft grid unread bytes", 0, 8)]
        );
        assert_eq!(lg.padding, 7);
        assert_eq!(lg.decoded(), Some(129));
    }

    #[test]
    fn contact_effect_record_padding_is_not_decoded_or_opaque() {
        let mut data = [0xA5; 29]; // 4-byte MPI envelope + count + one 24-byte record
        data[..5].copy_from_slice(&[1, 0, 0x48, 0xD0, 1]);
        let mut lg = Logical::default();
        let mut state = EcsState::new();
        assert_eq!(parse(&packet(4, &data), &mut state, &mut lg), Some(Ok(29)));
        assert_eq!(lg.padding, 88);
        assert_eq!(lg.decoded(), Some(144));
        assert!(lg.items.is_empty());

        let truncated = &data[..28];
        assert_eq!(
            parse(&packet(4, truncated), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(lg.padding, 0);
        assert_eq!(lg.decoded(), Some(0));
        assert_eq!((lg.items[0].0, lg.items[0].3), (Cat::Malformed, 224));
    }

    #[test]
    fn inventory_keys_are_bounded() {
        let mut report = LogicalReport::default();
        let mut lg = Logical::default();
        for key in 0..MAX_INVENTORY_KEYS as u32 + 10 {
            lg.reset(1);
            lg.add(Cat::Unsupported, "x", key, 8);
            report.add(6, &lg);
        }
        assert_eq!(report.items.len(), MAX_INVENTORY_KEYS + 1);
        assert_eq!(report.items[&(Cat::Unsupported, 6, "x", None)], (10, 80));
        assert_eq!(
            report.types[&6].cat[1],
            (MAX_INVENTORY_KEYS as u64 + 10) * 8
        );
    }

    #[test]
    fn category_5_zone_type_tracks_across_packets() {
        let mut lg = Logical::default();
        let mut state = EcsState::new();
        // Packet 1: category-5 zone index 1 (oid 0x2801) carrying id 69 (iconIdx,
        // 8 bits = size code 2 -> 0x40) establishes CaptureZone (type 1).
        let obj1 = [6, 0, 1, 0x80, 0x01, 69, 0x40];
        let mut pkt1 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj1.len() + 2) as u8,
            0,
            0x01,
            0x28,
        ];
        pkt1.extend(obj1);
        // Bad list suffix must not prime an otherwise unknown subclass.
        let mut bad = pkt1.clone();
        bad.push(0xFF);
        assert_eq!(parse(&packet(4, &bad), &mut state, &mut lg), Some(Err(())));
        assert!(!state.zone_types.contains_key(&1));
        assert_eq!(parse(&packet(4, &pkt1), &mut state, &mut lg), Some(Ok(10)));
        assert!(lg.items.is_empty());
        // Packet 2: same zone index 1 carrying only id 67 (mpTimeX100, 8 bits = -100)
        // decodes using the remembered zone type 1.
        let obj2 = [6, 0, 1, 0x80, 0x9C, 67, 0x40];
        let mut pkt2 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj2.len() + 2) as u8,
            0,
            0x01,
            0x28,
        ];
        pkt2.extend(obj2);
        assert_eq!(parse(&packet(4, &pkt2), &mut state, &mut lg), Some(Ok(10)));
        assert!(lg.items.is_empty());
        // Packet 3: unseen zone index 2 (oid 0x2802) carrying only id 67 (32 bits,
        // size code 4 -> 0x80) stays opaque (field sizes are never used).
        let obj3 = [9, 0, 1, 0x80, 0x00, 0x00, 0x80, 0x3F, 67, 0x80];
        let mut pkt3 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj3.len() + 2) as u8,
            0,
            0x02,
            0x28,
        ];
        pkt3.extend(obj3);
        assert_eq!(parse(&packet(4, &pkt3), &mut state, &mut lg), Some(Ok(10)));
        assert_eq!(lg.items.len(), 1);
        assert_eq!(
            (lg.items[0].0, lg.items[0].2, lg.items[0].3),
            (Cat::Opaque, 5 << 16 | 67, 32)
        );
    }

    #[test]
    fn replicas_d039_resolves_category_5_zone_and_accounts_variants() {
        let mut lg = Logical::default();
        let mut state = EcsState::new();
        // Packet 1: 0xD039 plain message creating BombingZone (class 1) with
        // base container field 1 (zone_id = 3, 8 bits) and empty sub-container.
        // Base IdFields (7 bytes): table=6, count=1|0x8000, val=3, id=1, size=0x40 (5 pad bits).
        // Sub IdFields (4 bytes): table=4, count=0 -> 0 pad bits.
        let mut d039 = vec![0x02, 0x58, 0x39, 0xD0, 0x00, 0x01, 0x00, 1];
        d039.extend([6, 0, 1, 0x80, 3, 1, 0x40]);
        d039.extend([4, 0, 0, 0]);
        assert_eq!(
            parse(&packet(4, &d039), &mut state, &mut lg),
            Some(Ok(d039.len() as u64))
        );
        assert!(lg.items.is_empty());
        assert_eq!(lg.padding, 5);
        assert_eq!(state.zone_types.get(&3), Some(&0));

        // Packet 2: category-5 zone index 3 (oid 0x2803) carrying ONLY colliding
        // id 67 (32-bit f32 = 1.0f32 for BombingZone::curZoneIntegrity), resolved via 0xD039.
        let obj = [9, 0, 1, 0x80, 0x00, 0x00, 0x80, 0x3F, 67, 0x80];
        let mut refl = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj.len() + 2) as u8,
            0,
            0x03,
            0x28,
        ];
        refl.extend(obj);
        assert_eq!(parse(&packet(4, &refl), &mut state, &mut lg), Some(Ok(10)));
        assert!(lg.items.is_empty());

        // Packet 3: 0xD039 zstd-compressed empty singleton record (class 5 FlightModelWrap).
        let raw = [5u8];
        let mut frame = vec![0x28, 0xB5, 0x2F, 0xFD, 0x20, raw.len() as u8];
        let block = ((raw.len() as u32) << 3) | 1;
        frame.extend_from_slice(&block.to_le_bytes()[..3]);
        frame.extend_from_slice(&raw);
        let mut d039_z = vec![0x02, 0x58, 0x39, 0xD0, 0x00, 0x01, 0x80];
        d039_z.push(frame.len() as u8);
        d039_z.push(raw.len() as u8);
        d039_z.extend_from_slice(&frame);
        assert_eq!(
            parse(&packet(4, &d039_z), &mut state, &mut lg),
            Some(Ok((d039_z.len() - frame.len()) as u64))
        );
        assert!(lg.items.is_empty());
        assert_eq!(lg.block, Some(("zstd", frame.len() as u64 * 8, 8)));

        // Packet 4: 0xD039 unsupported static-only class (class 17 RaceMode) preserved raw.
        let d039_unsup = [0x02, 0x58, 0x39, 0xD0, 0x00, 0x01, 0x00, 17, 0xAA, 0xBB];
        assert_eq!(
            parse(&packet(4, &d039_unsup), &mut state, &mut lg),
            Some(Ok((d039_unsup.len() - 2) as u64))
        );
        assert_eq!(lg.items, [(Cat::Unsupported, "replica class", 17, 16)]);

        // Packet 5: 0xD039 malformed (count=2, only 1 singleton record -> truncated).
        let d039_bad = [0x02, 0x58, 0x39, 0xD0, 0x00, 0x02, 0x00, 5];
        assert_eq!(
            parse(&packet(4, &d039_bad), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Malformed,
                "type-4 message",
                11 << 16 | u32::from(mpi::id::REPLICAS),
                d039_bad.len() as u64 * 8
            )]
        );

        // Packet 6: 0xD039 malformed multi-record packet rolls back pending zone_types
        // (record 1 creates BombingZone zone_id=9, record 2 is truncated).
        let mut d039_rollback = vec![0x02, 0x58, 0x39, 0xD0, 0x00, 0x02, 0x00, 1];
        d039_rollback.extend([6, 0, 1, 0x80, 9, 1, 0x40]);
        d039_rollback.extend([4, 0, 0, 0]);
        assert_eq!(
            parse(&packet(4, &d039_rollback), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(state.zone_types.get(&9), None);

        // Packet 7: 0xD039 plain Wing record with unknown field 99 (8 bits -> Opaque) and
        // malformed field 2 (expected u8 = 8 bits, given 1 bit -> Malformed).
        // Container: table=7, count=2|0x8000, data=[0x00, 0x80] (9 bits + 7 pad), ids=[99, 2],
        // sizes=[code 2 (010), code 1 (001)] = 010_001_00 = 0x44 (2 pad bits).
        let mut d039_fields = vec![0x02, 0x58, 0x39, 0xD0, 0x00, 0x01, 0x00, 23];
        d039_fields.extend([8, 0, 2, 0x80, 0xAB, 0x80, 99, 2, 0x44]);
        assert_eq!(
            parse(&packet(4, &d039_fields), &mut state, &mut lg),
            Some(Ok(d039_fields.len() as u64 - 2)) // 9 opaque+malformed bits -> ceil(9/8)=2 wire bytes
        );
        assert_eq!(
            lg.items,
            [
                (Cat::Opaque, "replica field", 23 << 16 | 99, 8),
                (Cat::Malformed, "replica field value", 23 << 16 | 2, 1),
            ]
        );
    }

    #[test]
    fn capture_zone_midpoint_coverage_distinguishes_valid_and_wrong_width() {
        let mut d039 = vec![0x02, 0x58, 0x39, 0xD0, 0, 1, 0, 2];
        d039.extend([4, 0, 0, 0]); // empty base
        // Subclass: 1-bit payload, field 20, compact width code 1.
        d039.extend([6, 0, 1, 0x80, 0x80, 20, 0x20]);
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &d039), &mut state, &mut lg),
            Some(Ok(d039.len() as u64))
        );
        assert!(lg.items.is_empty());

        // Width code 2 declares an 8-bit field. The record still frames.
        *d039.last_mut().unwrap() = 0x40;
        assert_eq!(
            parse(&packet(4, &d039), &mut state, &mut lg),
            Some(Ok(d039.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Malformed, "replica field value", 0x21014, 8)]
        );
    }

    #[test]
    fn projectile_sync_f11a_attached_guidance_accounting() {
        fn build_f11a(attached_bits: &[bool]) -> Vec<u8> {
            fn put(bits: &mut Vec<bool>, v: u64, n: u32) {
                for k in (0..n).rev() {
                    bits.push((v >> k) & 1 == 1);
                }
            }
            fn le(bits: &mut Vec<bool>, v: u64, bytes: u32) {
                for i in 0..bytes {
                    put(bits, (v >> (8 * i)) & 0xFF, 8);
                }
            }
            let mut bits: Vec<bool> = Vec::new();
            put(&mut bits, 1, 8); // 1 rocket
            put(&mut bits, 0b00, 2);
            le(&mut bits, 0x42, 4); // entity
            put(&mut bits, 0, 1);
            le(&mut bits, 0, 4);
            le(&mut bits, 0, 4); // quantized pos
            put(&mut bits, 0, 8); // time = 0
            for _ in 0..3 {
                le(&mut bits, 0, 4);
            }
            for _ in 0..6 {
                le(&mut bits, 0, 2);
            }
            put(&mut bits, 0, 1); // no angle
            put(&mut bits, 0, 8); // mask = 0
            le(&mut bits, 0, 4); // attached.value
            put(&mut bits, 0, 1); // attached.flag
            le(&mut bits, attached_bits.len() as u64, 2);
            bits.extend_from_slice(attached_bits);
            put(&mut bits, 0, 16); // 0 bombs, 0 torpedoes
            let mut pkt = vec![0x02, 0x58, 0x1A, 0xF1];
            // LEB128 sub-stream bit length (fits in 2 bytes for these fixtures).
            let mut len = bits.len() as u32;
            loop {
                let b = (len & 0x7F) as u8;
                len >>= 7;
                pkt.push(if len != 0 { b | 0x80 } else { b });
                if len == 0 {
                    break;
                }
            }
            for chunk in bits.chunks(8) {
                let byte = chunk
                    .iter()
                    .enumerate()
                    .fold(0u8, |a, (i, &b)| a | (u8::from(b) << (7 - i)));
                pkt.push(byte);
            }
            pkt
        }
        let bits_of = |bs: &[u8]| -> Vec<bool> {
            bs.iter()
                .flat_map(|&b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
                .collect()
        };

        let mut lg = Logical::default();
        let mut state = EcsState::new();

        // Decoded SACLOS attached guidance (tag 6 + u8 = 16 bits): 0 opaque/unsupported/malformed.
        let pkt_ok = build_f11a(&bits_of(&[6, 1]));
        assert_eq!(
            parse(&packet(4, &pkt_ok), &mut state, &mut lg),
            Some(Ok(pkt_ok.len() as u64))
        );
        assert!(lg.items.is_empty());

        // Unsupported guidance tag 9 (16 bits): Cat::Unsupported and 2 wire bytes excluded.
        let pkt_unsup = build_f11a(&bits_of(&[9, 0xAA]));
        assert_eq!(
            parse(&packet(4, &pkt_unsup), &mut state, &mut lg),
            Some(Ok(pkt_unsup.len() as u64 - 2))
        );
        assert_eq!(lg.items, [(Cat::Unsupported, "0xF11A guidance tag", 9, 16)]);

        // Truncated known tag 6 (only 8 bits): Cat::Malformed and 1 wire byte excluded.
        let pkt_bad = build_f11a(&bits_of(&[6]));
        assert_eq!(
            parse(&packet(4, &pkt_bad), &mut state, &mut lg),
            Some(Ok(pkt_bad.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Malformed,
                "0xF11A attached guidance",
                11 << 16 | u32::from(mpi::id::PROJECTILE_SYNC),
                8
            )]
        );

        // Sub-byte malformed attached payload (5 bits): Cat::Malformed and div_ceil(8) = 1 wire byte excluded.
        let pkt_short = build_f11a(&[false, true, false, true, false]);
        assert_eq!(
            parse(&packet(4, &pkt_short), &mut state, &mut lg),
            Some(Ok(pkt_short.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Malformed,
                "0xF11A attached guidance",
                11 << 16 | u32::from(mpi::id::PROJECTILE_SYNC),
                5
            )]
        );
    }

    #[test]
    fn aircraft_length_block_guidance_lock_accounting() {
        fn build_aircraft(block_bits: &[bool]) -> Vec<u8> {
            fn put(bits: &mut Vec<bool>, v: u64, n: u32) {
                for k in (0..n).rev() {
                    bits.push((v >> k) & 1 == 1);
                }
            }
            fn le(bits: &mut Vec<bool>, v: u64, bytes: u32) {
                for i in 0..bytes {
                    put(bits, (v >> (8 * i)) & 0xFF, 8);
                }
            }
            fn var(bits: &mut Vec<bool>, mut v: u32) {
                loop {
                    let b = (v & 0x7F) as u8;
                    v >>= 7;
                    put(bits, u64::from(if v != 0 { b | 0x80 } else { b }), 8);
                    if v == 0 {
                        break;
                    }
                }
            }
            let mut bits = Vec::new();
            put(&mut bits, 1, 1);
            var(&mut bits, 1);
            put(&mut bits, 0, 3); // no-update=0, flags=00
            put(&mut bits, 0, 1);
            le(&mut bits, 0, 4);
            put(&mut bits, 0, 2); // lead_bit_1=0, flag_block=0
            put(&mut bits, 0, 8); // weapons zigzag count = 0
            for _ in 0..5 {
                le(&mut bits, 0, 4); // pos, orient, vel
            }
            while !bits.len().is_multiple_of(8) {
                bits.push(false);
            }
            for _ in 0..7 {
                put(&mut bits, 0, 8); // control block
            }
            put(&mut bits, 0, 8); // engines = 0
            put(&mut bits, 0, 8); // sensors = 0
            put(&mut bits, 0, 8); // countermeasures = 0
            put(&mut bits, 0, 4); // targets = 0
            put(&mut bits, 0, 1); // i16_pair = 0
            put(&mut bits, 1, 1); // length_block = 1
            le(&mut bits, block_bits.len() as u64, 4);
            bits.extend_from_slice(block_bits);
            put(&mut bits, 1, 1);
            var(&mut bits, u32::from(aircraft::END_ID));
            for _ in 0..12 {
                put(&mut bits, 0, 8); // trailer
            }
            bits.chunks(8)
                .map(|c| {
                    c.iter()
                        .enumerate()
                        .fold(0u8, |a, (i, &b)| a | (u8::from(b) << (7 - i)))
                })
                .collect()
        }
        let bits_of = |bs: &[u8]| -> Vec<bool> {
            bs.iter()
                .flat_map(|&b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
                .collect()
        };

        let mut lg = Logical::default();
        let mut state = EcsState::new();

        // Valid 9-slot block: slot 0 = SACLOS (tag 6 + u8 = 16 bits), slots 1..9 empty.
        let mut ok_blk = vec![true];
        ok_blk.extend(bits_of(&[1, 0, 0, 0, 6, 0x2A]));
        ok_blk.extend([false; 8]);
        let pkt_ok = build_aircraft(&ok_blk);
        assert_eq!(
            parse(&packet(2, &pkt_ok), &mut state, &mut lg),
            Some(Ok(pkt_ok.len() as u64))
        );
        assert!(lg.items.is_empty());

        // Unsupported tag 9 in slot 0 with 19-bit suffix: Cat::Unsupported and div_ceil(19, 8) = 3 wire bytes excluded.
        let mut unsup_blk = vec![true];
        unsup_blk.extend(bits_of(&[1, 0, 0, 0, 9, 0xFF]));
        unsup_blk.extend([true, false, true]);
        let pkt_unsup = build_aircraft(&unsup_blk);
        assert_eq!(
            parse(&packet(2, &pkt_unsup), &mut state, &mut lg),
            Some(Ok(pkt_unsup.len() as u64 - 3))
        );
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "aircraft guidance-lock tag", 9, 19)]
        );

        // Malformed 5-bit length block: Cat::Malformed and div_ceil(5, 8) = 1 wire byte excluded.
        let pkt_bad = build_aircraft(&[false, true, false, true, false]);
        assert_eq!(
            parse(&packet(2, &pkt_bad), &mut state, &mut lg),
            Some(Ok(pkt_bad.len() as u64 - 1))
        );
        assert_eq!(lg.items, [(Cat::Malformed, "aircraft length block", 0, 5)]);

        // Trailing bit after 9 empty slots (10 bits): Cat::Malformed and div_ceil(10, 8) = 2 wire bytes excluded.
        let pkt_trail = build_aircraft(&[false; 10]);
        assert_eq!(
            parse(&packet(2, &pkt_trail), &mut state, &mut lg),
            Some(Ok(pkt_trail.len() as u64 - 2))
        );
        assert_eq!(lg.items, [(Cat::Malformed, "aircraft length block", 0, 10)]);

        // Rollback: unsupported length block followed by truncated tail drops partial items via set_whole.
        let pkt_trunc_tail = &pkt_unsup[..pkt_unsup.len() - 4];
        assert_eq!(
            parse(&packet(2, pkt_trunc_tail), &mut state, &mut lg),
            Some(Err(()))
        );
        assert!(lg.whole);
        assert_eq!(
            lg.items,
            [(
                Cat::Malformed,
                "aircraft unit",
                0,
                pkt_trunc_tail.len() as u64 * 8
            )]
        );
    }

    #[test]
    fn ground_sync_f074_guidance_lock_accounting() {
        fn build_f074(block_bits: &[bool], delta: Option<u8>) -> Vec<u8> {
            fn put(bits: &mut Vec<bool>, v: u64, n: u32) {
                for k in (0..n).rev() {
                    bits.push((v >> k) & 1 == 1);
                }
            }
            fn le(bits: &mut Vec<bool>, v: u64, bytes: u32) {
                for i in 0..bytes {
                    put(bits, (v >> (8 * i)) & 0xFF, 8);
                }
            }
            fn align(bits: &mut Vec<bool>) {
                while !bits.len().is_multiple_of(8) {
                    bits.push(false);
                }
            }
            let mut state_bits = Vec::new();
            put(&mut state_bits, 1, 8); // state = 1
            put(&mut state_bits, 0, 3); // motion=0, flag_z=0, flag_after_z=0
            put(&mut state_bits, 0, 8); // sensors = 0
            put(&mut state_bits, 0, 8); // countermeasures = 0
            put(&mut state_bits, 0, 4); // targets = 0
            align(&mut state_bits);
            let state_bytes: Vec<u8> = state_bits
                .chunks(8)
                .map(|c| {
                    c.iter()
                        .enumerate()
                        .fold(0u8, |a, (i, &b)| a | (u8::from(b) << (7 - i)))
                })
                .collect();

            let mut bits = Vec::new();
            le(&mut bits, 1, 2); // first = 1
            le(&mut bits, if delta.is_some() { 3 } else { 2 }, 2); // end
            le(&mut bits, u64::from(1.0f32.to_bits()), 4); // time
            le(&mut bits, 0, 2); // field
            // Unit 1: Full payload + length block
            put(&mut bits, 1, 1); // present
            put(&mut bits, 0, 4); // b=0, has_c=0, d=0, e=0
            put(&mut bits, 0, 2); // f=0, g=0
            put(&mut bits, 0, 8); // count_h = 0
            put(&mut bits, 1, 1); // payload (not inline)
            put(&mut bits, 1, 1); // full = true
            put(&mut bits, 0, 5); // dist = 0
            put(&mut bits, 0, 8); // seq lo
            put(&mut bits, 0, 5); // seq hi
            put(&mut bits, state_bytes.len() as u64, 8); // var_u16 len
            align(&mut bits);
            for &b in &state_bytes {
                put(&mut bits, u64::from(b), 8);
            }
            put(&mut bits, 0, 2); // words_j=0, slots=0
            put(&mut bits, 0b11, 2); // outer + inner guidance-lock presence bits
            le(&mut bits, block_bits.len() as u64, 4);
            bits.extend_from_slice(block_bits);
            align(&mut bits);
            if let Some(delta) = delta {
                // Unit 2: Delta referencing a missing base.
                put(&mut bits, 1, 1);
                put(&mut bits, 0, 4);
                put(&mut bits, 0, 2);
                put(&mut bits, 0, 8);
                put(&mut bits, 1, 1);
                put(&mut bits, 0, 1); // full = false (delta)
                put(&mut bits, 1, 5); // dist = 1 (unseen base!)
                put(&mut bits, 5, 8); // seq lo = 5
                put(&mut bits, 0, 5); // seq hi = 0
                put(&mut bits, 1, 8); // 1-byte delta
                align(&mut bits);
                put(&mut bits, u64::from(delta), 8);
                put(&mut bits, 0, 3);
                align(&mut bits);
            }
            let mut pkt = vec![0x02, 0x58, 0x74, 0xF0];
            let mut len = bits.len() as u32;
            loop {
                let b = (len & 0x7F) as u8;
                len >>= 7;
                pkt.push(if len != 0 { b | 0x80 } else { b });
                if len == 0 {
                    break;
                }
            }
            for chunk in bits.chunks(8) {
                let byte = chunk
                    .iter()
                    .enumerate()
                    .fold(0u8, |a, (i, &b)| a | (u8::from(b) << (7 - i)));
                pkt.push(byte);
            }
            pkt
        }
        let bits_of = |bs: &[u8]| -> Vec<bool> {
            bs.iter()
                .flat_map(|&b| (0..8).rev().map(move |i| (b >> i) & 1 == 1))
                .collect()
        };
        let key = 11 << 16 | u32::from(mpi::id::GROUND_SYNC);

        let mut lg = Logical::default();
        let mut state = EcsState::new();

        // Valid Group-B SACLOS slot (slot 5, key 4, tag 6, u8 1): 0 opaque/unsupported/malformed.
        let mut ok_blk = vec![false; 5];
        ok_blk.push(true);
        ok_blk.extend(bits_of(&[4, 0, 0, 0, 6, 1]));
        ok_blk.extend([false; 3]);
        let pkt_ok = build_f074(&ok_blk, None);
        assert_eq!(
            parse(&packet(4, &pkt_ok), &mut state, &mut lg),
            Some(Ok(pkt_ok.len() as u64))
        );
        assert!(lg.items.is_empty());

        // Unsupported tag 9 in slot 3 with 19-bit suffix: Cat::Unsupported, div_ceil(19, 8) = 3 wire bytes excluded.
        let mut unsup_blk = vec![false; 3];
        unsup_blk.push(true);
        unsup_blk.extend(bits_of(&[1, 0, 0, 0, 9, 0xFF]));
        unsup_blk.extend([true, false, true]);
        let pkt_unsup = build_f074(&unsup_blk, None);
        assert_eq!(
            parse(&packet(4, &pkt_unsup), &mut state, &mut lg),
            Some(Ok(pkt_unsup.len() as u64 - 3))
        );
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "0xF074 guidance-lock tag", 9, 19)]
        );

        // Malformed 5-bit length block: Cat::Malformed, div_ceil(5, 8) = 1 wire byte excluded.
        let pkt_bad = build_f074(&[false, true, false, true, false], None);
        assert_eq!(
            parse(&packet(4, &pkt_bad), &mut state, &mut lg),
            Some(Ok(pkt_bad.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Malformed, "0xF074 unit length block", key, 5)]
        );

        // Trailing bit after 9 empty slots (10 bits): Cat::Malformed, div_ceil(10, 8) = 2 wire bytes excluded.
        let pkt_trail = build_f074(&[false; 10], None);
        assert_eq!(
            parse(&packet(4, &pkt_trail), &mut state, &mut lg),
            Some(Ok(pkt_trail.len() as u64 - 2))
        );
        assert_eq!(
            lg.items,
            [(Cat::Malformed, "0xF074 unit length block", key, 10)]
        );

        // The orphan is valid RLE, so do not mark the rest of the packet malformed.
        let orphan = build_f074(&unsup_blk, Some(0xDE));
        assert_eq!(
            parse(&packet(4, &orphan), &mut state, &mut lg),
            Some(Ok(orphan.len() as u64 - 4))
        );
        assert_eq!(
            lg.items,
            [
                (Cat::Unsupported, "0xF074 guidance-lock tag", 9, 19),
                (Cat::Opaque, "0xF074 delta missing base", key, 8),
            ]
        );

        // An invalid RLE terminator, unlike a missing base, is malformed.
        let pkt_rollback = build_f074(&unsup_blk, Some(0));
        assert_eq!(
            parse(&packet(4, &pkt_rollback), &mut state, &mut lg),
            Some(Err(()))
        );
        assert!(lg.whole);
        assert_eq!(
            lg.items,
            [(
                Cat::Malformed,
                "type-4 message",
                key,
                pkt_rollback.len() as u64 * 8
            )]
        );
    }

    #[test]
    fn part_id_list_logical_accounting() {
        // Minimal uncompressed type-6 creation packet (0x24) defining template 0
        // with one `dm::PartIdList` component (hash 0x53533A06) carrying two
        // 6-byte elements (including global_id = -1 and name_id = 1133).
        let mut block = Vec::new();
        block.extend_from_slice(&[0, 1, b't']); // template 0, name "t"
        block.extend_from_slice(&1u16.to_le_bytes()); // 1 component
        block.push(0); // server component index 0
        block.extend_from_slice(&0x97D4_08EBu32.to_le_bytes()); // repair_system_parts_id
        block.extend_from_slice(&ecs::type_hash::PART_ID_LIST.to_le_bytes());
        block.push(0); // empty string list
        block.push(1); // 1 component value present
        block.push(0); // component slot 0 (index in template)
        // PartIdList value: LEB128 count = 2, then 2 × 6 bytes.
        block.push(2);
        block.extend_from_slice(&[73, 0, 0xFF, 0xFF, 0xBB, 0]);
        block.extend_from_slice(&[70, 0, 0xB2, 5, 0x6D, 4]);

        // Type-6 creation packet (0x24): n-1 = 0, entity_id (2 bytes: idx=1, gen=0),
        // var32 block size, then block bytes.
        let mut pkt = vec![0x24, 0x00, 0x05, 0x00, block.len() as u8];
        pkt.extend_from_slice(&block);

        let mut lg = Logical::default();
        let mut state = EcsState::new();
        assert_eq!(
            parse(&packet(6, &pkt), &mut state, &mut lg),
            Some(Ok(pkt.len() as u64))
        );
        assert!(
            lg.items.is_empty(),
            "expected 0 opaque/malformed items: {:?}",
            lg.items
        );
        assert_eq!(lg.padding, 0);
    }

    #[test]
    fn hit_camera_logical_accounting() {
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            check_hit_camera_accounting(format);
        }
    }

    fn check_hit_camera_accounting(format: u32) {
        // Minimal valid HitData inner stream: all 8 lists empty, scalar tail + PropsId.
        let mut inner_bits: Vec<bool> = Vec::new();
        let push_u8 = |v: &mut Vec<bool>, b: u8| {
            for k in (0..8).rev() {
                v.push((b >> k) & 1 != 0);
            }
        };
        let push_vec3 = |v: &mut Vec<bool>| {
            for _ in 0..12 {
                push_u8(v, 0);
            }
        };
        for _ in 0..8 {
            push_u8(&mut inner_bits, 0); // 8 empty list counts
        }
        push_u8(&mut inner_bits, 0); // i32_94 = -1
        push_u8(&mut inner_bits, 0); // offender turret = -1
        push_u8(&mut inner_bits, 0); // u8_00
        inner_bits.push(false); // flag_19e
        push_u8(&mut inner_bits, 100); // buoyancy
        inner_bits.push(false); // has_breach
        push_vec3(&mut inner_bits); // victim_position
        push_vec3(&mut inner_bits); // offender_position
        push_u8(&mut inner_bits, 0); // crew_alive_count
        push_u8(&mut inner_bits, 1); // crew_alive_min
        inner_bits.push(false); // pair_118 absent
        inner_bits.push(false); // ship_health absent
        push_vec3(&mut inner_bits); // vec_184
        push_vec3(&mut inner_bits); // vec_190
        inner_bits.push(false); // flag_19c
        inner_bits.push(false); // flag_19d
        push_vec3(&mut inner_bits); // vec_88
        for _ in 0..2 {
            // f32_d4, f32_d8: signed=1, compact=1, in_range=1, u8=0
            inner_bits.push(false);
            inner_bits.push(true);
            push_u8(&mut inner_bits, 0);
        }
        push_u8(&mut inner_bits, 0); // crew_bits len = 0
        for _ in 0..8 {
            push_u8(&mut inner_bits, 0); // victim_orientation, offender_orientation
        }
        inner_bits.push(true); // has_props_id
        for b in 0x0800_0003u32.to_le_bytes() {
            push_u8(&mut inner_bits, b);
        }

        let inner_bit_len = inner_bits.len() as u32;
        let inner_tail_pad = ((8 - (inner_bits.len() % 8)) % 8) as u64;
        let mut inner_bytes = vec![0u8; inner_bits.len().div_ceil(8)];
        for (i, &b) in inner_bits.iter().enumerate() {
            if b {
                inner_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }

        // Field 3 payload: var_u32(inner_bit_len) + byte-aligned inner_bytes.
        let mut f3 = Vec::new();
        let mut bl = inner_bit_len;
        loop {
            let b = (bl & 0x7F) as u8;
            bl >>= 7;
            f3.push(if bl != 0 { b | 0x80 } else { b });
            if bl == 0 {
                break;
            }
        }
        f3.extend_from_slice(&inner_bytes);

        // Field-table body: mask 0x0E (fields 1, 2, 3).
        let table_off = (3 + 2 + 4 + f3.len()) as u16;
        let mut body = Vec::new();
        body.extend_from_slice(&table_off.to_le_bytes());
        body.push(0x0E);
        body.extend_from_slice(&0x0805u16.to_le_bytes());
        body.extend_from_slice(&0x0401u32.to_le_bytes());
        body.extend_from_slice(&f3);
        // Size table: f1=16 (code 3), f2=32 (code 4), f3=0 + var_u32(f3.len()*8).
        let mut st_bits: Vec<bool> = Vec::new();
        for code in [3u8, 4, 0] {
            for k in (0..3).rev() {
                st_bits.push((code >> k) & 1 != 0);
            }
        }
        let mut f3_bits = (f3.len() * 8) as u32;
        loop {
            let b = (f3_bits & 0x7F) as u8;
            f3_bits >>= 7;
            push_u8(&mut st_bits, if f3_bits != 0 { b | 0x80 } else { b });
            if f3_bits == 0 {
                break;
            }
        }
        let st_pad = ((8 - (st_bits.len() % 8)) % 8) as u64;
        let mut st_bytes = vec![0u8; st_bits.len().div_ceil(8)];
        for (i, &b) in st_bits.iter().enumerate() {
            if b {
                st_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }
        body.extend_from_slice(&st_bytes);

        // Envelope: category 1 unit 0x0802, message 0xF0C2.
        let mut pkt = vec![0x02, 0x08, 0xC2, 0xF0];
        pkt.extend_from_slice(&body);

        let mut lg = Logical::default();
        let mut state = EcsState::new_for_format(format);
        assert_eq!(
            parse_for_format(&packet(4, &pkt), format, &mut state, &mut lg),
            Some(Ok(pkt.len() as u64))
        );
        assert!(lg.items.is_empty(), "unexpected items: {:?}", lg.items);
        assert_eq!(lg.padding, st_pad + inner_tail_pad);

        // Malformed inner stream (bit_len too short by 1): classified Malformed.
        let mut bad_body = body.clone();
        bad_body[9] = bad_body[9].wrapping_sub(1); // low 7 bits of inner_bit_len (nonzero here)
        let mut bad_pkt = vec![0x02, 0x08, 0xC2, 0xF0];
        bad_pkt.extend_from_slice(&bad_body);
        let mut lg_bad = Logical::default();
        assert_eq!(
            parse_for_format(&packet(4, &bad_pkt), format, &mut state, &mut lg_bad),
            Some(Err(()))
        );
        assert!(lg_bad.whole);
        assert_eq!(lg_bad.items[0].0, Cat::Malformed);

        // Unknown raw outer field 0 (1 bit) + field 3: 1 opaque bit, 1 wire byte excluded.
        // Internal alignment gap counts as framing, only table + tail padding count as padding.
        let mut f03_bits: Vec<bool> = Vec::new();
        for b in [0u8, 0, 0x09] {
            // table_off placeholder + mask 0x09 (fields 0 & 3)
            push_u8(&mut f03_bits, b);
        }
        f03_bits.push(true); // field 0: 1 raw bit (puts field 3 at bit mod 8 == 1)
        let f3_start = f03_bits.len();
        let mut bl = inner_bit_len;
        loop {
            let b = (bl & 0x7F) as u8;
            bl >>= 7;
            push_u8(&mut f03_bits, if bl != 0 { b | 0x80 } else { b });
            if bl == 0 {
                break;
            }
        }
        f03_bits.extend(std::iter::repeat_n(false, 7)); // 7-bit alignment gap to byte boundary
        for &b in &inner_bytes {
            push_u8(&mut f03_bits, b);
        }
        let f3_field_bits = (f03_bits.len() - f3_start) as u32;
        let f03_table_off = (f03_bits.len() / 8) as u16;
        // Size table: field 0 = 1 bit (code 1), field 3 = code 0 + var_u32(f3_field_bits).
        let st_start = f03_bits.len();
        for code in [1u8, 0] {
            for k in (0..3).rev() {
                f03_bits.push((code >> k) & 1 != 0);
            }
        }
        let mut rem = f3_field_bits;
        loop {
            let b = (rem & 0x7F) as u8;
            rem >>= 7;
            push_u8(&mut f03_bits, if rem != 0 { b | 0x80 } else { b });
            if rem == 0 {
                break;
            }
        }
        let f03_st_pad = ((8 - ((f03_bits.len() - st_start) % 8)) % 8) as u64;
        let mut f03_body = vec![0u8; f03_bits.len().div_ceil(8)];
        for (i, &b) in f03_bits.iter().enumerate() {
            if b {
                f03_body[i / 8] |= 0x80 >> (i % 8);
            }
        }
        f03_body[0..2].copy_from_slice(&f03_table_off.to_le_bytes());
        let mut raw_pkt = vec![0x02, 0x08, 0xC2, 0xF0];
        raw_pkt.extend_from_slice(&f03_body);
        let mut lg_raw = Logical::default();
        let key = (1u32 << 16) | u32::from(mpi::id::HIT_CAMERA);
        assert_eq!(
            parse_for_format(&packet(4, &raw_pkt), format, &mut state, &mut lg_raw),
            Some(Ok(raw_pkt.len() as u64 - 1))
        );
        assert_eq!(
            lg_raw.items,
            [(Cat::Opaque, "type-4 raw field-table field", key, 1)]
        );
        assert_eq!(lg_raw.padding, f03_st_pad + inner_tail_pad);

        // Absent field 3 (fields 1 & 2 only): fully parsed with 0 opaque items.
        let no_f3_pkt = [
            0x02, 0x08, 0xC2, 0xF0, // envelope
            0x09, 0x00, 0x06, // table at byte 9, mask 0x06 (fields 1 & 2)
            0x05, 0x08, // field 1
            0x01, 0x04, 0x00, 0x00, // field 2
            0x70, // codes 3 (16b) and 4 (32b) -> 2 padding bits
        ];
        let mut lg_no_f3 = Logical::default();
        assert_eq!(
            parse_for_format(&packet(4, &no_f3_pkt), format, &mut state, &mut lg_no_f3),
            Some(Ok(no_f3_pkt.len() as u64))
        );
        assert!(lg_no_f3.items.is_empty());
        assert_eq!(lg_no_f3.padding, 2);
    }

    #[test]
    fn historical_mpi_does_not_fall_through_to_current_decoder() {
        let data = [0x02, 0x58, 0x58, 0xf0, 3, 0, 0]; // current Kill field table
        let mut lg = Logical::default();
        let mut state = EcsState::new();
        assert_eq!(parse(&packet(4, &data), &mut state, &mut lg), Some(Ok(7)));
        assert_eq!(
            parsed_bytes(&packet(4, &data), 0x18C0B, &mut state, &mut lg),
            None
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Unsupported,
                "type-4 message format version",
                0x000b_f058,
                56
            )]
        );
        assert_eq!(lg.decoded(), Some(0));
    }

    #[test]
    fn detailed_health_accounts_for_unaligned_footer_and_format() {
        let mut bytes = vec![0x05, 0x80, 0x9a, 0xf0, 0xb8, 0x01];
        bytes.extend((-152i32).to_le_bytes());
        // Version, 1 ordinary part, 0 keyed entries, one 17-bit part, epoch.
        // 49 bits of state rounded to 7 bytes before the footer.
        bytes.extend([2, 1, 0, 0xff, 0xff, 0x80, 0]);
        for n in [49u32, 0, 1] {
            bytes.extend(n.to_le_bytes());
        }
        let p = packet(4, &bytes);
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        assert_eq!(parse(&p, &mut state, &mut lg), Some(Ok(bytes.len() as u64)));
        assert_eq!(lg.padding, 7);
        assert_eq!(parsed_bytes(&p, 0x18C0B, &mut state, &mut lg), None);
        assert_eq!(lg.decoded(), Some(0));
    }

    #[test]
    fn gunner_target_accounts_for_raw_fields_and_padding() {
        let mut payload = [0; 24];
        // Fields 1 (16), 2 (1), 3 (96), and unrecognized field 4 (1).
        payload[..7].copy_from_slice(&[1, 0, 0x41, 0xd0, 18, 0, 0x1e]);
        payload[21] = 0x40;
        payload[22..].copy_from_slice(&[0x67, 0x10]);
        let p = packet(4, &payload);
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        assert_eq!(parse(&p, &mut state, &mut lg), Some(Ok(23)));
        assert_eq!(lg.padding, 10);
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "type-4 raw field-table field", 0xd041, 1)]
        );
        assert_eq!(lg.decoded(), Some(181));
        assert_eq!(parsed_bytes(&p, 0x18C0B, &mut state, &mut lg), None);
        assert_eq!(lg.decoded(), Some(0));
    }

    #[test]
    fn shell_effect_accounts_for_raw_fields_and_padding() {
        for format in [FORMAT_18C2D, FORMAT_18C37] {
            check_shell_effect_accounting(format);
        }
    }

    fn check_shell_effect_accounting(format: u32) {
        // Standard 41-byte packet: GAME_OBJECT (0x5802), 0xD08E, table_off=35, mask=0x1e,
        // 32 bytes of field data (0 data pad), 2-byte size table with codes 4,6,4,6 (4 size pad).
        let mut std_payload = [0u8; 41];
        std_payload[..7].copy_from_slice(&[0x02, 0x58, 0x8e, 0xd0, 35, 0, 0x1e]);
        // 3-bit codes 4 (100), 6 (110), 4 (100), 6 (110) -> 0b1001_1010 = 0x9A, 0b0110_0000 = 0x60.
        std_payload[39..41].copy_from_slice(&[0x9a, 0x60]);
        let p = packet(4, &std_payload);
        let mut state = EcsState::new_for_format(format);
        let mut lg = Logical::default();
        assert_eq!(
            parse_for_format(&p, format, &mut state, &mut lg),
            Some(Ok(41))
        );
        assert_eq!(lg.padding, 4);
        assert!(lg.items.is_empty());
        assert_eq!(lg.decoded(), Some(41 * 8 - 4));
        assert_eq!(parsed_bytes(&p, 0x18C0B, &mut state, &mut lg), None);
        assert_eq!(lg.decoded(), Some(0));

        // With unrecognized 1-bit field 5: mask=0x3e, 33 data bytes (7 data pad),
        // codes 4,6,4,6,1 -> 15 bits (1 size pad), total 8 padding bits, 42-byte packet.
        let mut raw_payload = [0u8; 42];
        raw_payload[..7].copy_from_slice(&[0x02, 0x58, 0x8e, 0xd0, 36, 0, 0x3e]);
        raw_payload[39] = 0x80;
        // 100 110 100 110 001 0 -> 0x9a, 0x62.
        raw_payload[40..42].copy_from_slice(&[0x9a, 0x62]);
        let p = packet(4, &raw_payload);
        let mut lg = Logical::default();
        assert_eq!(
            parse_for_format(&p, format, &mut state, &mut lg),
            Some(Ok(41))
        );
        assert_eq!(lg.padding, 8);
        assert_eq!(
            lg.items,
            [(
                Cat::Opaque,
                "type-4 raw field-table field",
                (11 << 16) | 0xd08e,
                1
            )]
        );
        assert_eq!(lg.decoded(), Some(42 * 8 - 8 - 1));
    }

    #[test]
    fn hit_context_logical_accounting() {
        // Minimal valid v10 inner stream: 0 turrets, 0 parts, 0 penetration points.
        // Layout: u16 ver (16) + f32 time (32) + var_u32 props=1 (8) + 4*u32 (128)
        // + 4*vec3 (384) + 9*u32 (288) + u8 turrets=0 (8) + var_u16 parts=0 (8)
        // + 3 flags (3) + f32 shot_dist (32) + 2*f32 (64) + u8 pen=0 (8)
        // + 2 flags (2) + 0 part_enabled + 3*f32 (96) + f32 dist_last (32)
        // = 1109 bits (139 bytes, 3 trailing padding bits).
        let mut inner_bits = Vec::new();
        let push_bits = |dst: &mut Vec<bool>, v: u32, n: u32| {
            for i in (0..n).rev() {
                dst.push(((v >> i) & 1) != 0);
            }
        };
        let push_u8 = |dst: &mut Vec<bool>, v: u8| push_bits(dst, u32::from(v), 8);
        let push_u16_le = |dst: &mut Vec<bool>, v: u16| {
            for b in v.to_le_bytes() {
                push_u8(dst, b);
            }
        };
        let push_u32_le = |dst: &mut Vec<bool>, v: u32| {
            for b in v.to_le_bytes() {
                push_u8(dst, b);
            }
        };
        push_u16_le(&mut inner_bits, 10);
        push_u32_le(&mut inner_bits, 1.0f32.to_bits());
        push_u8(&mut inner_bits, 1); // props_id_raw
        for _ in 0..4 {
            push_u32_le(&mut inner_bits, 0);
        }
        for _ in 0..12 {
            push_u32_le(&mut inner_bits, 0);
        }
        for _ in 0..9 {
            push_u32_le(&mut inner_bits, 0);
        }
        push_u8(&mut inner_bits, 0); // turrets
        push_u8(&mut inner_bits, 0); // parts
        push_bits(&mut inner_bits, 0, 3); // just_explosion, support_gun, has_extra_parts
        push_u32_le(&mut inner_bits, 0); // shot_distance
        push_u32_le(&mut inner_bits, 0); // start_penetration
        push_u32_le(&mut inner_bits, 0); // start_damage
        push_u8(&mut inner_bits, 0); // penetration_table
        push_bits(&mut inner_bits, 0, 2); // is_sabot, is_second
        for _ in 0..4 {
            push_u32_le(&mut inner_bits, 0); // start_vel[2], start_altitude, dist_from_last_hit
        }
        assert_eq!(inner_bits.len(), 1109);
        let inner_tail_pad = ((8 - (inner_bits.len() % 8)) % 8) as u64;
        assert_eq!(inner_tail_pad, 3);
        let mut inner_bytes = vec![0u8; inner_bits.len().div_ceil(8)];
        for (i, &b) in inner_bits.iter().enumerate() {
            if b {
                inner_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }

        // Outer FieldTable with mask 0x0e (fields 1, 2, 3):
        // 2B table_off + 1B mask + 2B f1 + (2B var_u32(1109) + 139B data) + 2B f3 = 148B.
        // Size table: code 3 (3b), code 0 + var_u32(1128) (3 + 16 = 19b), code 3 (3b) = 25b -> 7b pad.
        let mut f2 = vec![0xD5, 0x08]; // var_u32(1109): 1109 = 0x455 = (8 << 7) | 0x55
        f2.extend_from_slice(&inner_bytes);
        let f2_bits = (f2.len() * 8) as u32;
        assert_eq!(f2_bits, 1128);
        let mut body = Vec::new();
        body.extend_from_slice(&148u16.to_le_bytes());
        body.push(0x0E);
        body.extend_from_slice(&0x0805u16.to_le_bytes()); // field 1
        body.extend_from_slice(&f2); // field 2
        body.extend_from_slice(&0x0807u16.to_le_bytes()); // field 3
        assert_eq!(body.len(), 148);
        let mut st_bits = Vec::new();
        push_bits(&mut st_bits, 3, 3); // field 1: 16 bits
        push_bits(&mut st_bits, 0, 3); // field 2: var_u32(1128)
        push_u8(&mut st_bits, ((f2_bits & 0x7f) | 0x80) as u8);
        push_u8(&mut st_bits, (f2_bits >> 7) as u8);
        push_bits(&mut st_bits, 3, 3); // field 3: 16 bits
        assert_eq!(st_bits.len(), 25);
        let mut st_bytes = vec![0u8; st_bits.len().div_ceil(8)];
        for (i, &b) in st_bits.iter().enumerate() {
            if b {
                st_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }
        body.extend_from_slice(&st_bytes);

        let mut state = EcsState::new();
        for raw_obj in [0x0002u16, 0x0802u16] {
            let mut pkt = Vec::new();
            pkt.extend_from_slice(&raw_obj.to_le_bytes());
            pkt.extend_from_slice(&mpi::id::HIT_CONTEXT.to_le_bytes());
            pkt.extend_from_slice(&body);
            let mut lg = Logical::default();
            assert_eq!(
                parse(&packet(4, &pkt), &mut state, &mut lg),
                Some(Ok(pkt.len() as u64))
            );
            assert!(lg.items.is_empty());
            assert_eq!(lg.padding, 7 + inner_tail_pad);
            assert_eq!(lg.decoded(), Some((pkt.len() as u64) * 8 - 10));

            // Historical format version stays unsupported.
            let mut lg_old = Logical::default();
            assert_eq!(
                parsed_bytes(&packet(4, &pkt), 0x18C0B, &mut state, &mut lg_old),
                None
            );
            assert_eq!(lg_old.decoded(), Some(0));
        }

        // A future inner version leaves the outer framing and version word
        // decoded. The unfamiliar body is not a malformed v10 stream.
        body[7] = 11; // first byte of inner version u16 LE
        let mut future = vec![0x02, 0x08, 0x5F, 0xF1];
        future.extend_from_slice(&body);
        let mut lg = Logical::default();
        let remaining: u64 = 1109 - 16;
        assert_eq!(
            parse(&packet(4, &future), &mut state, &mut lg),
            Some(Ok(future.len() as u64 - remaining.div_ceil(8)))
        );
        let key = (1u32 << 16) | u32::from(mpi::id::HIT_CONTEXT);
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "hit-context version", key, remaining)]
        );
        assert_eq!(lg.padding, 10);
        assert_eq!(lg.decoded(), Some(future.len() as u64 * 8 - 10 - remaining));

        // Absent field 2 (fields 1 & 3 only): fully parsed with 0 opaque items.
        let no_f2_pkt = [
            0x02, 0x00, 0x5F, 0xF1, // envelope: cat 0, 0xF15F
            0x07, 0x00, 0x0A, // table at byte 7, mask 0x0A (fields 1 & 3)
            0x05, 0x08, // field 1
            0x07, 0x08, // field 3
            0x6C, // codes 3 (011) and 3 (011) -> 0110_1100 = 0x6C, 2 padding bits
        ];
        let mut lg_no_f2 = Logical::default();
        assert_eq!(
            parse(&packet(4, &no_f2_pkt), &mut state, &mut lg_no_f2),
            Some(Ok(no_f2_pkt.len() as u64))
        );
        assert!(lg_no_f2.items.is_empty());
        assert_eq!(lg_no_f2.padding, 2);

        // Unrecognized 3-bit field 0 + fields 1..3: shifts field 2 off byte
        // alignment (align_padding_bits == 5, counted as framing/decoded) and
        // preserves field 0 as 3 opaque bits.
        let mut raw_bits_buf = Vec::new();
        push_u16_le(&mut raw_bits_buf, 0); // placeholder for table offset
        push_u8(&mut raw_bits_buf, 0x0F); // mask: fields 0, 1, 2, 3
        push_bits(&mut raw_bits_buf, 0b101, 3); // field 0 (unknown, 3 bits)
        push_u16_le(&mut raw_bits_buf, 0x0805); // field 1 (16 bits)
        let f2_start = raw_bits_buf.len();
        push_u8(&mut raw_bits_buf, 0xD5); // var_u32(1109) low byte
        push_u8(&mut raw_bits_buf, 0x08); // var_u32(1109) high byte
        // Align field 2 payload to byte boundary (5 internal framing bits).
        let align_pad = (8 - (raw_bits_buf.len() % 8)) % 8;
        assert_eq!(align_pad, 5);
        push_bits(&mut raw_bits_buf, 0, align_pad as u32);
        raw_bits_buf.extend_from_slice(&inner_bits);
        push_bits(&mut raw_bits_buf, 0, inner_tail_pad as u32);
        let f2_unaligned_bits = (raw_bits_buf.len() - f2_start) as u32;
        assert_eq!(f2_unaligned_bits, 16 + 5 + 1109 + 3);
        push_u16_le(&mut raw_bits_buf, 0x0807); // field 3 (16 bits)
        assert_eq!(raw_bits_buf.len() % 8, 0);
        let raw_table_off = (raw_bits_buf.len() / 8) as u16;
        let st_start = raw_bits_buf.len();
        push_bits(&mut raw_bits_buf, 0, 3); // field 0: explicit 3 bits
        push_u8(&mut raw_bits_buf, 3);
        push_bits(&mut raw_bits_buf, 3, 3); // field 1: 16 bits
        push_bits(&mut raw_bits_buf, 0, 3); // field 2: var_u32(f2_unaligned_bits)
        push_u8(&mut raw_bits_buf, ((f2_unaligned_bits & 0x7f) | 0x80) as u8);
        push_u8(&mut raw_bits_buf, (f2_unaligned_bits >> 7) as u8);
        push_bits(&mut raw_bits_buf, 3, 3); // field 3: 16 bits
        let raw_st_pad = ((8 - ((raw_bits_buf.len() - st_start) % 8)) % 8) as u64;
        let mut raw_body = vec![0u8; raw_bits_buf.len().div_ceil(8)];
        for (i, &b) in raw_bits_buf.iter().enumerate() {
            if b {
                raw_body[i / 8] |= 0x80 >> (i % 8);
            }
        }
        raw_body[0..2].copy_from_slice(&raw_table_off.to_le_bytes());
        let mut raw_pkt = vec![0x02, 0x08, 0x5F, 0xF1];
        raw_pkt.extend_from_slice(&raw_body);
        let mut lg_raw = Logical::default();
        assert_eq!(
            parse(&packet(4, &raw_pkt), &mut state, &mut lg_raw),
            Some(Ok(raw_pkt.len() as u64 - 1))
        );
        assert_eq!(
            lg_raw.items,
            [(Cat::Opaque, "type-4 raw field-table field", key, 3)]
        );
        assert_eq!(lg_raw.padding, raw_st_pad + inner_tail_pad);
        assert_eq!(
            lg_raw.decoded(),
            Some((raw_pkt.len() as u64) * 8 - lg_raw.padding - 3)
        );
    }

    #[test]
    fn hit_effect_accounting() {
        let push_bits = |bits: &mut Vec<bool>, v: u32, w: u32| {
            for k in (0..w).rev() {
                bits.push((v >> k) & 1 == 1);
            }
        };
        let push_u8 = |bits: &mut Vec<bool>, v: u8| push_bits(bits, u32::from(v), 8);
        let push_u16_le = |bits: &mut Vec<bool>, v: u16| {
            for b in v.to_le_bytes() {
                push_u8(bits, b);
            }
        };
        let push_u32_le = |bits: &mut Vec<bool>, v: u32| {
            for b in v.to_le_bytes() {
                push_u8(bits, b);
            }
        };

        // Minimal inner 0xF0E9 stream: 275 bits (all single-byte varints -> 34 bytes + 3 bits).
        let mut inner_bits = Vec::new();
        push_u16_le(&mut inner_bits, 0x0805); // offender_unit
        push_u32_le(&mut inner_bits, 0x1234_5678); // offender_word
        push_u8(&mut inner_bits, 20); // part_global_id = 10
        for c in [100i16, -200, 300] {
            push_u16_le(&mut inner_bits, c as u16); // local_pos_raw
        }
        for b in [0u8, 0, 0x80, 0, 0, 0] {
            push_u8(&mut inner_bits, b); // local_dir_raw + local_normal_raw
        }
        push_u8(&mut inner_bits, 48); // material_id = 24
        push_bits(&mut inner_bits, 0b101, 3); // flag_154..156
        for q in [1000i16, 100, 500, 2000] {
            push_u16_le(&mut inner_bits, q as u16); // q16_158, q16_15c, q16_168, q16_160
        }
        push_u8(&mut inner_bits, 0xE8); // effect_id = 500 (zigzag 1000 = 0xE8, 0x07)
        push_u8(&mut inner_bits, 0x07);
        push_u8(&mut inner_bits, 25); // q8_unused
        push_u8(&mut inner_bits, 0x01); // props_id_raw
        push_u8(&mut inner_bits, 10); // q8_170
        push_u8(&mut inner_bits, 12); // q8_174
        assert_eq!(inner_bits.len(), 275);
        let inner_tail_pad = ((8 - (inner_bits.len() % 8)) % 8) as u64;
        assert_eq!(inner_tail_pad, 5);
        let mut inner_bytes = vec![0u8; inner_bits.len().div_ceil(8)];
        for (i, &b) in inner_bits.iter().enumerate() {
            if b {
                inner_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }

        // Outer FieldTable with mask 0x02 (field 1 only):
        // 2B table_off + 1B mask + (2B var_u32(275) + 35B data) = 40B.
        // Size table: code 0 (3b) + var_u32(296) (16b) = 19b -> 5b pad.
        let mut f1 = vec![0x93, 0x02]; // var_u32(275): (2 << 7) | 0x13
        f1.extend_from_slice(&inner_bytes);
        let f1_bits = (f1.len() * 8) as u32;
        assert_eq!(f1_bits, 296);
        let mut body = Vec::new();
        body.extend_from_slice(&40u16.to_le_bytes());
        body.push(0x02);
        body.extend_from_slice(&f1);
        assert_eq!(body.len(), 40);
        let mut st_bits = Vec::new();
        push_bits(&mut st_bits, 0, 3);
        push_u8(&mut st_bits, ((f1_bits & 0x7f) | 0x80) as u8);
        push_u8(&mut st_bits, (f1_bits >> 7) as u8);
        assert_eq!(st_bits.len(), 19);
        let mut st_bytes = vec![0u8; st_bits.len().div_ceil(8)];
        for (i, &b) in st_bits.iter().enumerate() {
            if b {
                st_bytes[i / 8] |= 0x80 >> (i % 8);
            }
        }
        body.extend_from_slice(&st_bytes);

        let mut state = EcsState::new();
        for raw_obj in [0x0002u16, 0x0802u16] {
            let mut pkt = Vec::new();
            pkt.extend_from_slice(&raw_obj.to_le_bytes());
            pkt.extend_from_slice(&mpi::id::HIT_EFFECT.to_le_bytes());
            pkt.extend_from_slice(&body);
            let mut lg = Logical::default();
            assert_eq!(
                parse(&packet(4, &pkt), &mut state, &mut lg),
                Some(Ok(pkt.len() as u64))
            );
            assert!(lg.items.is_empty());
            assert_eq!(lg.padding, 5 + inner_tail_pad);
            assert_eq!(lg.decoded(), Some((pkt.len() as u64) * 8 - 10));

            // Historical format version stays unsupported.
            let mut lg_old = Logical::default();
            assert_eq!(
                parsed_bytes(&packet(4, &pkt), 0x18C0B, &mut state, &mut lg_old),
                None
            );
            assert_eq!(lg_old.decoded(), Some(0));
        }

        // Malformed inner stream (bit_len = 274 -> missing last bit): whole packet malformed.
        let mut bad_body = body.clone();
        bad_body[3] = 0x92; // var_u32(274)
        let mut bad_pkt = vec![0x02, 0x08, 0xE9, 0xF0];
        bad_pkt.extend_from_slice(&bad_body);
        let mut lg_bad = Logical::default();
        assert_eq!(
            parse(&packet(4, &bad_pkt), &mut state, &mut lg_bad),
            Some(Err(()))
        );
        let key = (1u32 << 16) | u32::from(mpi::id::HIT_EFFECT);
        assert_eq!(
            lg_bad.items,
            [(
                Cat::Malformed,
                "type-4 message",
                key,
                (bad_pkt.len() as u64) * 8
            )]
        );
        assert_eq!(lg_bad.padding, 0);

        // Absent field 1 (mask 0x00): fully parsed, 0 opaque items, 0 padding.
        let empty_pkt = [0x02, 0x00, 0xE9, 0xF0, 0x03, 0x00, 0x00];
        let mut lg_empty = Logical::default();
        assert_eq!(
            parse(&packet(4, &empty_pkt), &mut state, &mut lg_empty),
            Some(Ok(empty_pkt.len() as u64))
        );
        assert!(lg_empty.items.is_empty());
        assert_eq!(lg_empty.padding, 0);

        // Unrecognized 3-bit field 0 + field 1: shifts field 1 off byte alignment
        // (align_padding_bits == 5, counted as decoded framing) and preserves field 0
        // as 3 opaque bits.
        let mut raw_bits_buf = Vec::new();
        push_u16_le(&mut raw_bits_buf, 0); // placeholder for table offset
        push_u8(&mut raw_bits_buf, 0x03); // mask: fields 0, 1
        push_bits(&mut raw_bits_buf, 0b101, 3); // field 0 (unknown, 3 bits)
        let f1_start = raw_bits_buf.len();
        push_u8(&mut raw_bits_buf, 0x93); // var_u32(275) low byte
        push_u8(&mut raw_bits_buf, 0x02); // var_u32(275) high byte
        let align_pad = (8 - (raw_bits_buf.len() % 8)) % 8;
        assert_eq!(align_pad, 5);
        push_bits(&mut raw_bits_buf, 0, align_pad as u32);
        raw_bits_buf.extend_from_slice(&inner_bits);
        push_bits(&mut raw_bits_buf, 0, inner_tail_pad as u32);
        let f1_unaligned_bits = (raw_bits_buf.len() - f1_start) as u32;
        assert_eq!(f1_unaligned_bits, 16 + 5 + 275 + 5);
        assert_eq!(raw_bits_buf.len() % 8, 0);
        let raw_table_off = (raw_bits_buf.len() / 8) as u16;
        let st_start = raw_bits_buf.len();
        push_bits(&mut raw_bits_buf, 0, 3); // field 0: explicit 3 bits
        push_u8(&mut raw_bits_buf, 3);
        push_bits(&mut raw_bits_buf, 0, 3); // field 1: var_u32(f1_unaligned_bits)
        push_u8(&mut raw_bits_buf, ((f1_unaligned_bits & 0x7f) | 0x80) as u8);
        push_u8(&mut raw_bits_buf, (f1_unaligned_bits >> 7) as u8);
        let raw_st_pad = ((8 - ((raw_bits_buf.len() - st_start) % 8)) % 8) as u64;
        let mut raw_body = vec![0u8; raw_bits_buf.len().div_ceil(8)];
        for (i, &b) in raw_bits_buf.iter().enumerate() {
            if b {
                raw_body[i / 8] |= 0x80 >> (i % 8);
            }
        }
        raw_body[0..2].copy_from_slice(&raw_table_off.to_le_bytes());
        let mut raw_pkt = vec![0x02, 0x08, 0xE9, 0xF0];
        raw_pkt.extend_from_slice(&raw_body);
        let mut lg_raw = Logical::default();
        assert_eq!(
            parse(&packet(4, &raw_pkt), &mut state, &mut lg_raw),
            Some(Ok(raw_pkt.len() as u64 - 1))
        );
        assert_eq!(
            lg_raw.items,
            [(Cat::Opaque, "type-4 raw field-table field", key, 3)]
        );
        assert_eq!(lg_raw.padding, raw_st_pad + inner_tail_pad);
        assert_eq!(
            lg_raw.decoded(),
            Some((raw_pkt.len() as u64) * 8 - lg_raw.padding - 3)
        );

        // Unknown outer field 0 + malformed inner stream: rolls back cleanly with
        // no leaked opaque bits or padding.
        let mut bad_raw_pkt = raw_pkt.clone();
        // Field 1's var_u32 low byte spans raw_body[3] low 5 bits + raw_body[4] high 3 bits.
        // Flipping the LSB of bit_len (275 -> 274) lives at bit 2 of raw_body[4] (0x20).
        bad_raw_pkt[4 + 4] ^= 0x20;
        let mut lg_bad_raw = Logical::default();
        assert_eq!(
            parse(&packet(4, &bad_raw_pkt), &mut state, &mut lg_bad_raw),
            Some(Err(()))
        );
        assert_eq!(
            lg_bad_raw.items,
            [(
                Cat::Malformed,
                "type-4 message",
                key,
                (bad_raw_pkt.len() as u64) * 8
            )]
        );
        assert_eq!(lg_bad_raw.padding, 0);
    }

    /// Appends the `n` low bits of `v`, most significant first.
    fn put(bits: &mut Vec<bool>, v: u64, n: u32) {
        bits.extend((0..n).rev().map(|k| v >> k & 1 == 1));
    }

    /// Appends `bytes` little-endian bytes of `v`.
    fn le(bits: &mut Vec<bool>, v: u64, bytes: u32) {
        for i in 0..bytes {
            put(bits, v >> (8 * i) & 0xFF, 8);
        }
    }

    /// A type-4 packet whose body is a LEB128 bit count and those bits.
    fn counted(envelope: [u8; 4], bits: &[bool]) -> Vec<u8> {
        let mut p = envelope.to_vec();
        let mut n = bits.len() as u32;
        loop {
            let b = (n & 0x7F) as u8;
            n >>= 7;
            p.push(if n != 0 { b | 0x80 } else { b });
            if n == 0 {
                break;
            }
        }
        p.extend(bits.chunks(8).map(|c| {
            c.iter()
                .enumerate()
                .fold(0u8, |a, (i, &b)| a | u8::from(b) << (7 - i))
        }));
        p
    }

    #[test]
    fn whole_packet_classes_follow_the_definition() {
        let mut state = EcsState::new();
        let mut lg = Logical::default();
        // Object 0xFFFF: the game ignores the message, nothing is missing.
        let ignored = [0xFF, 0xFF, 0x34, 0x12, 1, 2];
        assert_eq!(parse(&packet(4, &ignored), &mut state, &mut lg), None);
        let label = "type-4 object 0xFFFF (ignored by the game)";
        assert_eq!(lg.items, [(Cat::Opaque, label, 0, 48)]);
        let ignored = [0x02, 0x58, 0xff, 0xff, 1, 2];
        assert_eq!(
            parse(&packet(4, &ignored), &mut state, &mut lg),
            Some(Ok(4))
        );
        let label = "type-4 message 0xFFFF (ignored by the game)";
        assert_eq!(lg.items[0].0, Cat::Opaque);
        assert_eq!((lg.items[0].1, lg.items[0].3), (label, 16));
        assert_eq!(lg.decoded(), Some(32));
        // ECS kind 0x27 has a native dispatcher case but no decoder here.
        // 0x99 is outside the dispatcher.
        assert_eq!(parse(&packet(6, &[0x27, 0]), &mut state, &mut lg), None);
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "type-6 packet kind", 0x27, 16)]
        );
        assert_eq!(
            parse(&packet(6, &[0x99, 0]), &mut state, &mut lg),
            Some(Err(()))
        );
        assert_eq!(lg.items, [(Cat::Malformed, "packet", 6, 16)]);
        // Other formats: no payload layout is established, not even type 5.
        assert_eq!(
            parsed_bytes(&packet(5, &[1, 0]), 0x18C0B, &mut state, &mut lg),
            None
        );
        let label = "packet type or format version";
        assert_eq!(lg.items, [(Cat::Unsupported, label, 5, 16)]);

        // A `0xF11A` no-guidance, non-position-only record decodes under the `0x18C2D` replay
        // setting, both without and with the operated-aim tail, and a truncated tail is malformed.
        let build_no_guidance = |aim_tail: &[bool]| -> Vec<u8> {
            let mut bits = Vec::new();
            put(&mut bits, 1, 8); // one rocket
            put(&mut bits, 0b10, 2); // no_guidance = true, position_only = false
            le(&mut bits, 0x42, 4);
            put(&mut bits, 0, 1);
            le(&mut bits, 0, 8); // quantized position
            put(&mut bits, 0, 8); // time
            for _ in 0..6 {
                le(&mut bits, 0, 4); // orientation, velocity, angular velocity
            }
            put(&mut bits, 0, 9); // no angle, empty mask
            bits.extend_from_slice(aim_tail);
            put(&mut bits, 0, 16); // no bombs, no torpedoes
            counted([0x02, 0x58, 0x1A, 0xF1], &bits)
        };
        let f11a_no_aim = build_no_guidance(&[false]);
        assert_eq!(
            parse(&packet(4, &f11a_no_aim), &mut state, &mut lg),
            Some(Ok(f11a_no_aim.len() as u64))
        );
        assert!(lg.items.is_empty());
        // `0x18C37` shares the enabled tail.
        assert_eq!(
            parsed_bytes(&packet(4, &f11a_no_aim), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(f11a_no_aim.len() as u64))
        );
        assert!(lg.items.is_empty());

        // `has_aim = true` with local pos (24b), dir (24b), vel absent (1b), ang vel absent (1b).
        let mut aim_bits = vec![true];
        aim_bits.extend(std::iter::repeat_n(false, 24 + 24 + 1 + 1));
        let f11a_aim = build_no_guidance(&aim_bits);
        assert_eq!(
            parse(&packet(4, &f11a_aim), &mut state, &mut lg),
            Some(Ok(f11a_aim.len() as u64))
        );
        assert!(lg.items.is_empty());

        // Missing the 1-bit presence flag -> truncated sub-stream -> malformed.
        let f11a_short = build_no_guidance(&[]);
        assert_eq!(
            parse(&packet(4, &f11a_short), &mut state, &mut lg),
            Some(Err(()))
        );
        let key = 11 << 16 | 0xF11A;
        let wire = f11a_short.len() as u64 * 8;
        assert_eq!(lg.items, [(Cat::Malformed, "type-4 message", key, wire)]);
    }

    #[test]
    fn projectile_guidance_classes() {
        let class = |b: &[u8]| guidance_class(wrpl::bits::BitReader::new(b));
        let props = "projectile guidance props-handler form";
        assert_eq!(class(&[0x7F]), (Cat::Unsupported, props, 0));
        // Written flag, flag_642 0, tag 9.
        let tag = "projectile guidance tag";
        assert_eq!(class(&[0x82, 0x40]), (Cat::Unsupported, tag, 9));
        // Tag 7 (no fields) did not fill its stream: rejected.
        let stream = "projectile guidance stream";
        assert_eq!(class(&[0x81, 0xC0]), (Cat::Malformed, stream, 0));
        assert_eq!(class(&[]), (Cat::Malformed, stream, 0));
    }

    #[test]
    fn reflectable_id_table_tail_and_variable_classes() {
        let refl = |oid: [u8; 2], obj: &[u8]| {
            let mut p = vec![0x02, 0x58, 0xAA, 0xF0, 1, 0, obj.len() as u8 + 2, 0];
            p.extend(oid);
            p.extend_from_slice(obj);
            p
        };
        let unit = [0x05, 0x08]; // category 1, index 5
        for (oid, obj, padding, items) in [
            // `invulnerable` (id 17, 1 bit) with 5-bit ids: 7 data, 3 id-table
            // and 5 size-table padding bits.
            (unit, &[6, 0, 0x01, 0x50, 0x80, 0x88, 0x20][..], 15, vec![]),
            // The same variable in 2 bits: its coder rejects the field.
            (
                unit,
                &[6, 0, 0x01, 0x50, 0x80, 0x88, 0x00, 0x40][..],
                14,
                vec![(
                    Cat::Malformed,
                    "reflectable variable value",
                    1 << 16 | 17,
                    2,
                )],
            ),
            // Energy-shield hits (category 17, id 5): no decoder for its coder.
            (
                [0x01, 0x88],
                &[6, 0, 0x01, 0x30, 0xAB, 0xA0, 0x40][..],
                10,
                vec![(
                    Cat::Unsupported,
                    "reflectable variable coder",
                    17 << 16 | 5,
                    8,
                )],
            ),
            // A handler word other than `STUB` (category 18, id 2, 32 bits):
            // the game's reader accepts it, so it is raw, not rejected.
            (
                [0x01, 0x90],
                &[9, 0, 0x01, 0x30, b'S', b'T', b'U', b'C', 0x40, 0x80][..],
                10,
                vec![(
                    Cat::Opaque,
                    "reflectable variable outside the writer's form",
                    18 << 16 | 2,
                    32,
                )],
            ),
            // Object 0xFFFF is skipped by the game, container or not.
            (
                [0xFF, 0xFF],
                &[0][..],
                0,
                vec![(
                    Cat::Opaque,
                    "reflectable object 0xFFFF (skipped by the game)",
                    31 << 16,
                    8,
                )],
            ),
        ] {
            let p = refl(oid, obj);
            let mut lg = Logical::default();
            let r = parse(&packet(4, &p), &mut EcsState::new(), &mut lg);
            assert_eq!(r, Some(Ok(10)));
            assert_eq!((lg.padding, lg.items), (padding, items));
        }
    }

    #[test]
    fn carpinus_state_tails_and_missing_base() {
        for (format, recipient) in [
            (FORMAT_18C2D, 0x8005),
            (FORMAT_18C37, 0x8005),
            (FORMAT_18C37, 0x8805),
        ] {
            check_carpinus_state_accounting(format, recipient);
        }
    }

    fn check_carpinus_state_accounting(format: u32, recipient: u16) {
        let frame = |state: &[u8], footer: [u32; 3]| {
            let mut b = recipient.to_le_bytes().to_vec();
            b.extend([0x9a, 0xf0]);
            let body = (4 + state.len() + 12) as u32 * 8;
            b.extend([(body as u8 & 0x7F) | 0x80, (body >> 7) as u8]);
            b.extend((-(((state.len() + 12) * 8) as i32)).to_le_bytes());
            b.extend_from_slice(state);
            for n in footer {
                b.extend(n.to_le_bytes());
            }
            b
        };
        let key = u32::from(recipient >> 11) << 16 | 0xF09A;
        let mut lg = Logical::default();
        // Full state of 39 bits read up to bit 32: with the alignment, one
        // whole unread byte, opaque rather than padding.
        let full = frame(&[2, 0, 0, 7, 0], [39, 0, 1]);
        let mut st = EcsState::new_for_format(format);
        let n = full.len() as u64;
        let parse = |data: &[u8], st: &mut EcsState, lg: &mut Logical| {
            parse_for_format(&packet(4, data), format, st, lg)
        };
        assert_eq!(parse(&full, &mut st, &mut lg), Some(Ok(n)));
        let label = "Carpinus state unread bytes";
        assert_eq!(
            (lg.padding, &lg.items[..]),
            (0, &[(Cat::Opaque, label, key, 8)][..])
        );
        // An XOR state spans its encoded body: 3 unread bits of the 52-bit
        // state and 4 alignment bits are padding.
        let mut st = EcsState::new_for_format(format);
        let base = frame(&[2, 1, 0, 0xff, 0xff, 0x80, 0], [49, 0, 1]);
        parse(&base, &mut st, &mut lg);
        let xor = frame(&[0; 7], [52, 1, 2]);
        let n = xor.len() as u64;
        assert_eq!(parse(&xor, &mut st, &mut lg), Some(Ok(n)));
        assert_eq!((lg.padding, lg.items.len()), (7, 0));
        // Without its base the delta is opaque, as for `0xF074`.
        let r = parse(&xor, &mut EcsState::new_for_format(format), &mut lg);
        assert_eq!(r, Some(Ok(n - 7)));
        let label = "Carpinus delta without base";
        assert_eq!(
            (lg.padding, &lg.items[..]),
            (4, &[(Cat::Opaque, label, key, 52)][..])
        );
        // A compressed delta without base: the 18-byte LZ4 block is the
        // undecoded wire span, although its body expands to 40 bytes.
        let mut lz4 = vec![0x1F, 0, 1, 0, 20, 0xC0]; // 0, 39 × copy, 12 literals
        for n in [320u32, 1, 2] {
            lz4.extend(n.to_le_bytes());
        }
        let mut p = recipient.to_le_bytes().to_vec();
        p.extend([0x9a, 0xf0, 0xB0, 0x01]); // 176 bits follow
        p.extend(416i32.to_le_bytes());
        p.extend(&lz4);
        let r = parse(&p, &mut EcsState::new_for_format(format), &mut lg);
        assert_eq!(r, Some(Ok((p.len() - lz4.len()) as u64)));
        assert_eq!(lg.block, Some(("Carpinus lz4", 144, 416)));
        assert_eq!(
            (lg.padding, &lg.items[..]),
            (0, &[(Cat::Opaque, label, key, 320)][..])
        );
    }

    #[test]
    fn ground_sync_delta_unused_code_nibble_is_padding() {
        let f074 = |end, full: bool, seq: u64, data: &[u8]| {
            let mut bits = Vec::new();
            le(&mut bits, 1, 2); // first unit
            le(&mut bits, end, 2);
            le(&mut bits, u64::from(1.0f32.to_bits()), 4);
            le(&mut bits, 0, 2);
            put(&mut bits, 1, 1); // present
            put(&mut bits, 0, 14); // flags b..g, count_h
            put(&mut bits, 1, 1); // payload
            put(&mut bits, u64::from(full), 1);
            put(&mut bits, u64::from(!full), 5); // dist
            put(&mut bits, seq, 8); // sequence: low 8 bits, then high 5
            put(&mut bits, 0, 5);
            put(&mut bits, data.len() as u64, 8);
            bits.resize(bits.len().next_multiple_of(8), false);
            for &b in data {
                put(&mut bits, u64::from(b), 8);
            }
            put(&mut bits, 0, 3); // words_j, slots, no length block
            bits.resize(bits.len().next_multiple_of(8), false);
            counted([0x02, 0x58, 0x74, 0xF0], &bits)
        };
        // Sixteen zero symbols XORed onto the state [1, 0, 0, 0]: three codes
        // ending in 0x6F (one code in the last byte, whose high nibble is
        // never read) or four codes ending in 0xDE.
        let mut seen = Vec::new();
        for delta in [[0x0F, 0xA0, 0x6F], [0x03, 0x00, 0xDE]] {
            let mut st = EcsState::new();
            let mut lg = Logical::default();
            let full = f074(2, true, 0, &[1, 0, 0, 0]);
            parse(&packet(4, &full), &mut st, &mut lg);
            let p = f074(2, false, 1, &delta);
            let n = p.len() as u64;
            assert_eq!(parse(&packet(4, &p), &mut st, &mut lg), Some(Ok(n)));
            assert!(lg.items.is_empty());
            seen.push((lg.padding, lg.decoded().unwrap()));
        }
        // Both forms have five record-tail bits, separate from the code nibble.
        assert_eq!(seen[1].0, 5);
        assert_eq!(seen[0], (9, seen[1].1 - 4));

        // This full packet stores the first base, then lacks the second
        // unit's presence bit. Reject it without crediting its base later.
        let mut st = EcsState::new();
        let mut lg = Logical::default();
        let incomplete = f074(3, true, 0, &[1, 0, 0, 0]);
        assert_eq!(
            parse(&packet(4, &incomplete), &mut st, &mut lg),
            Some(Err(()))
        );
        let delta = f074(2, false, 1, &[0x03, 0x00, 0xDE]);
        assert_eq!(
            parse(&packet(4, &delta), &mut st, &mut lg),
            Some(Ok(delta.len() as u64 - 3))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "0xF074 delta missing base", 0x000B_F074, 24)]
        );
    }

    #[test]
    fn nonstandard_field_forms_are_unsupported() {
        // Field 3 only: var-u32 bit count and its byte-aligned stream, then
        // an explicit 16-bit size code (5 table padding bits).
        let msg = |id: u16, count: u8, byte: u8| {
            let [lo, hi] = id.to_le_bytes();
            vec![0x02, 0x58, lo, hi, 5, 0, 0x08, count, byte, 0x02, 0x00]
        };
        let mut st = EcsState::new();
        let mut lg = Logical::default();
        // Three target-indicator value bits instead of 27 f32 values.
        let p = msg(0xF07A, 3, 0xA0);
        assert_eq!(parse(&packet(4, &p), &mut st, &mut lg), Some(Ok(10)));
        let key = 11 << 16 | 0xF07A;
        let label = "target-indicator value count";
        assert_eq!(lg.items, [(Cat::Unsupported, label, key, 3)]);
        assert_eq!(lg.padding, 5 + 5);
        // An 8-bit trigger filter is not a whole number of 16-bit unit ids.
        let p = msg(0xF028, 8, 0xAB);
        assert_eq!(parse(&packet(4, &p), &mut st, &mut lg), Some(Ok(10)));
        let key = 11 << 16 | 0xF028;
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "trigger filter length", key, 8)]
        );
        assert_eq!(lg.padding, 5);
    }

    #[test]
    fn section_ledger_classes() {
        // One bool slot (3 padding bytes) and one unused name-map byte.
        let blk = [
            1, 1, 3, b'n', 0, 0xCC, 1, 1, 0, 0, 0, 0, 9, 1, 0xAA, 0xBB, 0xCC, 0, 1, 0,
        ];
        let mut trailing = blk.to_vec();
        trailing.extend([0xEE, 0xEE]);
        let mut packed = vec![2, 29, 0, 0, 0x28, 0xB5, 0x2F, 0xFD, 0x20, 20, 0xA1, 0, 0];
        packed.extend(blk);
        let stats = |raw: &[u8]| {
            let mut s = SectionStats::default();
            s.add(raw, &Limits::default());
            s
        };
        let s = |wire, logical, padding, opaque, unsupported, malformed| SectionStats {
            sections: 1,
            wire,
            logical,
            padding,
            opaque,
            unsupported,
            malformed,
        };
        assert_eq!(stats(&[]), SectionStats::default());
        assert_eq!(stats(&blk), s(20, 20, 3, 1, 0, 0));
        assert_eq!(stats(&trailing), s(22, 22, 3, 3, 0, 0));
        // Packed: the 4-byte label and size, then the 20 decompressed bytes.
        assert_eq!(stats(&packed), s(33, 24, 3, 1, 0, 0));
        assert_eq!(stats(&[3, 0, 0]), s(3, 3, 0, 0, 3, 0));
        assert_eq!(stats(&[1, 5]), s(2, 2, 0, 0, 0, 2));
        // Param type 0: the game's loader rejects it, so it is malformed.
        let mut type0 = blk;
        type0[12] = 0;
        assert_eq!(stats(&type0), s(20, 20, 0, 0, 0, 20));
        assert_eq!(stats(&blk).decoded(), Some(16));
    }

    #[test]
    fn explosion_weapon_state_and_ecs_accounting() {
        let mut state = EcsState::new();

        // 0xD01F AirExplosionEffect on GAME_OBJECT (0x5802): real 25-byte body shape.
        let d01f = [
            0x02, 0x58, 0x1f, 0xd0, // envelope: GAME_OBJECT, 0xD01F
            0x17, 0x00, 0x0e, // table_off=23, mask=0x0e (fields 1,2,3)
            0x00, 0x00, 0x80, 0x3f, 0x00, 0x00, 0x00, 0x40, 0x00, 0x00, 0x40, 0x40, // pos
            0x00, 0x00, 0x80, 0x3f, // scale = 1.0
            0x09, 0x00, 0x00, 0x00, // effect_id = 9
            0xd2, 0x00, // size codes: 6 (96b), 4 (32b), 4 (32b) -> 110 100 100 0000000
        ];
        let mut lg = Logical::default();
        assert_eq!(parse(&packet(4, &d01f), &mut state, &mut lg), Some(Ok(29)));
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 7);
        assert_eq!(lg.decoded(), Some(29 * 8 - 7));

        // 0xF0E3 WeaponPhysState on cat 0: 577 bits + 3-bit opaque syncer suffix = 580 bits (4 pad).
        let mut f0e3 = vec![0x00, 0x00, 0xe3, 0xf0];
        f0e3.push(51); // slot
        f0e3.extend_from_slice(&0u32.to_le_bytes()); // param_d0
        f0e3.extend_from_slice(&0x000b_f413u32.to_le_bytes()); // projectile_id
        f0e3.extend_from_slice(&[0xc4, 0x04]); // var_u32(580)
        f0e3.extend_from_slice(&[0u8; 72]); // 576 bits of bulk state
        f0e3.push(0b0101_0000); // has_delta=0, 3-bit tail 101, 4 pad bits
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f0e3), &mut state, &mut lg),
            Some(Ok(f0e3.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "weapon physics syncer suffix", 0x0000_f0e3, 3)]
        );
        assert_eq!(lg.padding, 4);

        // 0xF054 (UnitRearm) and 0xF075 (AirfieldServiceReady): bodyless, 0 padding.
        for raw in [&[0x00, 0x00, 0x54, 0xf0][..], &[0x00, 0x00, 0x75, 0xf0][..]] {
            let mut lg = Logical::default();
            assert_eq!(parse(&packet(4, raw), &mut state, &mut lg), Some(Ok(4)));
            assert_eq!(lg.items, []);
            assert_eq!(lg.padding, 0);
        }

        // 0xF10C VisualTorpedoes on SESSION_OBJECT (0x5800): one 36-byte record (288 bits).
        let mut f10c = vec![0x00, 0x58, 0x0c, 0xf1];
        f10c.extend_from_slice(&[0xa0, 0x02]); // var_u32(288)
        f10c.extend_from_slice(&7u32.to_le_bytes()); // torpedo_id
        f10c.extend_from_slice(&0u32.to_le_bytes()); // owner_word
        f10c.push(3); // var_u16 preset len = 3
        f10c.extend_from_slice(b"g7a");
        for v in [1.0f32, 2.0, 3.0, 4.0, 5.0, 0.5] {
            f10c.extend_from_slice(&v.to_le_bytes());
        }
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f10c), &mut state, &mut lg),
            Some(Ok(f10c.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 0);

        // 0xF172 UnitTargetSelection on cat 1 with known field 1 (u16) + unknown field 2 (u8).
        let f172 = [
            0x01, 0x08, 0x72, 0xf1, // cat 1, idx 1, 0xF172
            0x06, 0x00, 0x06, // table_off=6, mask=0x06 (fields 1, 2)
            0xff, 0xff, // field 1 = 0xFFFF
            0xaa, // field 2 = unknown 8-bit field
            0x68, // size codes: 3 (16b), 2 (8b) -> 011 010 00 (2 pad bits)
        ];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f172), &mut state, &mut lg),
            Some(Ok(f172.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "type-4 raw field-table field", 0x0001_f172, 8)]
        );
        assert_eq!(lg.padding, 2);

        // ECS 0x95B50DDE (EventShipRemoveBreach): register single-class sync table and parse.
        let mut ecs_state = synced(ecs::message_class::SHIP_REMOVE_BREACH);
        let msg = [ecs::kind::ENTITY_MSG, 5, 0, 0, 0x02, 0x00, 0x00, 0x00];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &msg), &mut ecs_state, &mut lg),
            Some(Ok(msg.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 0);
    }

    #[test]
    fn ground_action_winch_and_ecs_accounting() {
        let mut state = EcsState::new();

        // 0xF126 GroundModelAction on cat 1 (extended ID + 9B synthetic body).
        let f126 = [
            0xff, 0x0f, 0x05, // cat 1 ext ID = 5
            0x26, 0xf1, // 0xF126
            0x08, 0x00, 0x06, 0x00, 0x80, 0x00, 0x00, 0x00, 0x30,
        ];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f126), &mut state, &mut lg),
            Some(Ok(f126.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 9); // 7 data pad bits (1+32=33) + 2 size-table pad bits

        // 0xF0C7 UnitWinchDetach on cat 19 (0x9800): clean 6B body, 5 size-table pad bits.
        let f0c7 = [0x00, 0x98, 0xc7, 0xf0, 0x05, 0x00, 0x02, 0x01, 0x08, 0x60];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f0c7), &mut state, &mut lg),
            Some(Ok(f0c7.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 5);

        // 0xF0C7 with an unknown extra field 2 (8 bits) accounts it as opaque.
        let f0c7_extra = [
            0x00, 0x98, 0xc7, 0xf0, 0x06, 0x00, 0x06, 0x01, 0x08, 0x55, 0x68,
        ];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f0c7_extra), &mut state, &mut lg),
            Some(Ok(f0c7_extra.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "type-4 raw field-table field", 0x0013_f0c7, 8)]
        );
        assert_eq!(lg.padding, 2);

        // 0xF0F9 (UnitRefuel), 0xF092 (RespawnBaseDestroyed), 0xF094 (RespawnBaseResurrected): empty.
        for raw in [
            &[0xff, 0x07, 0x05, 0xf9, 0xf0][..],
            &[0x01, 0x20, 0x92, 0xf0][..],
            &[0x01, 0x20, 0x94, 0xf0][..],
        ] {
            let mut lg = Logical::default();
            assert_eq!(
                parse(&packet(4, raw), &mut state, &mut lg),
                Some(Ok(raw.len() as u64))
            );
            assert_eq!(lg.items, []);
            assert_eq!(lg.padding, 0);
        }

        // 0xF09D EconUpdateModification on 0x5807: synthetic 21B body.
        let mut f09d = vec![0x07, 0x58, 0x9d, 0xf0, 0x13, 0x00, 0x0e];
        f09d.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        f09d.extend_from_slice(&7i32.to_le_bytes());
        f09d.extend_from_slice(&(-1i32).to_le_bytes());
        f09d.extend_from_slice(&[0xb2, 0x00]);
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f09d), &mut state, &mut lg),
            Some(Ok(f09d.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 7);

        // 0xF0C1 EconInitAmmo on 0x5807: synthetic body with two 6-byte strings.
        let mut f0c1 = vec![0x07, 0x58, 0xc1, 0xf0, 0x19, 0x00, 0x0e];
        f0c1.extend_from_slice(&42u64.to_le_bytes());
        f0c1.push(6);
        f0c1.extend_from_slice(b"unit_a");
        f0c1.push(6);
        f0c1.extend_from_slice(b"ammo_b");
        f0c1.extend_from_slice(&[0xa0, 0xe0, 0x1c, 0x00]);
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &f0c1), &mut state, &mut lg),
            Some(Ok(f0c1.len() as u64))
        );
        assert_eq!(lg.items, []);
        assert_eq!(lg.padding, 7);

        // 0xD039 UnitWinch (class 21): synthetic record with all 6 fields decoded, 0 opaque bits.
        let mut winch = vec![
            0x02, 0x58, 0x39, 0xd0, // 0x5802 0xD039
            0x00, 0x01, 0x00, // flag=0, count=1 (plain)
            0x15, // class 21 (UnitWinch)
            0x28, 0x00, 0x06, 0x30, // IdFields header (6 fields, ids 1..=6, 33B data)
            0x02, // field 1: winch_id = 2
            0x01, 0x08, // field 2: unit_a_raw = 0x0801
            0x02, 0x08, // field 3: unit_b_raw = 0x0802
        ];
        for v in [1.0f32, 2.0, 3.0, 4.0, 5.0, 6.0, 100.0] {
            winch.extend_from_slice(&v.to_le_bytes());
        }
        winch.extend_from_slice(&[0x29, 0xcb, 0x80, 0x4d, 0xed, 0x00]); // size + id tables
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(4, &winch), &mut state, &mut lg),
            Some(Ok(winch.len() as u64))
        );
        assert_eq!(lg.items, []);

        // ECS 0x000CAD30 (EventOnShellToggleGuidance): synthetic 3-byte EntityId, 0 opaque / 0 pad.
        let mut ecs_tog = synced(ecs::message_class::SHELL_TOGGLE_GUIDANCE);
        let msg_tog = [ecs::kind::ENTITY_MSG, 5, 0, 0, 0x12, 0x00, 0x03];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &msg_tog), &mut ecs_tog, &mut lg),
            Some(Ok(msg_tog.len() as u64))
        );
        assert_eq!((lg.items.len(), lg.padding), (0, 0));

        // Trailing byte after ECS 0x000CAD30 counts as opaque, not decoded.
        let msg_tog_trail = [ecs::kind::ENTITY_MSG, 5, 0, 0, 0x12, 0x00, 0x03, 0xaa];
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &msg_tog_trail), &mut ecs_tog, &mut lg),
            Some(Ok(msg_tog_trail.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(Cat::Opaque, "type-6 message trailing bytes", 0x000c_ad30, 8)]
        );
        assert_eq!(lg.padding, 0);

        // ECS 0x1645A316 (EventCreateNotLockedFx): synthetic body, 0 opaque / 0 pad.
        let mut ecs_fx = synced(ecs::message_class::CREATE_NOT_LOCKED_FX);
        let mut msg_fx = vec![ecs::kind::ENTITY_MSG, 5, 0, 0, 7];
        msg_fx.extend_from_slice(b"fx_test");
        msg_fx.extend_from_slice(&[0u8; 48]);
        let mut lg = Logical::default();
        assert_eq!(
            parse(&packet(6, &msg_fx), &mut ecs_fx, &mut lg),
            Some(Ok(msg_fx.len() as u64))
        );
        assert_eq!((lg.items.len(), lg.padding), (0, 0));
    }

    #[test]
    fn format_18c37_reflection_context_joins_resolve_known_and_preserve_unknown() {
        let mut state = EcsState::new_for_format(FORMAT_18C37);
        let mut lg = Logical::default();

        // 1) Category-5 MissionZone join on 0x18C37:
        // Zone index 1 establishes CaptureZone (type 1) via id 69 (iconIdx).
        let obj1 = [6, 0, 1, 0x80, 0x01, 69, 0x40];
        let mut pkt1 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj1.len() + 2) as u8,
            0,
            0x01,
            0x28,
        ];
        pkt1.extend(obj1);
        assert_eq!(
            parsed_bytes(&packet(4, &pkt1), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(10))
        );
        assert!(lg.items.is_empty());
        assert_eq!(state.zone_types.get(&1), Some(&1));

        // Subsequent ambiguous id 67 (mpTimeX100, 8 bits) on zone index 1 resolves via joined zone_type.
        let obj2 = [6, 0, 1, 0x80, 0x9C, 67, 0x40];
        let mut pkt2 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj2.len() + 2) as u8,
            0,
            0x01,
            0x28,
        ];
        pkt2.extend(obj2);
        assert_eq!(
            parsed_bytes(&packet(4, &pkt2), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(10))
        );
        assert!(lg.items.is_empty());

        // Unseen zone index 2 carrying only id 67 stays unresolved (missing context, not invented).
        let obj3 = [9, 0, 1, 0x80, 0x00, 0x00, 0x80, 0x3F, 67, 0x80];
        let mut pkt3 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj3.len() + 2) as u8,
            0,
            0x02,
            0x28,
        ];
        pkt3.extend(obj3);
        assert_eq!(
            parsed_bytes(&packet(4, &pkt3), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(10))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Opaque,
                "reflectable variable, zone type unknown",
                5 << 16 | 67,
                32
            )]
        );

        // 2) Category-1 UnitStorage join on 0x18C37:
        // EntityId(0x401) -> index=1, generation=1. Record unit_type=3 (GroundModel).
        let entity = ecs::EntityId(0x0040_0001);
        state
            .unit_types
            .insert(entity.index(), (entity.generation(), 3));

        // Extended category-1 object (raw 0x0FFF + var_u32 EntityId 0x0040_0001 = [0x81, 0x80, 0x80, 0x02])
        // carrying only ambiguous id 136 (0x0088, 32-bit f32/u32 = size code 4 -> 0x80).
        // 136 is shared by type 3 (u32) and type 5 (u32), so without UnitStorage it stays subclass unknown.
        let obj_u1 = [9, 0, 1, 0x80, 1, 0, 0, 0, 136, 0x80];
        let mut pkt_u1 = vec![
            0x02,
            0x58,
            0xAA,
            0xF0,
            1,
            0,
            (obj_u1.len() + 6) as u8,
            0,
            0xFF,
            0x0F,
            0x81,
            0x80,
            0x80,
            0x02,
        ];
        pkt_u1.extend(obj_u1);
        assert_eq!(
            parsed_bytes(&packet(4, &pkt_u1), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(14))
        );
        assert!(lg.items.is_empty());

        // Different entity (index=2, generation=1: 0x0040_0002 = [0x82, 0x80, 0x80, 0x02])
        // without UnitStorage stays unresolved ("reflectable variable, subclass unknown").
        let mut pkt_u2 = pkt_u1.clone();
        pkt_u2[10] = 0x82;
        assert_eq!(
            parsed_bytes(&packet(4, &pkt_u2), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(14))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Opaque,
                "reflectable variable, subclass unknown",
                1 << 16 | 136,
                32
            )]
        );

        // Wrong generation (index=1, generation=2: 0x0080_0001 = [0x81, 0x80, 0x80, 0x04])
        // does not join against generation 1.
        let mut pkt_u1_gen2 = pkt_u1.clone();
        pkt_u1_gen2[13] = 0x04;
        assert_eq!(
            parsed_bytes(&packet(4, &pkt_u1_gen2), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(14))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Opaque,
                "reflectable variable, subclass unknown",
                1 << 16 | 136,
                32
            )]
        );
    }

    #[test]
    fn client_hit_context_unsupported_version_is_unsupported() {
        // 0xD0FE on cat 1 with field 1 carrying version 11 (16 bits) + 8 trailing bits = 24 bits.
        // FieldTable: size_off=7, mask=0x02, field1 = [24, 11, 0, 0xAA] (32 bits -> size code 4 = 0x80).
        let pkt = [
            0x01, 0x08, // cat 1, idx 1
            0xFE, 0xD0, // 0xD0FE
            7, 0,    // size_table_offset = 7
            0x02, // mask: field 1
            24, 11, 0, 0xAA, // field 1: bit_len=24, version=11u16 LE, 1 extra byte
            0x80, // size_table: code 4 (32 bits), 5 padding bits
        ];
        let mut state = EcsState::new_for_format(FORMAT_18C37);
        let mut lg = Logical::default();
        assert_eq!(
            parsed_bytes(&packet(4, &pkt), FORMAT_18C37, &mut state, &mut lg),
            Some(Ok(pkt.len() as u64 - 1))
        );
        assert_eq!(
            lg.items,
            [(
                Cat::Unsupported,
                "client hit-context version",
                1 << 16 | 0xD0FE,
                8
            )]
        );
    }

    #[test]
    fn unsupported_zero_body_messages_remain_visible_in_diagnostics() {
        // 1) Zero-body unsupported ECS class on 0x18C37 must stay visible with bits == 0.
        const UNKNOWN_CLASS: u32 = 0xDEAD_C0DE;
        let zero_body_ecs = [ecs::kind::ENTITY_MSG, 1, 0, 0]; // entity 1, msg_id 0, 0 body bits
        let mut state = synced(UNKNOWN_CLASS);
        let mut lg = Logical::default();
        assert_eq!(
            parsed_bytes(
                &packet(6, &zero_body_ecs),
                FORMAT_18C37,
                &mut state,
                &mut lg
            ),
            Some(Ok(4))
        );
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "type-6 message class", UNKNOWN_CLASS, 0)]
        );
        let mut report = LogicalReport::default();
        report.add(6, &lg);
        assert_eq!(report.violations, 0);

        // 2) Zero-body unmapped ECS message ID (msg_id 33 absent from 32-entry table).
        let unmapped_zero = [ecs::kind::ENTITY_MSG, 1, 0, 33 << 2];
        assert_eq!(
            parsed_bytes(
                &packet(6, &unmapped_zero),
                FORMAT_18C37,
                &mut state,
                &mut lg
            ),
            Some(Ok(4))
        );
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "type-6 message id without class", 33, 0)]
        );
        report.add(6, &lg);
        assert_eq!(report.violations, 0);

        // 3) Zero-payload unsupported das_net event (only the 32-bit event hash,
        //    0 trailing payload bits: stream.len() == 32).
        let mut das_zero = vec![ecs::kind::ENTITY_MSG, 1, 0, 0];
        // BitStream embedded byte-count prefix: var_u32 bit count = 32 (0x20),
        // then 4-byte unknown event hash 0xDEADBEEF.
        das_zero.push(32);
        das_zero.extend_from_slice(&0xDEAD_BEEFu32.to_le_bytes());
        let mut das_state = synced(ecs::message_class::DAS_NET_EVENT);
        assert_eq!(
            parsed_bytes(&packet(6, &das_zero), FORMAT_18C37, &mut das_state, &mut lg),
            Some(Ok(das_zero.len() as u64))
        );
        assert_eq!(
            lg.items,
            [(Cat::Unsupported, "das_net event type", 0xDEAD_BEEF, 0)]
        );
        report.add(6, &lg);
        assert_eq!(report.violations, 0);

        // All three zero-bit unsupported items appear in the formatted CLI ledger.
        let mut out = Vec::new();
        report.write(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("accounting invariant violations: 0"));
        assert!(text.contains("0xdeadc0de"));
        assert!(text.contains("type-6 message id without class"));
        assert!(text.contains("0xdeadbeef"));

        // 4) Verified zero-body ECS classes (0xB4B5F29F and 0x5C4D2CF3) decode
        //    cleanly on both formats with zero remaining-payload items. Extra
        //    trailing bytes are accounted as opaque rather than silently dropped.
        for class in [
            ecs::message_class::EXHAUST_BACKFIRE_FX_START,
            ecs::message_class::FINISH_ASSIST,
        ] {
            for fmt in [FORMAT_18C2D, FORMAT_18C37] {
                let mut st = synced(class);
                assert_eq!(
                    parsed_bytes(&packet(6, &zero_body_ecs), fmt, &mut st, &mut lg),
                    Some(Ok(4))
                );
                assert!(lg.items.is_empty());

                let trailing_ecs = [ecs::kind::ENTITY_MSG, 1, 0, 0, 0xAB];
                assert_eq!(
                    parsed_bytes(&packet(6, &trailing_ecs), fmt, &mut st, &mut lg),
                    Some(Ok(4))
                );
                assert_eq!(
                    lg.items,
                    [(Cat::Opaque, "type-6 message trailing bytes", class, 8)]
                );
            }
        }

        // 5) Verified 0x000CAD30 (EventOnShellToggleGuidance) decodes cleanly on 0x18C37.
        let toggle_ecs = [ecs::kind::ENTITY_MSG, 1, 0, 0, 0x12, 0x00, 0x03];
        let mut toggle_state = synced(ecs::message_class::SHELL_TOGGLE_GUIDANCE);
        assert_eq!(
            parsed_bytes(
                &packet(6, &toggle_ecs),
                FORMAT_18C37,
                &mut toggle_state,
                &mut lg
            ),
            Some(Ok(toggle_ecs.len() as u64))
        );
        assert!(lg.items.is_empty());
    }
}
