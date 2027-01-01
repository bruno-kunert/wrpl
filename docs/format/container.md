# Container: header and sections

Scope: formats `0x18C2D` and `0x18C37`, with static evidence from Linux client
builds 2.61.0.42 and 2.61.0.69 (`0x18C2D`) and 2.63.0.9 (`0x18C37`), and replay
observations. Evidence markers follow the [legend](README.md#evidence-legend).

Strings occupy fixed-width, NUL-padded byte slots. Their character encoding is
unspecified. Quoted field names come from the client metadata interface.

## Layout

| File range (end exclusive) | Contents |
|---|---|
| `[0, 1234)` | Fixed header |
| `[1234, 1234 + max(settings_size, 0))` | [Settings DataBlock](datablock.md) |
| After settings to results offset or EOF | [Compressed packet stream](packet-stream.md) |
| `[results_offset, EOF)` if `results_offset >= 1234` | [Results DataBlock](datablock.md) |

Observed nonempty settings and results trees end at their section boundaries (R).
A reader should reject settings extending past EOF and a present results offset
before stream start or past EOF. It should locate the stream with the settings
size rather than by searching for a compression signature. Static evidence shows
the client reads the settings tree from just after the header when the signed
size is positive. The recorded size matches the tree size in observed files. The
recorder fills in the results offset after appending results.

## Header (1234 bytes)

Both `0x18C2D` and `0x18C37` use this packed, 1234-byte header. The recorder
initializes it to zero. Historical `0x18C0B` also used a 1234-byte header (R), but
its individual fields are not audited here.

| Offset | Type | Field | Notes | Conf |
|---:|---|---|---|---|
| 0 | u32 | file id | `0x1000ACE5` (`E5 AC 00 10`) | C |
| 4 | u32 | "version" | format version, not game version | C |
| 8 | char[128] | "scene" | `levels/<name>.bin` | C |
| 136 | char[260] | "missionFile" | mission `.blk` path | C |
| 396 | char[128] | "missionName" | | C |
| 524 | char[128] | "environment" | | C |
| 652 | char[32] | "weather" | | C |
| 684 | u32 | results offset | file size before results were appended; < 1234 = none | C |
| 688 | u8[16] | "customDifficulty" | bit fields below | C |
| 704 | u8[24] | unassigned | see below | C |
| 728 | u32 | "numPlayers" | | St |
| 732 | u64 | "sessionId" | shared by all parts of one match | C |
| 740 | u16 | part number | changes on segment rotation; 0 in observed client replays | C |
| 742 | u16 | "segmentLengthSec" | 90 observed in server parts; 0 disables segment rotation | C |
| 744 | i32 | "skiesInitialRandomSeed" | | St |
| 748 | i32 | settings size | > 0: exact byte size of settings; otherwise absent | C |
| 752 | u8[23] | unassigned | see below | C |
| 775 | i32 | "maxRespawns" | −1 = unlimited | St |
| 779 | bool | "isWorldWar" | | C |
| 780 | char[128] | "locName" | | C |
| 908 | u32 | "startTime" | Unix seconds at the start of this part; not the [packet clock](time.md) origin | C |
| 912 | u32 | "timeLimit" | | St |
| 916 | u32 | "scoreLimit" | | St |
| 920 | i32 | "killLimit" | | St |
| 924 | i32 | "gameType" | | St |
| 928 | i32 | "restoreType" | | St |
| 932 | i32 | "playerNo" | `0x80000000` (−2³¹) = server recorder; non-negative client player slot (consistent with MPI `0x5803/0xD045` field 1) | C |
| 936 | u8[4] | unassigned | see below | C |
| 940 | i32 | "numAttempts" | attempts used; observed −1 in client recordings and server part 0, 0 in later server parts | C |
| 944 | i32 | "maxAttempts" | signed comparison; −1 observed | C |
| 948 | bool | "isAttempts" | `restoreType == 0` | C |
| 949 | bool | "isLimitedAmmo" | one byte, also transferred together with offset 950 as a u16 | C |
| 950 | bool | "isLimitedFuel" | | C |
| 951 | bool | "multiplayerGame" | | C |
| 952 | u8[12] | unassigned | see below | C |
| 964 | u32 | "gameMode" | | St |
| 968 | char[128] | "chapterName" | | C |
| 1096 | char[128] | "nameKillStreaks" | | C |
| 1224 | u16 | "snapshotPeriodSec" | 0 observed on server, 60 on client; nonzero enables type-7 timestamp pre-scan in 2.63.0.9 | C |
| 1226 | u64 | "gameVersion" | `a.b.c.d`: a at bits 48–63, b at 32–47, c at 16–31, d at 0–15 | C |

The recorder forces a NUL in the last byte of each string slot. Observed tails
following the first NUL are zero. The client metadata interface exports 32-bit
integers as signed values. That interface does not define the wire field types.

**Unassigned spans:** `[704,728)`, `[752,775)`, `[936,940)` and `[952,964)`
(total 63 bytes). The analyzed recorders leave them zero. The analyzed 2.63.0.9
readers defensively zero offsets 727 and 774 along with the active string slot
ends, but do not otherwise use these spans. They were zero in the observed files.
Whether they are reserved or retired fields is unknown.

**Custom difficulty** (`[688,704)`): the analyzed clients' metadata and DataBlock
routines agree on the following 88 names, widths and positions. Bit *n* is bit
*n* mod 8 of byte ⌊*n*/8⌋. No field crosses a byte boundary. Byte 14 bits 5–7
and byte 15 are unassigned and observed zero in both formats.

| Byte | Fields, from bit 0 (width in bits when > 1) |
|---:|---|
| 0 | `setDifficulty` 2, `baseDifficulty` 2, `baseDifficultyPreset` 2, `engineControl` 2 |
| 1 | `realGunnery` 2, `realDamageModels`, `stallsAndSpins`, `redOuts`, `mortalPilots`, `manualTrimming`, `torqueAndGyro` |
| 2 | `limitedBombsMissiles`, `sensor` 2, `seeker` 2, `radarAssist`, `radar` 2 |
| 3 | `rwr` 2, `noArcadeBoost` 2, `limitViews` 2, `airplaneLimitViews` 2 |
| 4 | `droneLimitViews` 2, `tankLimitViews` 2, `shipLimitViews` 2, `humanLimitViews` 2 |
| 5 | `hudAimPrediction`, `hudMarkers` 3, `hudMarkerArrows`, `hudAircraftMarkersMaxDist` 2, `hudIndicators` |
| 6 | `hudShowTankDistance`, `hudTankRangefinder` 2, `hudMapAircraftMarkers` 2, `hudMapGroundMarkers` 2, `hudMapProjectileMarkers` |
| 7 | `hudMarkersBlink`, `hudShowAttentionMarkForAircraft`, `hudRadar`, `hudDamageModel` 2, `hudDamageIndicator`, `hudLargeAwardMessages`, `hudWarnings` |
| 8 | `flutter`, `respDifficulty` 2, `noRespawns`, `aircraftHelpers`, `collectiveDetection`, `serverSideCollectiveDetectionUseWhiteList`, `forceAircraftVisibleOnMap` |
| 9 | `detectTanksFromCamPos`, `allowControlHelpers` 2, `forceInstructor`, `distDetection` 2, `playerTurretDeviation` 2 |
| 10 | `hudOutline`, `ctaCaptureMul` 2, `damageModel` 2, `hudSpawnShotMarkers`, `hudShowEnemyDamageLog`, `bombAssaultFuseTimeOverride` |
| 11 | `noviceDM`, `crewHealingOnlyOnCaptureZone`, `showBombSight`, `showRadarGunSight`, `visibleNotTraceableIndicators`, `checkTreesForIndicators`, `drawShipBulletFallIndicator`, `showShipBulletTimer` |
| 12 | `ignoreReplenishment`, `aircraftFriendlyFireForBanOnly`, `enableLeaveKills`, `enableCrashKills`, `airToAirMissileDetection`, `missileEvasionMessage`, `rocketSpotting`, `nightVisionInTPS` |
| 13 | `hudDetectAlly`, `keepDeadTankOnMap`, `keepDeadShipOnMap`, `hudSendSquare`, `shipSupportPlanes`, `lightDM`, `checkActivityByPlayerDamage`, `shipGunsRearm` |
| 14 | `opticalAgmArcadeControl`, `independentRestock`, `submarineNoise`, `showCompartmentHpIndicator`, `allowWebUi`; bits 5–7 unassigned |
| 15 | unassigned |

The meaning of the individual values is not established.

**Header accounting:** for the two audited formats, typed fields, strings up to
and including their terminator, and the 117 named difficulty bits are fields.
Zero bytes after the string terminator are padding. The 63 zero-span bytes and
11 difficulty bits are unassigned when zero. A nonzero string tail or nonzero
content in an unassigned span or bit is opaque. Other formats are not audited.

**Client vs. server container differences (`0x18C2D` and `0x18C37`, C):** The
same header layout applies. Observed client recordings have both settings and
results, with settings keys matching same-format server part 0. Client results
may include additional identity metadata. Client files are single-part and have
no observed type-7 packets despite the nonzero snapshot period.

## Versions

| Format | Compression | Game versions observed in headers | Validation and payload coverage |
|---|---|---|---|
| `0x18C37` | zstd | Server: 2.63.0.9, 2.63.0.11, 2.63.0.15; client: 2.63.0.11, 2.63.0.15, 2.63.0.21, 2.63.0.32, 2.63.0.47, 2.63.0.50, 2.63.0.54 | Static analysis and replay observations; partial payload coverage |
| `0x18C2D` | zstd | Server: 2.61.0.42, 2.61.0.44, 2.61.0.71; client: 2.61.0.44, 2.61.0.58, 2.61.0.64, 2.61.0.67, 2.61.0.71 | Static analysis and replay observations; partial payload coverage |
| `0x18C0B` | zlib | Not recorded | Historical replay observation; framing exercised by synthetic tests, payloads raw |

The format identifier is distinct from the compiled game build: the runtime
version may replace the final two components of the compiled version. Static
analysis of 2.61.0.69 confirms the same header and packet framing as 2.61.0.42,
but there are no exact-build 2.61.0.69 replay observations. Sharing a format id
does not guarantee identical payloads: for example, [CaptureZone field 20](mpi.md#per-class-field-layouts)
is presence-delimited. The 2.63.0.9 static evidence and same-format replays
also do not establish payload equivalence across all 2.63 builds. See
[coverage](../coverage.md) for decoding scope. A reader must select payload
layouts by the header format version.
