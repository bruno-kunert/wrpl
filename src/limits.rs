/// Resource bounds applied while reading untrusted replays.
///
/// [`crate::PacketReader`] memory is bounded by `max_packet_size` plus
/// decompressor state (for zstd up to `max_zstd_window`). The stream itself is
/// never fully buffered.
///
/// The limits bound memory and each single decompression or history, not the
/// total work: the decompressed size of a packet stream is not capped (a
/// caller can budget with [`crate::PacketReader::offset`]), and values decoded
/// on request (embedded DataBlocks, compressed buffers, delta bases) are each
/// bounded but may occur many times in one packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Largest accepted packet body or expanded nested MPI stream.
    pub max_packet_size: u32,
    /// Largest zstd window (bytes) a packet or nested MPI stream frame may
    /// declare. The decoder allocates a buffer of about this size.
    /// Default 64 MiB (`ruzstd`'s own default is 128 MiB).
    pub max_zstd_window: u32,
    /// Largest accepted settings, results or UnitStorage BLK, and largest
    /// decompressed body (and zstd window) of a zstd-packed BLK.
    pub max_blk_size: u32,
    /// Deepest accepted BLK block nesting (root = 0). The game itself rejects
    /// depths above 500, which [`crate::blk::decode`] always enforces too.
    pub max_blk_depth: u32,
    /// Largest accepted sum of per-block parameter counts in a BLK, i.e. the
    /// parameters visited by a full tree walk. Only format `0x06` can exceed
    /// the stored parameter count, since its blocks may share runs.
    pub max_blk_params: u32,
    /// Largest accepted memory footprint (bytes, approximate) of one
    /// [`crate::ecs::TemplateRegistry`]: template names, component index
    /// lists, component definitions and synced strings. Decompressed type-6
    /// payloads are bounded by `max_packet_size`.
    pub max_ecs_registry: u32,
    /// Largest accepted total size (bytes) of retained unit payloads and
    /// per-index rings in a [`crate::ground_sync::History`] (`0xF074`).
    pub max_ground_history: u32,
    /// Largest accepted total size (bytes, approximate) of one damage-model
    /// history: receiver rings and retained `0xF09A` state.
    pub max_damage_history: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_packet_size: 16 << 20,
            max_zstd_window: 64 << 20,
            max_blk_size: 16 << 20,
            max_blk_depth: 128,
            max_blk_params: 1 << 22,
            max_ecs_registry: 16 << 20,
            max_ground_history: 64 << 20,
            max_damage_history: 64 << 20,
        }
    }
}
