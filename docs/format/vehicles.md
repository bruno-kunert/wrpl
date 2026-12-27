# Vehicle state and controls

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Evidence wording follows the [legend](README.md#evidence-legend). The carriers describe replicated model state. None is established as an unmodified player-input event.

## Carriers and applicability

| Carrier | Content and applicability |
|---|---|
| ECS `UnitStorage` | Construction properties, initial transform, optional flight vector and layout-specific controls. Field 20 gates the extended descriptor. Field 3 selects flight for 0/9/10, ground for other codes ≤14 except 7, and neither for 7 or >14. Observed types include 0 aircraft, 1 balloon, 3 tank/rail, 4 light vehicle, 5 ship and 8 fortification. The ground layout does not imply a tank or a control snapshot. |
| `0xF02D` family | Sparse native variables, not complete snapshots. Category 0 has base and aircraft variables, category 1 base and ground-model variables. Known persistent field IDs and ECS type can constrain the subclass. Field 137 is a cooldown list for type 3 and `isGrounded` for type 5. Absence, default and false are distinct. See [MPI](mpi.md). |
| Type 2 | Aircraft motion, flight-model controls and weapon state. Carries the unit-table index without a generation. Omitting a body is not a reset. Native apply requires a resolved aircraft/model and a separate eligibility guard. The leading fuel-subsystem word is not a timestamp and its exact role and scale remain open. The [weapon and countermeasure layouts](aircraft.md) are known but some slot and counter roles are unresolved. |
| `0x5802/F074` | Ground/ship motion, optional vehicle-model blocks and slot state. Uses the same unit-table index namespace. State can be inline, full or a delta on an earlier state. Motion need not be present. The G layout carries a different pose and velocity representation, not a universal ship identifier. Delta bases can cross ordinary part boundaries, but a seek snapshot does not imply a base. |

See [identity](identity.md) for reference namespaces, [time](time.md) for clocks and delta sequences, and [spatial frames](spatial.md) for positions, velocities and quaternions. Owner-player slot, the owning player's current-unit bit and ability to drive are distinct concepts.

### Status and version

- **Supported status:** UnitStorage field 2 carries the low byte of `unitState` when requested by the native gather, otherwise zero. Base reflection field 22 carries the full u16. Aircraft and ground death paths set 2. The scoreboard tests `> 1` for qualifying player/unit combinations with other flags. Native code also handles 1, 3 and 4. No full enum is established. Storage `isDead` (27) is a creation property and a clear bit is not an alive test.
- **Supported version carriers:** UnitStorage field 4 (`version`) and `0xF04F` field 2 carry the unit version. Other carriers include `0xF030`, `0xF061`, `0xF052`/`0xF070`, projectile `owner_version` and `SpawnBullet` `unit_version` ([weapons](weapons.md#identifier-namespaces)). `0xF074` writes a full byte and the native apply passes it unmasked to a model-specific comparison. Parsing precedes the application guard. Exact equality is not established for all `0xF074` subclasses.
- **Per-consumer gates:** `0xF09A` native apply requires an existing model and full-byte equality. Compact health in `0xF0CB`/`0xF156` checks `(local ^ wire) & 0xF0 == 0`. This does not describe the separate `0xF156` notice. The ship events carry a version byte, but their comparison mask is unknown. A low-nibble change does not establish a meaning for either nibble. A version is not `unitState` or an ECS generation.
- **Flags:** Storage field 1 and reflection field 20 read the same native flags. Reflection transmits the full word but the native reader applies only mask `0x3ECDC2CE`. Bit `0x10000` is stealth and matches the presence of a nonnegative `stealthRadius` in Storage. Bits `0x200` (`isImmortal`) and `0x40000` (`targetableByAi`) have native bindings. `0x10` gates several model operations but has no established semantic name. `lowRateUnitFlags` (21) is a separate word. Ship subclass `isGrounded`, `isSeparatedEnginesControl`, `speedBoosterActivated` and `isAbovePeriscopeDepth` are native field names, not interpretations derived from motion.

## Aircraft controls and RPM

**Supported: landing gear control in UnitStorage.** Flight field 33 is 13 signed channels in `CONTROL_NAMES` order. The writer clamps to ±1, multiplies by 127 and truncates. It emits all zero without a flight model or with flag `0x10`. Zero does not establish centered inputs. The `gears` getter supplies an unsigned gear-control fraction, not a per-wheel position or weight-on-wheels indication. `0xF030` `in_air` is an independent spawn/setup bit. No Type-2 nibble is established as gear travel or ground contact.

**Supported: Type-2 control block.** Seven bytes after alignment. For centered channels the writer uses `clamp(trunc(x × 7.1), −7, 7) + 8`. The reader uses `(code − 8)/7`, so code 0 decodes to −8/7 although the writer does not emit it. Other named channels are fractions, written as `clamp(trunc(x × 15.1), 0, 15)` and read as `code/15`. Byte and nibble offsets are zero-based:

| Channel | Byte / nibble | Kind |
|---|---|---|
| Elevator | 0 low | Centered |
| Ailerons | 1 high | Centered |
| Rudder | 1 low | Centered |
| Flaps | 0 high | Fraction |
| Airbrake | 2 low | Fraction |
| Cockpit door | 2 high | Fraction |
| Bay door | 3 low | Fraction |
| Sweep | 5 high | Fraction |
| Engine power control | 5 low | Fraction |
| VTOL control | 6 low | Fraction |
| Thrust-reverse control | 6 high | Fraction |

Engine power control is derived from engine-control slots, saturates at 1 on wire and is not shaft RPM, thrust or a complete throttle measurement. The last two fractions use the applicable engine-control slots divided by the model's total engine-control count. The native receiver assigns VTOL to eligible slots and reverse to all reverse slots. These are not nozzle angles or measured thrust. Byte 3 high and byte 4 remain raw. The producer's association of byte 4 high with a `p_hook` entry does not establish a hook-position value, and the reader's destination differs. Radiators use different getters. Construction and later Type-2 control values can disagree and are not interchangeable.

**Confirmed: absolute aircraft RPM `0xD047`.** The writer walks engines in model order, truncates angular speed, multiplies by 9.54929638 to convert rad/s to rev/min, and truncates to a wire u16. Missing engines give zero. Native substitution can yield 2000. Neither value alone proves engine condition. The observed engine count agrees with nearby Type-2 bodies, not the values of Type-2 engine fields. The latter have different scales: optional i16 × `1.1/32767`, optional i8 × `1/127`, final unsigned bytes × `1/255`. Their meanings, including whether any is a normalized rotation measure, remain open. See [MPI](mpi.md).

## Ground/ship mechanical state and turret slots

- **Confirmed coarse turret angles:** Z enables optional i8 samples in the common-state per-slot block. They are yaw (heading sense) then elevation, scaled by `180/127` degrees and truncated towards zero, and give where the turret points. For slot 0 of tanks they are relative to the hull. Other slots are relative to their own mount, which can be another turret and is not named. This pair shares its meaning with `0xF15F` `turretPos`. Observed comparisons corroborate the frame and angle order.
- **Confirmed commanded angles:** the preceding i16 pair scales by `180/32767` degrees, and the writer wraps the angles modulo 360°. It is where the turret is being driven to, not a finer value of the current pair. The sender keeps it within 0.5 s of travel of the current angles (static analysis of 2.63.0.9), and the receiver assigns it or smooths toward it. In the extended sample, bullets of tanks leave within a median 1.1° of the current pair. Where the two pairs differ by more than 5°, the current one is closer to the bullet in 62 of 63 shots. The minimum signed codes decode to the negative endpoint. The optional extra i16 scales by `π/32767`. Its axis and role are unknown. These slots are distinct from guidance locks.
- **Supported V drivetrain motion:** first two signed bytes × `16/127`, next two × `1/127`, then one flag. The first pair comes from a type-3 model-specific getter. Examined ship and light-vehicle overrides write zero. Without V the native reader can use velocity projected along body forward for the second model channel. The mean of the first pair is close to forward speed in observations, but the two values can differ. This supports two longitudinal speed-like channels, not a gear number, a proven left/right ordering, or steering input. The three angular scalars before V are a [body-frame angular velocity](spatial.md#body-axes-and-angular-velocity). The two normalized signed V channels and the unsigned scalar after V have known scales but no established axis, transmission, steering or suspension assignment.
- **Confirmed X ship association:** observed X blocks all address type-5 units, and the native reader also gates action on a model setting. It normalizes several bytes and handles a model-capped list. Individual channel meanings are unresolved. **Supported Y layout only:** seven-bit flag group and two sign-magnitude angles (limits π/2 and π, respectively). Y is unobserved in the sampled recordings. No suspension, steering or transmission meanings are established for these fields.

## Position, view and ship timing limits

- **Packed height:** native encoder and decoder use the same level-scoped datum. The packed writer branch is available only strictly between `datum − 100` and `datum + 7900`, with additional conditions. Wire height is `q20 × 8000/1048575 − 100 + datum`. The wire message lacks the datum, so a reader can only report datum-relative height from it. The datum is constant within a recording and follows from [messages with absolute heights](spatial.md#world-frame) where they exist. Neither a zero default nor a rule for other recordings is established.
- **`0xF0CC` (supported):** the camera of the client that controls the unit, sent to the server and passed on. Field 1 is the camera's orientation with `+z` forward, not the hull. Field 2 is its offset from the unit in world axes, not an absolute position. In the attached case the native consumer subtracts recipient translation and adds reference translation, without a rotation into the reference entity's body frame. Field 3 is the client's aim, near the camera's direction in sights and a median 11.4° from it in the extended sample. Fields 4 and 5 are a camera index and the zoom (static). See [MPI](mpi.md).
- **Ship velocity:** horizontal direction agrees much more closely with position changes than speed. Observed displacement speed divided by mean wire speed has a median near 1 but a 90th percentile near 2 using either packet time or embedded `0xF074` mission seconds. Ships move in simulation steps of 1/24 s, while the clock has whole milliseconds, so an interval of 41 ms can hold one or two steps. In the extended sample this explains ratios of 1.016 and 2.03 (supported). No fixed scale correction or rotated frame is established. The G-layout tick is not a timestamp for standard ship states.
