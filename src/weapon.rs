//! Weapon identity shared by the `0x18C2D` weapon, ammunition and projectile
//! decoders. Evidence: `docs/format/weapons.md`.

use std::borrow::Cow;

/// The launching weapon's identity as sent on the wire: trigger in the high
/// 16 bits, index within that trigger in the low 16 bits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct WeaponKey(pub u32);

impl WeaponKey {
    /// Trigger (high 16 bits), see [`trigger_name`].
    pub fn trigger(self) -> u16 {
        (self.0 >> 16) as u16
    }

    /// Index of the weapon within its trigger (low 16 bits).
    pub fn index(self) -> u16 {
        self.0 as u16
    }
}

/// Names of the client trigger enum, indexed by value. The name `agm` also maps
/// to 7. Values 19 and above are `gunner{N − 19}` (see [`trigger_name`]).
pub const TRIGGERS: [&str; 19] = [
    "machine gun",
    "cannon",
    "additional gun",
    "rockets",
    "bombs",
    "mines",
    "torpedoes",
    "atgm",
    "aam",
    "guided bombs",
    "fuel tanks",
    "boosters",
    "undercarriage",
    "airdrops",
    "countermeasures",
    "towed decoys",
    "special gun",
    "smoke",
    "targetingPod",
];

/// Name of a trigger value: the [`TRIGGERS`] entry, or `gunnerN` for values
/// 19 and above (the only case that allocates). Always `Some` for `u16`.
pub fn trigger_name(trigger: u16) -> Option<Cow<'static, str>> {
    Some(match TRIGGERS.get(usize::from(trigger)) {
        Some(&name) => Cow::Borrowed(name),
        None => Cow::Owned(format!("gunner{}", trigger - 19)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_split() {
        let k = WeaponKey(0x0003_0002);
        assert_eq!((k.trigger(), k.index()), (3, 2));
        assert_eq!(WeaponKey(0xFFFF_0000).trigger(), 0xFFFF);
    }

    #[test]
    fn names() {
        assert_eq!(trigger_name(0).as_deref(), Some("machine gun"));
        assert_eq!(trigger_name(18).as_deref(), Some("targetingPod"));
        assert_eq!(trigger_name(19).as_deref(), Some("gunner0"));
        assert_eq!(trigger_name(26).as_deref(), Some("gunner7"));
    }
}
