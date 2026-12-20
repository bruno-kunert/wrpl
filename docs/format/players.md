# Players, teams and match statistics

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Evidence wording follows the [legend](README.md#evidence-legend). Agreement on default values alone does not establish meaning.

## Where player data lives

Category 14 reflects sparse `MPlayer` fields. Recipient indices are match player-table slots, not account IDs. An omitted field does not mean zero or clear. A slot can acquire a different account. The UID change alone does not encode a disconnect, removal or reason for reassignment. See [identity](identity.md) for reference namespaces and [MPI](mpi.md) for framing.

The results section is a separate [DataBlock](datablock.md) with repeated `player` child blocks. Static evidence identifies the following relationships, with corroboration for the populated account, team and score/statistics fields:

- `player.userId` is the signed decimal account ID as a string, from the same member as the category-14 account value. It is not a slot. Zero, missing and negative values do not identify a human account. Names and clan tags are display data.
- `player.team` comes from the same value as reflection field 9. A native mode-dependent branch can write −1. Observed battle teams are 1 and 2, but the last reflected value need not equal the results value. `countryId` (field 10) is a separate byte indexing a country name table. Results `squadId` and `autoSquad` are independent of `squadronId` (field 42).
- `matchingInfo/<decimal account>/crafts_info/arrayN` records lineup entries with fields `name`, `rank`, `mrank` and `rankUnused`. The writer also sets the `__array` marker. A lineup is not a record of what was actually used.
- Results can appear before the terminal part. Root `timePlayed` is real-valued. The native writer can add `status` with `success` or `fail`. This is not established as a general server-replay winner-team field.

## Score and round statistics

Variable 38 (`dummyForRoundScore`) starts with the scoreboard `score` (i32), then a u8 count and that many 32-bit words. Its native writer emits 45 words and its native receiver stores at most 45. The sum of the 45 words interpreted as i32 agrees with the nonzero scoreboard total in observed snapshots. This supports an additive breakdown but not a mapping of indexes, a scale, or a rule for other versions. The bank and count remain available as sent. Results `player.score` is the signed maximum of the field-38 score and the independent field-13 i16 score, the latter observed only at zero.

Variable 39 (`dummyForPlayerStat`) is a 432-bit snapshot. Types below follow the native scoreboard and results readers. Counters may overlap. For example, kills, human kills, AI kills and vehicle-class counters are not a proven disjoint partition. Results `kills` is the scoreboard's aircraft-kill column, not a total: in a `0x18C37` client replay (2.63.0.21), the results `kills`, `groundKills`, `deaths` and `score` of three players matched their in-game scoreboard aircraft kills, ground kills, deaths and score, including one player with 2 aircraft and 7 ground kills (supported for `0x18C37`, and the same keys occur in `0x18C2D` results). `groundKills` + `kills` is not established as a total kill count.

| Wire index | Type | Field | Evidence |
|---:|---|---|---|
| 0 | i16 | `kills` | Confirmed |
| 1 | i16 | `teamKills` | Confirmed |
| 2 | i16 | `deaths` | Confirmed |
| 3 | i16 | `groundKills` | Confirmed |
| 4 | i16 | `humanKills` | Supported, results observed only at zero |
| 5 | i16 | `navalKills` | Confirmed |
| 6 | i16 | `aiKills` | Confirmed |
| 7 | i16 | `aiGroundKills` | Confirmed |
| 8 | i16 | `aiNavalKills` | Supported, results observed only at zero |
| 9 | raw 16 | | Unknown |
| 10 | i16 | `assists` | Confirmed |
| 11 | i16 | `captureZone` | Confirmed |
| 12 | i32 | `damageZone` | Confirmed key and value, scale unknown |
| 13 | i32 | `destroyZone` | Supported (scoreboard), not observed in results |
| 14 | u16 | `spawnScore` | Supported (scoreboard), distinct from round score |
| 15–16 | raw 16 each | | Unknown |
| 17 | i16 | `scoutKills` | Supported (scoreboard), not observed in results |
| 18 | i32 | `awardDamage` | Supported, results observed only at zero |
| 19 | raw 16 | | Unknown |
| 20–21 | i16 each | `airSevereDamage`, `shipSevereDamage` | Supported (scoreboard), not observed in results |
| 22–23 | i16 each | `missileEvades`, `shellIntgerceptions` | Confirmed. The results key uses this spelling. |

Variable 40 (`dummyForFootballStat`) is three i16 values in order: football goals, assists and saves (supported by the mode-specific results writer). Football assists are independent of variable 39. Field 33 `squadScore` is separate from the final player score.

## Events, respawns and player state

- **Kill `0x5802/F058`:** field 1 is the credited player slot, field 3 the victim unit reference. Field 5 is a victim player-slot hint. The native HUD can use it for an unowned victim. −1 is observed. It is not an assist slot, a mandatory victim identity or a second kill. See [MPI](mpi.md) for the other fields. Death-reason codes and HP scale are not fully established.
- **Award `0x5802/F078`:** field 1 is a player slot and field 2 an award/unlock key. The native HUD treats fields 3, 4 and 5 as signed `stage`, `wp` and `exp`. These names do not establish an economy unit or conversion to mission score. Awards include streak, squad and end-of-match notices. Assist notices do not provide a complete per-victim assist stream.
- **Public flags (field 7):** bit 5 `spectator`, bit 6 `justJoined`, bit 7 `isBot` and bit 27 `isJoinedInProgress`. `spectator` is supported statically. The other named bits also occur in recordings. `justJoined` is neither a join-event count nor a connection timestamp. Preserve all bits, including unnamed ones.
- **`stateRefl` (field 32):** low byte is current player state, high byte is the native previous-state value. The receiver can use zero instead of the high byte if it has no prior update. The high byte need not equal the last reflected low byte, and zero can represent state 0. No complete enum is established. `guiState` (field 26) is separate. The scoreboard's `isDead` also uses resolved unit status, not this field alone.
- **Respawns:** field 22 `timeToRespawn` is an f32 timer with observed nonnegative countdown values and −1. `timeToRespawnInCoop` (23), `forcedRespawn` (24), per-slot uses, costs and delay lists are distinct fields. `UnitRespawn` (`0xF030`) carries a pose, [unit version](vehicles.md#status-and-version) and spawn location. Neither it nor a change in `ownedUnitRef` is a player-level respawn count.

## Player DataBlocks

Field 8 `decals` and field 12 `customState` use the same length-framed MPI DataBlock encoding. No nonempty `decals` were observed. Observed `customState` shapes:

| Child block | Shape |
|---|---|
| `numSpawnByType` | `int` parameters keyed by the mode's spawn-class names |
| `spawnScoreSpawnMul` | `real` parameters keyed by vehicle ID |
| `random_units` | Sub-blocks `spaa` and `tank` with boolean parameters keyed by vehicle ID |

`numSpawnByType` may count per-type spawns, but does not establish a full spawn history. Scope, reset rules, multiplier application and eligibility meanings are unresolved. Preserve the tree, including unknown keys. No platform or OS parameter was identified in these blocks or in result player rows.

## Account platform versus client OS

The native reader recognizes exact, case-sensitive terminal suffixes at the last `@` in the UID name: `@psn` (PlayStation Network), `@live` (Xbox), `@steam` (Steam) and `@googleplay` (Google Play). This establishes account/name markers, not original signup channel, current login provider, device or operating system. A reader can report the marker without altering the raw name. No recognized suffix means unknown, not necessarily a native PC account. PlayStation and Xbox markers were observed. Steam and Google Play are supported statically.

There is no established per-player client OS field. The recorded game version, account-name marker and UID tag are independent. The opaque 16-byte UID member and the raw tag do not have an established OS or account-origin interpretation.

## Limits

The unnamed statistic words, individual score-bank index meanings, precise score/award units and overlap among kill classes are unresolved. Matching result and reflection values do not establish complete event coverage, an event-to-counter attribution rule, or a full player-state transition graph.
