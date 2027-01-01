//! Aircraft cockpit instrument bank (`0x5803 / 0xD04A`, [`ReplayFloatBank`]).
//!
//! Available **only in client recordings** (absent from server recordings),
//! `0xD04A` is emitted at ~4 Hz for the **recording player's** active aircraft
//! when it has a cockpit object — never for other aircraft in the battle,
//! ground vehicles, or cockpit-less vehicles (such as micro-drones). Each
//! packet carries sparse `(index, value)` entries from the client's cockpit
//! indicator bank.
//!
//! - **Cockpit-dependent channels:** available channels depend on the active
//!   aircraft's cockpit instrumentation. Analog-cockpit aircraft emit flight,
//!   engine, fuel, and control gauges; glass-cockpit aircraft may omit analog
//!   flight instruments (such as airspeed, altitude, Mach, horizon, compass,
//!   fuel, G-load, or AoA) and emit mainly controls, throttle, RPM, gear,
//!   airbrake, and canopy channels.
//! - **Zero-suppression and absence uncertainty (missing ≠ zero):** the
//!   recorder iterates only gauges mounted on the active cockpit and skips any
//!   gauge whose `|value| <= 1e-5`, while replay playback zeroes all slots
//!   before applying each packet. Consequently, an absent channel in a single
//!   snapshot — or one that never appears anywhere in a recording — remains
//!   **ambiguous** between unmounted on that cockpit and within
//!   `|value| <= 1e-5`. Missing channels must not be interpreted as zero.
//! - **Distinct from movement data:** recorded cockpit instruments (IAS,
//!   cockpit-calibrated altimeter, smoothed horizon, etc.) must remain distinct
//!   from derived vehicle movement (`crate::aircraft`, `crate::ground_sync`).
//!
//! Only independently documented numeric channel IDs with confirmed static and
//! replay evidence are named in [`FloatChannel`] and [`channel`]. Unconfirmed or
//! out-of-range wire indices remain preserved verbatim in [`ReplayFloatEntry`].

use crate::bits::{BitBlock, BitReader};
use crate::error::Result;

use super::{bad, eof, read_aligned_stream};

/// Confirmed primary numeric channel IDs in [`ReplayFloatBank`] (`0xD04A`).
///
/// Indices are verified across `0x18C2D` and `0x18C37` client recordings.
/// Several physical quantities have multi-gauge alias indices (for example
/// `0..=11` for indicated airspeed, `52/54/56` for horizon roll, `53/55/57`
/// for horizon pitch, `64..=68` for compass heading, and `+engine` offsets for
/// engines `0..6`).
pub mod channel {
    /// Indicated airspeed in m/s (`0..=11`). Recorded cockpit instrument value,
    /// distinct from world-frame ground speed.
    pub const INDICATED_AIRSPEED: u16 = 0;
    /// Rudder pedal control input (`[-1, 1]`, aliases `13..=22`).
    pub const RUDDER_PEDAL: u16 = 13;
    /// Elevator stick control input (`[-1, 1]`, aliases `23..=30`).
    pub const ELEVATOR_STICK: u16 = 23;
    /// Aileron stick control input (`[-1, 1]`, aliases `31..=38`).
    pub const AILERON_STICK: u16 = 31;
    /// Vertical speed (climb rate) in m/s.
    pub const VERTICAL_SPEED: u16 = 39;
    /// Altimeter mod 10,000 in **cockpit-calibrated units** (`1.0 * m` on
    /// observed metric cockpits; `~3.28 * m` feet on observed imperial
    /// cockpits, offset by an unrecorded map datum). Alias: `43`.
    pub const ALTIMETER_MOD_10K: u16 = 40;
    /// Altimeter mod 1,000 in cockpit-calibrated units. Alias: `44`.
    pub const ALTIMETER_MOD_1K: u16 = 41;
    /// Unwrapped altimeter reading in **cockpit-calibrated units** (meters or
    /// feet per cockpit, offset by an unrecorded map datum; do not equate with
    /// confirmed MSL altitude or world Y elevation). Alias: `45`.
    pub const ALTIMETER: u16 = 42;
    /// Radio altimeter reading in cockpit-calibrated units (meters or feet per
    /// cockpit).
    pub const RADIO_ALTIMETER: u16 = 46;
    /// Artificial-horizon roll in degrees `[-180, 180]` (smoothed, negated
    /// sign relative to aircraft bank). Aliases: `54`, `56`.
    pub const HORIZON_ROLL: u16 = 52;
    /// Artificial-horizon pitch in degrees `[-90, 90]` (smoothed, negated
    /// sign: negative when nose is up). Aliases: `55`, `57`.
    pub const HORIZON_PITCH: u16 = 53;
    /// Slip-ball / lateral-acceleration indicator in degrees, clamped `[-8, 8]`.
    /// Aliases: `59`, `60`.
    pub const SLIP_INDICATOR: u16 = 58;
    /// Turn indicator: smoothed negated body yaw rate in rad/s. Aliases: `62`, `63`.
    pub const TURN_RATE: u16 = 61;
    /// Compass heading in degrees `[0, 360)` (`atan2(forward.x, forward.z)`).
    /// Aliases: `65..=68`.
    pub const COMPASS_HEADING: u16 = 64;
    /// Recorder host local wall-clock hour (NOT replay time). Alias: `70`.
    pub const HOST_CLOCK_HOUR: u16 = 69;
    /// Recorder host local wall-clock minute (NOT replay time). Alias: `72`.
    pub const HOST_CLOCK_MINUTE: u16 = 71;
    /// Recorder host local wall-clock second (NOT replay time). Alias: `74`.
    pub const HOST_CLOCK_SECOND: u16 = 73;
    /// Engine 0 RPM (`81..=86` for engines `0..6`).
    pub const ENGINE_RPM_0: u16 = 81;
    /// Engine 0 oil temperature in °C (`135..=140` for engines `0..6`).
    pub const ENGINE_OIL_TEMP_C_0: u16 = 135;
    /// Engine 0 coolant temperature in °C on piston aircraft, or exhaust /
    /// jet-pipe temperature in °C on jet aircraft (`141..=146` for engines `0..6`).
    pub const ENGINE_COOLANT_OR_EXHAUST_TEMP_C_0: u16 = 141;
    /// Remaining total fuel mass in kg. Alias: `196`.
    pub const FUEL_MASS_KG: u16 = 195;
    /// Engine 0 fuel flow in kg/min (`204..=209` for engines `0..6`).
    pub const ENGINE_FUEL_FLOW_KG_PER_MIN_0: u16 = 204;
    /// Airbrake lever `[0, 1]`.
    pub const AIRBRAKE_LEVER: u16 = 223;
    /// Airbrake deployment indicator `[0, 1]`.
    pub const AIRBRAKE_INDICATOR: u16 = 224;
    /// Landing gear position `[0, 1]` (aliases `226`, `227`).
    pub const LANDING_GEAR: u16 = 225;
    /// Flaps position `[0, 1]` (aliases `232`, `233`).
    pub const FLAPS: u16 = 231;
    /// Variable wing-sweep lever (alias `238`).
    pub const WING_SWEEP_LEVER: u16 = 237;
    /// Elevator trim setting (indicator alias `378`).
    pub const ELEVATOR_TRIM: u16 = 239;
    /// Engine 0 throttle (`240..=245` for engines `0..6`; `0.0..=1.0` normal,
    /// `> 1.0` up to `1.1` = WEP / afterburner).
    pub const ENGINE_THROTTLE_0: u16 = 240;
    /// Weapon slot 0 remaining ammo counter (`330..=345` for slots `0..16`;
    /// `-1.0` indicates an unused slot).
    pub const WEAPON_AMMO_COUNTER_0: u16 = 330;
    /// Variable wing-sweep position indicator `[0, 1]` (aliases `366..=368`).
    pub const WING_SWEEP_INDICATOR: u16 = 365;
    /// Flaps deployment indicator `[0, 1]` (aliases `370`, `371`).
    pub const FLAPS_INDICATOR: u16 = 369;
    /// Elevator trim indicator.
    pub const ELEVATOR_TRIM_INDICATOR: u16 = 378;
    /// Mach number (dimensionless). Alias: `457`.
    pub const MACH: u16 = 453;
    /// Normal load factor in g.
    pub const NORMAL_LOAD_FACTOR_G: u16 = 482;
    /// Running minimum normal load factor in g.
    pub const NORMAL_LOAD_FACTOR_MIN_G: u16 = 483;
    /// Running maximum normal load factor in g.
    pub const NORMAL_LOAD_FACTOR_MAX_G: u16 = 484;
    /// Angle of attack in degrees.
    pub const ANGLE_OF_ATTACK_DEG: u16 = 485;
    /// Cockpit canopy opening `[0, 1]` (`490..=505`).
    pub const CANOPY_0: u16 = 490;
}

/// Independently named classification of confirmed [`ReplayFloatBank`] (`0xD04A`)
/// channels.
///
/// Only channels with both static and real-replay confirmation are classified
/// here. Unconfirmed or unknown wire indices return `None` from
/// [`Self::from_index`] and remain accessible verbatim through
/// [`ReplayFloatEntry::index`] and [`ReplayFloatEntry::value`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum FloatChannel {
    /// Indicated airspeed in m/s (`0..=11`).
    IndicatedAirspeed,
    /// Rudder pedal input `[-1, 1]` (`13..=22`).
    RudderPedal,
    /// Elevator stick input `[-1, 1]` (`23..=30`).
    ElevatorStick,
    /// Aileron stick input `[-1, 1]` (`31..=38`).
    AileronStick,
    /// Vertical speed (climb rate) in m/s (`39`).
    VerticalSpeed,
    /// Altimeter mod 10,000 in cockpit-calibrated units (`40`, `43`).
    AltimeterMod10k,
    /// Altimeter mod 1,000 in cockpit-calibrated units (`41`, `44`).
    AltimeterMod1k,
    /// Unwrapped altimeter reading in cockpit-calibrated units (`42`, `45`).
    Altimeter,
    /// Radio altimeter reading in cockpit-calibrated units (`46`).
    RadioAltimeter,
    /// Artificial-horizon roll in degrees `[-180, 180]`, smoothed, negated (`52`, `54`, `56`).
    HorizonRoll,
    /// Artificial-horizon pitch in degrees `[-90, 90]`, smoothed, negated (`53`, `55`, `57`).
    HorizonPitch,
    /// Slip-ball indicator in degrees clamped `[-8, 8]` (`58..=60`).
    SlipIndicator,
    /// Turn indicator: smoothed negated body yaw rate in rad/s (`61..=63`).
    TurnRate,
    /// Compass heading in degrees `[0, 360)` (`64..=68`).
    CompassHeading,
    /// Recorder host wall-clock hour, NOT replay time (`69`, `70`).
    HostClockHour,
    /// Recorder host wall-clock minute, NOT replay time (`71`, `72`).
    HostClockMinute,
    /// Recorder host wall-clock second, NOT replay time (`73`, `74`).
    HostClockSecond,
    /// Engine `0..6` RPM (`81..=86`).
    EngineRpm(u8),
    /// Engine `0..6` oil temperature in °C (`135..=140`).
    EngineOilTemperatureC(u8),
    /// Engine `0..6` coolant °C (piston) or exhaust/jet-pipe °C (jet) (`141..=146`).
    EngineCoolantOrExhaustTemperatureC(u8),
    /// Remaining total fuel mass in kg (`195`, `196`).
    FuelMassKg,
    /// Engine `0..6` fuel consumption in kg/min (`204..=209`).
    EngineFuelFlowKgPerMin(u8),
    /// Airbrake lever or deployment indicator `[0, 1]` (`223`, `224`).
    Airbrake,
    /// Landing gear position `[0, 1]` (`225..=227`).
    LandingGear,
    /// Flaps position or indicator `[0, 1]` (`231..=233`, `369..=371`).
    Flaps,
    /// Variable wing-sweep lever or indicator `[0, 1]` (`237`, `238`, `365..=368`).
    WingSweep,
    /// Elevator trim setting or indicator (`239`, `378`).
    ElevatorTrim,
    /// Engine `0..6` throttle `[0, 1.1]`, `> 1.0` = WEP/afterburner (`240..=245`).
    EngineThrottle(u8),
    /// Weapon slot `0..16` remaining ammo counter (`330..=345`; `-1.0` unused).
    WeaponAmmoCounter(u8),
    /// Mach number (`453`, `457`).
    Mach,
    /// Normal load factor in g (`482`).
    NormalLoadFactorG,
    /// Running minimum normal load factor in g (`483`).
    NormalLoadFactorMinG,
    /// Running maximum normal load factor in g (`484`).
    NormalLoadFactorMaxG,
    /// Angle of attack in degrees (`485`).
    AngleOfAttackDeg,
    /// Cockpit canopy opening `[0, 1]` (`490..=505`).
    Canopy,
}

impl FloatChannel {
    /// Classifies a wire channel index if its semantics are confirmed, or
    /// returns `None` for unconfirmed or unknown indices.
    pub const fn from_index(index: u16) -> Option<Self> {
        Some(match index {
            0..=11 => Self::IndicatedAirspeed,
            13..=22 => Self::RudderPedal,
            23..=30 => Self::ElevatorStick,
            31..=38 => Self::AileronStick,
            39 => Self::VerticalSpeed,
            40 | 43 => Self::AltimeterMod10k,
            41 | 44 => Self::AltimeterMod1k,
            42 | 45 => Self::Altimeter,
            46 => Self::RadioAltimeter,
            52 | 54 | 56 => Self::HorizonRoll,
            53 | 55 | 57 => Self::HorizonPitch,
            58..=60 => Self::SlipIndicator,
            61..=63 => Self::TurnRate,
            64..=68 => Self::CompassHeading,
            69 | 70 => Self::HostClockHour,
            71 | 72 => Self::HostClockMinute,
            73 | 74 => Self::HostClockSecond,
            81..=86 => Self::EngineRpm((index - 81) as u8),
            135..=140 => Self::EngineOilTemperatureC((index - 135) as u8),
            141..=146 => Self::EngineCoolantOrExhaustTemperatureC((index - 141) as u8),
            195 | 196 => Self::FuelMassKg,
            204..=209 => Self::EngineFuelFlowKgPerMin((index - 204) as u8),
            223 | 224 => Self::Airbrake,
            225..=227 => Self::LandingGear,
            231..=233 | 369..=371 => Self::Flaps,
            237 | 238 | 365..=368 => Self::WingSweep,
            239 | 378 => Self::ElevatorTrim,
            240..=245 => Self::EngineThrottle((index - 240) as u8),
            330..=345 => Self::WeaponAmmoCounter((index - 330) as u8),
            453 | 457 => Self::Mach,
            482 => Self::NormalLoadFactorG,
            483 => Self::NormalLoadFactorMinG,
            484 => Self::NormalLoadFactorMaxG,
            485 => Self::AngleOfAttackDeg,
            490..=505 => Self::Canopy,
            _ => return None,
        })
    }
}

/// One `(index, value)` entry inside [`ReplayFloatBank`] (`0xD04A`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReplayFloatEntry {
    /// Slot index in the replay float bank. Out-of-range or unconfirmed wire
    /// indices are preserved raw.
    pub index: u16,
    /// Raw IEEE-754 f32 value.
    pub value: f32,
}

impl ReplayFloatEntry {
    /// Confirmed semantic channel for [`Self::index`], or `None` if unconfirmed
    /// or unknown.
    pub const fn channel(self) -> Option<FloatChannel> {
        FloatChannel::from_index(self.index)
    }
}

/// Sparse snapshot of indexed float values on [`REPLAY_OBJECT`](super::REPLAY_OBJECT)
/// (`0xD04A`).
///
/// The inner stream holds a `u16` LE entry count followed by `count` pairs of
/// `(u16 LE index, f32 LE value)`. The client zeroes its bank before applying
/// each packet, clamps its read loop at 522 entries, and ignores indices
/// `>= 522`; the parser validates exact stream extent without imposing a fixed
/// bank-size ceiling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplayFloatBank<'a> {
    entries: BitBlock<'a>,
    count: u16,
}

impl<'a> ReplayFloatBank<'a> {
    /// Checks the bit-stream framing and exact `(u16, f32)` entry extent
    /// without allocating.
    pub fn decode(body: &'a [u8]) -> Result<Self> {
        let (stream, _) = read_aligned_stream(BitReader::new(body))?;
        let mut r = stream.reader();
        let count = r.u16_le().map_err(eof)?;
        let expected = u64::from(count) * 48;
        if r.remaining() != expected {
            return Err(bad("replay float bank count disagrees with stream length"));
        }
        let entries = BitBlock::skip(&mut r, expected).map_err(eof)?;
        Ok(Self { entries, count })
    }

    /// Number of entries in wire order.
    pub fn len(&self) -> usize {
        usize::from(self.count)
    }

    /// Whether the snapshot carries zero entries.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Iterates `(index, value)` entries in wire order without allocating.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = ReplayFloatEntry> + 'a {
        let mut r = self.entries.reader();
        (0..usize::from(self.count)).map(move |_| ReplayFloatEntry {
            index: r.u16_le().expect("validated float bank range"),
            value: r.f32_le().expect("validated float bank range"),
        })
    }

    /// Returns the first value recorded for `index` in this snapshot, or `None`
    /// if absent.
    ///
    /// An absent channel means either that the gauge is not mounted on the
    /// active aircraft cockpit or that its magnitude is `<= 1e-5` at this
    /// sample.
    pub fn get(&self, index: u16) -> Option<f32> {
        self.entries()
            .find(|entry| entry.index == index)
            .map(|entry| entry.value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_bank(pairs: &[(u16, f32)]) -> Vec<u8> {
        let mut inner = Vec::with_capacity(2 + pairs.len() * 6);
        inner.extend_from_slice(&(pairs.len() as u16).to_le_bytes());
        for &(idx, val) in pairs {
            inner.extend_from_slice(&idx.to_le_bytes());
            inner.extend_from_slice(&val.to_le_bytes());
        }
        let bit_len = (inner.len() * 8) as u32;
        let mut out = Vec::new();
        let mut v = bit_len;
        while v >= 0x80 {
            out.push((v as u8) | 0x80);
            v >>= 7;
        }
        out.push(v as u8);
        out.extend_from_slice(&inner);
        out
    }

    #[test]
    fn confirmed_channel_classification_and_unknown_indices() {
        assert_eq!(
            FloatChannel::from_index(channel::INDICATED_AIRSPEED),
            Some(FloatChannel::IndicatedAirspeed)
        );
        assert_eq!(
            FloatChannel::from_index(channel::VERTICAL_SPEED),
            Some(FloatChannel::VerticalSpeed)
        );
        assert_eq!(
            FloatChannel::from_index(channel::ALTIMETER),
            Some(FloatChannel::Altimeter)
        );
        assert_eq!(
            FloatChannel::from_index(channel::HORIZON_ROLL),
            Some(FloatChannel::HorizonRoll)
        );
        assert_eq!(
            FloatChannel::from_index(channel::HORIZON_PITCH),
            Some(FloatChannel::HorizonPitch)
        );
        assert_eq!(
            FloatChannel::from_index(channel::COMPASS_HEADING),
            Some(FloatChannel::CompassHeading)
        );
        assert_eq!(
            FloatChannel::from_index(channel::ENGINE_RPM_0 + 1),
            Some(FloatChannel::EngineRpm(1))
        );
        assert_eq!(
            FloatChannel::from_index(channel::FUEL_MASS_KG),
            Some(FloatChannel::FuelMassKg)
        );
        assert_eq!(
            FloatChannel::from_index(channel::ENGINE_THROTTLE_0),
            Some(FloatChannel::EngineThrottle(0))
        );
        assert_eq!(
            FloatChannel::from_index(channel::MACH),
            Some(FloatChannel::Mach)
        );
        assert_eq!(
            FloatChannel::from_index(channel::NORMAL_LOAD_FACTOR_G),
            Some(FloatChannel::NormalLoadFactorG)
        );
        assert_eq!(
            FloatChannel::from_index(channel::ANGLE_OF_ATTACK_DEG),
            Some(FloatChannel::AngleOfAttackDeg)
        );
        assert_eq!(
            FloatChannel::from_index(channel::CANOPY_0),
            Some(FloatChannel::Canopy)
        );
        // Unconfirmed / out-of-range indices stay unclassified
        assert_eq!(FloatChannel::from_index(12), None);
        assert_eq!(FloatChannel::from_index(522), None);
        assert_eq!(FloatChannel::from_index(u16::MAX), None);
    }

    #[test]
    fn get_and_entries_preserve_unclassified_indices() {
        let raw = encode_bank(&[
            (channel::INDICATED_AIRSPEED, 215.5),
            (channel::ANGLE_OF_ATTACK_DEG, 4.25),
            (999, 12.0),
        ]);
        let bank = ReplayFloatBank::decode(&raw).unwrap();
        assert_eq!(bank.len(), 3);
        assert!(!bank.is_empty());
        assert_eq!(bank.get(channel::INDICATED_AIRSPEED), Some(215.5));
        assert_eq!(bank.get(channel::ANGLE_OF_ATTACK_DEG), Some(4.25));
        assert_eq!(bank.get(999), Some(12.0));
        assert_eq!(bank.get(channel::MACH), None);
        let entries: Vec<_> = bank.entries().collect();
        assert_eq!(entries[0].channel(), Some(FloatChannel::IndicatedAirspeed));
        assert_eq!(entries[1].channel(), Some(FloatChannel::AngleOfAttackDeg));
        assert_eq!(entries[2].channel(), None);
    }
}
