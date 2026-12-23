# Identity, references and lifetimes

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. The entity-reuse observations also include server replays from 2.61.0.71. Evidence wording follows the [legend](README.md#evidence-legend). Identifiers are scoped to their wire namespaces, not globally unique keys.

## Namespaces and references

| Namespace | Representation and scope | Evidence and limits |
|---|---|---|
| Recording | Header `sessionId` (u64), `playerNo` (i32), part number (u16). `playerNo = 0x80000000` (−2³¹) identifies the server recorder in the sampled recordings, not an absent player reference. | Confirmed: recorder and part-rotation paths, corroborated by matching headers. See [container](container.md). |
| Player slot | Category-14 MPI index is a slot in the match player table, not a UID or team. UnitStorage field 13 is a signed slot, and −1 means no owning player. Field 14 independently indicates that the unit is the owner's current unit. | Confirmed: native table lookup and UnitStorage gather, corroborated by replay reflection and construction records. The native lookup can remap 250 to 0 in a particular mode. This is not a general replay interpretation. |
| Account | Signed 64-bit member of category-14 `uid`, the first eight bytes. The adjacent 16-byte member is opaque. | Confirmed: native account getter and field copier, corroborated by results. A constructor default of −1 is supported. Other negative values occur and must be preserved. A slot can acquire a different account. Cross-recording stability is not established. |
| MPI recipient | u16 with 5-bit category and 11-bit index. Index `0x7FF` introduces a varint except for the ignored recipient `0xFFFF`. The index is category-specific. Opcode `0xFFFF` is separately ignored. Other opcodes can have category-specific meanings. | Confirmed: native dispatch and replay envelopes. Categories `0, 1, 2, 12, 13, 16, 17, 18, 25` use the extension as the unit ECS ID (static support where unobserved). There is no 11-bit unit index in that form. The entity resolver rejects `0` and `0xFFFFFFFF`, but failure to resolve need not prevent dispatch. The extension is not known to mean ECS ID in every category. |
| Unit table | UnitStorage field 0 represents the low 11-bit index as a u32. Type 2 and ground-sync `0xF074` carry the table index directly. Many MPI body *references* instead carry a tagged u16 with `0xFFFF` for no unit. | Confirmed: native gather and lookup, corroborated by references in recordings. A table index can be reused by another entity. |
| ECS entity | `(index << 10) \| generation`. Server reader limits are index `0xFFFFF` and generation `0x3FF`. Encoding is field-specific: compact 2/3/4-byte ECS ID, varint in the extended MPI envelope, raw u32 in e.g. `0xF11A`. | Confirmed: ECS reader and native unit resolver, corroborated by replay constructions and references. Player `spectatedModel`, `ownedUnitRef`, `controlledUnitRef`, `supportUnitRef`, `wreckedPartShipUnitRef` and `missionSupportUnitRef` are separate ECS reference roles. Zero is observed for empty player references, not established as a universal sentinel. |
| Team and army | Player reflection variable 9 is `team` (u8). UnitStorage field 10 is `unitArmyNo` (u8). | Confirmed independently by native registration/gather and observations. Owner team and unit army agree in sampled construction records with a known reflected owner team. This does not make army, team, country, squad and zone state interchangeable. |

For fields known to use tagged unit references, first check `raw == 0xFFFF` for no unit. The selector is `raw >> 11` and the index `raw & 0x7FF`. Selectors 0–2 address the main table and 9–10 the alternate tables. The latter are supported statically but unobserved here. Index `0x7FF` and other selectors are not supported tagged references. Preserve the raw word when a reference cannot be interpreted. Do not apply this split to arbitrary u16 fields.

These body fields use the tagged encoding. Supported statically: the native readers pass them to the tagged-reference resolver.

| Message | Fields |
|---|---|
| Kill `0xF058` | 3 victim, 4 offender |
| Severe/Critical Damage `0xF157`/`0xF056` | 1 victim, 4 offender |
| HitContext `0xF15F` | 1 offender, 3 spawner |
| Hit camera `0xF0C2` | 1 offender |
| Hit effect `0xF0E9` | offender unit |
| Offender records in `0xF133`, `0xF117`, `0xF13C`, `0xF015`, `0xF14B` and in ship breach and fire events | offender unit |
| Unit detected `0xF037` | 1 observer, 2 detected |
| Winch detach `0xF0C7` | 1 unit |
| Selected target `0xF172` | 1 target |
| Unit hit notice `0xF159` | 1 other unit |
| Run trigger action `0xF028` | field 3 words |
| Player variable `killer` | unit |

Replica identifiers are class-specific. The [replica layouts](mpi.md) distinguish zone ID and subclass, mission-area ID and category-22 index, and the low byte of the category-8 objective index from the full 11-bit index. Equal low bytes need not identify the same objective. An empty singleton record does not define an identifier. A category alone does not imply an ID field in `RespawnBase` or `MissionDrawing`.

### Event references and unresolved relationships

- **Supported:** Kill field 1, Severe/Critical Damage field 2 and Award field 1 are player-slot references in the observed event forms. Kill field 1 names the credited player. It is not derived from current ownership of the offender. Kill player −1 and other values without a roster entry are observed. Neither the tagged-unit `0xFFFF` nor the server-recorder sentinel is defined for these i32 fields.
- **Supported:** objective `starterPlayerId` is a u8 player slot. `targetPlayerId` is a separate u8 target field with a supported slot interpretation. Both use `0xFF` for unset ([mission semantics](environment.md#tickets-objective-states-and-timers)).
- **Supported:** notice `0x5807/F09C` field 1 is a 64-bit recipient key compared with a local-player identity by the native reader. It matches the account member in observed messages, but the full domain is not established.
- **Supported:** header `numPlayers` sizes the native replay player table, not the number of reflected accounts. Zero selects a default of 32 slots in multiplayer or one otherwise. Account changes do not encode removal, reconnect timing or the reason for reassignment.
- **Supported:** category-14 `memberId` (field 11) is a separate member identifier used in routing, observed only at `0xFFFF`. Its allocation domain and reuse policy are unknown. Neither it nor the UID tag is the account ID.
- **Supported:** `ownedByPlr` uses a player sync-EID lookup before producing a player slot. Its input is not the account ID or the player's unit ECS reference. The carrier and scope of the sync-EID remain open. Category-14 `forceLockTarget` (field 43) is a tagged unit reference with `0xFFFF` for no unit.

## Lifetimes and part order

Type-6 `0x24` and `0x25` carry an ECS creation with a full entity ID and a construction block. `0x26` carries removal of the full ID. Both reuse of a slot with a different generation and re-creation with the exact same `(index, generation)` after removal are observed in `0x18C2D`. These messages describe replication visibility. The full ID is not a recording-wide unique instance key. Unit-table indices have no generation on the wire and are also reused. These observations do not establish wraparound behavior.

ECS removal, a unit death/status report, ownership changes and replica state changes are separate wire events. Ending a recording is not an ECS removal. A reference can precede construction, follow removal or name an ID not introduced in the recording. Neither these cases, an MPI replica announcement (`0xD039`), nor a seek snapshot imply a new ECS creation. Mission/world replicas have a separate namespace from ECS construction.

See [replay parts](time.md#replay-timeline-and-parts) for the distinction between ordinary continuations and seek snapshots. Reference resolution is not required for framing or decoding a reference field. Template and message-class dictionaries and the `0xF074` and `0xF09A` delta histories are separate wire decoding dependencies. Their scope and reset rules do not follow from entity or unit-slot reuse.
