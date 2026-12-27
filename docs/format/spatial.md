# Coordinate frames, rotations and quantization

Scope: format `0x18C2D`, with static evidence from Linux client 2.61.0.42 and observations from server replays 2.61.0.42 and 2.61.0.44. Evidence wording follows the [legend](README.md#evidence-legend). A quantization step is wire resolution, not simulation accuracy.

## World frame

- **Confirmed axes:** positions are `(x, y, z)` with `+y` up. The direction codec puts the elevation sine in `y`, the ground position codec encodes `y` separately from the horizontal pair, and quaternion conversion uses `+y` as the heading axis. Aircraft climb angles and downward projectile acceleration corroborate this frame.
- **Supported units:** metres and metres per second. Observed displacement divided by packet-clock seconds is consistent with the velocity fields. This establishes length per second, not an independent metre standard.
- **Heading:** the engine yaw of a direction is `−atan2(z, x)`, so positive heading turns `+x` toward `−z`. Aircraft and moving ground-vehicle observations corroborate the convention.
- **Physical handedness unresolved:** observed transforms have positive determinant, and the static quaternion writer requires orthogonal axes with positive determinant. This does not identify whether vehicle `+z` is physically left or right, or establish geographic north.
- **Packed ground height datum (supported):** ground packed height is relative to a level-scoped float not carried by the message. Within a recording it is constant. The absolute heights of `0xF030` respawns and `0xF0C2` victims, compared with packed states of the same unit, give one value per recording, within 1 cm in 48 and 3 cm in 4 of the 52 recordings of the extended sample that have such pairs. Observed values include −12, 0, 7, 35 and 200 m. Creation transforms are no substitute, because they often hold a placeholder. A recording without such messages does not reveal the datum. See [vehicles](vehicles.md#position-view-and-ship-timing-limits).

## Rotations

**Confirmed quaternions:** components are `(x, y, z, w)`. Hamilton products rotate body vectors into world vectors. The matrix columns are the body axes:

```text
col0 = (1−2(y²+z²), 2(xy+zw), 2(xz−yw))
col1 = (2(xy−zw), 1−2(x²+z²), 2(yz+xw))
col2 = (2(xz+yw), 2(yz−xw), 1−2(x²+y²))
```

**Confirmed Euler convention:** heading about `+y`, attitude about `+z`, bank about `+x`, with `q = q_y(heading) · q_z(attitude) · q_x(bank)`. With `sᵢ` and `cᵢ` the sines and cosines of half of `(heading, attitude, bank)`, the components are:

```text
x = s₁s₂c₃ + c₁c₂s₃   y = s₁c₂c₃ + c₁s₂s₃
z = c₁s₂c₃ − s₁c₂s₃   w = c₁c₂c₃ − s₁s₂s₃
```

The native inverse uses a singularity test on `xy + zw` against ±0.49999. The Euler composition is shared but the **wire order differs by carrier**:

| Carrier | Wire order and scale | Evidence |
|---|---|---|
| Type 2 packed orientation (u32) | Bank: bits 0–9 × π/1023, sign bit 29. Heading: bits 19–28 × π/1023, sign bit 31. Attitude: bits 10–18 × (π/2)/511, sign bit 30. | Confirmed. Agrees with quaternion samples and aircraft motion. |
| ECS `ShellVisualExplosion.orientation` | Same as Type 2. The field holds packed bits. | Confirmed by the writer and observed projectile rotations. |
| HitData victim/offender orientation (`0xF0C2`, `0xF0BC`) | Heading: bits 0–9 × π/1023, sign bit 29. Attitude: bits 19–28 × π/1023, sign bit 31. Bank: bits 10–18 × (π/2)/511, sign bit 30. Writer clamps to ±π, ±π, ±π/2 respectively. | Static codec and replay agreement for `0xF0C2`. |
| `0xF074` standard rotation (3 × i16) | Heading × π/32767, attitude × (π/2)/32767, bank × π/32767. Native scale constants are binary64 and the resulting quaternion is renormalized. | Confirmed. Axes align with observed motion. |
| `0xF074` G layout | Quaternion `(x, y, z, w)`. | Static reader and replay samples. |
| `0xF11A` orientation (3 × f32) | Bank, heading, attitude, in radians. | Confirmed by native conversion and ECS creation quaternions. |

`0xF093`, `0xF030` and the physics poses carried by `0xF0F7`, `0xF0F8` and the `0xF074` pose block also store `(x, y, z, w)`. Type-2 angles corroborate `0xF093` and the axes of UnitStorage `tm`.

## Body axes and angular velocity

- **Confirmed body axes:** `+x` forward, `+y` up, `+z = +x × +y` for aircraft, ground vehicles, ships and air-launched projectiles. For example, the native `0xD08E` consumer uses travel direction for the first column and constructs `col2 = (−nz, 0, nx)/√(nx² + nz²)`, `col1 = col2 × col0`. Observed forward motion supports the axes. Reversing, aircraft attitude and projectile motion mean velocity is not a substitute for orientation.
- **Supported `0xF0F7` `omega`:** body-frame angular velocity, right-hand positive. The native integration postmultiplies the orientation by the incremental body rotation. Observed interactive-object samples agree at 24 Hz. `EventProjectilePhysState` uses the same structure, but the same convention is a hypothesis for the sampled ECS projectiles. `0xF0F8` carries no angular velocity.
- **Supported `0xF11A` angular velocity:** i16 × 15/32767 rad/s. Consecutive rocket and bomb samples support a body-frame convention with the opposite sign: `q₂ ≈ q₁ · exp(−ω·Δt/2)`, with `ω` represented as a pure vector quaternion. The native consumer of the angular velocity is not established.

- **Supported ground `angular_raw` (3 × i8 in `0xF074`):** body-frame angular velocity about x, y and z, right-hand rule, about π/127 rad/s per code. Compared with the rotation between consecutive samples of the extended sample, the correlations are 0.92, 0.98 and 0.94 and the fitted full scales 3.52, 3.27 and 3.47 rad/s. Truncation of the codes biases the scale upwards.

## Local frames and relative angles

| Field | Frame and evidence |
|---|---|
| `0xF15F` `pos`, `dir` | World coordinates, confirmed against local values and observed unit poses. |
| `0xF15F` `lPos`, `lDir` | Confirmed victim body coordinates: `lDir = Rᵀ·dir`, `lPos = Rᵀ·(pos − unit position)` for body-to-world rotation `R`. |
| `0xF15F` turret pair | Angles in degrees relative to the turret's mount: yaw in the heading sense, then elevation. Confirmed for the first turret of tanks, whose mount is the hull. These are the same angles sampled by the current (i8) `0xF074` turret codec, not the offender's bearing. See [vehicles](vehicles.md#groundship-mechanical-state-and-turret-slots). |
| `0xF0E9` position, direction, normal | Victim-local. Position uses signed words with a unit-type scale. |
| HitData victim/offender position | World. Agrees with observed unit sync. |
| Reflection explosion patches | Unit-local, rotated by the unit's 3×3 matrix on receive (static evidence). |
| `0xF0CC` rotation and direction | Not the recipient body frame. Supported: the camera of the controlling client with `+z` forward, and the client's aim, both in world axes. See [vehicles](vehicles.md#position-view-and-ship-timing-limits). |

## Quantization

| Codec | Range and formula | Step |
|---|---|---|
| Type-2 and HitData orientations | Sign/magnitude angles as above. | 0.00307 rad (0.176°) |
| Type-2 velocity | Magnitudes `x = bits 9–17 / 511`, `y = bits 0–8 / 511`, `z = √max(0, 1 − x² − y²)`. Set bits 31, 30 and 29 negate x, y and z respectively. Multiply by bits 18–28 × 500/2047. A zero word gives zero. No renormalization. | 0.244 m/s; direction 1/511, with coarse z near zero |
| `0xF074` angles | Signed words as above. | 9.59e-5 rad heading/bank, 4.79e-5 rad attitude |
| `0xF074` velocity | i16 × 100/32767 in binary64. The native reader clamps −32768 to −100. | 0.00305 m/s |
| `0xF074` packed position | x, z: 22 bits, `n × 2/(2²²−1) − 1` clamped, × 36,000; y: 20 bits × 8000/1048575 − 100 + datum. | 0.0172 m (x, z); 0.0076 m (y) |
| `0xF11A` packed position | x, z: 22 bits, y: 20 bits; each `n × 2/(2ᵇ−1) − 1` clamped, × 15,000, where `b` is that axis's bit width. | 0.0072 m (x, z); 0.0286 m (y) |
| `0xF11A` velocity, angular velocity | i16 / 32767 × 2000, × 15 respectively. | 0.061 m/s; 4.58e-4 rad/s |
| `0xF11A` operated-aim origin, velocity, angular velocity | Static, unobserved: i8 × range / 127 in binary64. Ranges: owner-local origin 10 m, optional velocity 200 m/s, optional angular velocity 12°/s (the binary32 constant with bits `0x3E567750`, in rad/s). Direction uses the 24-bit codec. | 0.0787 m; 1.57 m/s; 1.65e-3 rad/s |
| ECS transform rotation | Three 20-bit chunks, each with a 19-bit magnitude × (1/√2)/2¹⁹. The fourth component is reconstructed. | 1.35e-6 per component |
| 24-bit direction | Little-endian. Azimuth `a = bits 0–10 × π/2047` (negate when bit 23 is **clear**). Elevation `b = bits 11–21 × π/4094` (negate when bit 22 is **set**). Vector is `(cos a cos b, sin b, sin a cos b)`. The azimuth sign is not the heading convention `−atan2(z,x)`. | 0.088° / 0.044° |
| `0xF0E9` local position | i16 × range / 32767. Range in metres by UnitStorage unit type: 0 aircraft 300, 1 balloon 60, 3 tank/rail 50, 5 ship 350, 8 fortification 150, base and other resolved ground types (including 4 light vehicle) 20. An unresolved recipient does not imply 20. | 0.6–10.7 mm |
| RiDestr local position, impulse | `QuantizedPos<8,8,8>` × 8/127, × 256/127 respectively. | 0.063; 2.02 |
| f32 world position | Binary32. | About 3.9 mm at 60 km |

The codec scales follow static reader evidence, corroborated where observed. Observed position/velocity agreement is generally coarser than the quantization steps. For ship states in particular, displacement direction agrees more closely than speed, because ships move in whole steps of 1/24 s ([vehicles](vehicles.md#position-view-and-ship-timing-limits)). No uniform correction or rotated frame is established.

## Cross-carrier identities

- Both `0xF074` G pose-block poses agree with the state position and rotation in observed low-speed samples. Their separate roles for moving units are unresolved.
- Static producers distinguish the two velocity-like projectile creation vectors: `vector_30` is projectile world velocity and `vector_54` is the launching unit's world velocity. Replay movement and owner motion corroborate the distinction. See [launch and creation](weapons.md#launch-and-projectile-creation).

## Unresolved

Physical handedness and north, a source of the level height datum that every recording has, the meanings of the two `0xF074` poses for moving units, and frames of `0xF0AB` and `0xF144` directions, `0xF13E`, `0xF0E6`, `0xF04D` vectors 3 and 5, attachable `tm`/`traceTm` and guidance vectors other than established seeker and SNS fields and the first two target vectors in `0xF11A`. The turret frames in `0xF052`/`0xF070`, `0xF026`/`0xF027` and the extra `0xF074` slot angle are unresolved even where scales are known. See [projectile sync](weapons.md#projectile-movement-0xf11a) for the unobserved spin-phase branch.
