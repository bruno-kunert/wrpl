//! Rotation convention shared by several `0x18C2D` carriers
//! (`docs/format/spatial.md`).
//!
//! Coordinates are `(x, y, z)` tuples with `+y` up. Quaternions are stored
//! `(x, y, z, w)` and rotate body vectors into world vectors.

/// Euler angles in radians, in the engine's convention: heading about `+y`, attitude about `+z`,
/// bank about `+x`, composed as `q = q_y(heading) · q_z(attitude) · q_x(bank)`. Wire orders differ
/// per carrier. Each decoder assigns the angles as the game's consumer does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Euler {
    /// Rotation about `+y`.
    pub heading: f32,
    /// Rotation about `+z`.
    pub attitude: f32,
    /// Rotation about `+x`.
    pub bank: f32,
}

impl Euler {
    /// The unit quaternion `(x, y, z, w)` the client builds from the angles
    /// (native `euler_to_quat`).
    pub fn quaternion(self) -> [f32; 4] {
        let (s1, c1) = (0.5 * self.heading).sin_cos();
        let (s2, c2) = (0.5 * self.attitude).sin_cos();
        let (s3, c3) = (0.5 * self.bank).sin_cos();
        [
            s1 * s2 * c3 + c1 * c2 * s3,
            s1 * c2 * c3 + c1 * s2 * s3,
            c1 * s2 * c3 - s1 * c2 * s3,
            c1 * c2 * c3 - s1 * s2 * s3,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::Euler;
    use std::f32::consts::FRAC_PI_2;

    fn rotate([x, y, z, w]: [f32; 4], v: [f32; 3]) -> [f32; 3] {
        let t = [
            2.0 * (y * v[2] - z * v[1]),
            2.0 * (z * v[0] - x * v[2]),
            2.0 * (x * v[1] - y * v[0]),
        ];
        [
            v[0] + w * t[0] + (y * t[2] - z * t[1]),
            v[1] + w * t[1] + (z * t[0] - x * t[2]),
            v[2] + w * t[2] + (x * t[1] - y * t[0]),
        ]
    }

    fn close(a: [f32; 3], b: [f32; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-6)
    }

    #[test]
    fn single_axis_angles_follow_the_engine_convention() {
        let q = |heading, attitude, bank| {
            Euler {
                heading,
                attitude,
                bank,
            }
            .quaternion()
        };
        // Heading turns +x toward -z; attitude raises +x toward +y;
        // bank turns +y toward +z.
        assert!(close(
            rotate(q(FRAC_PI_2, 0.0, 0.0), [1.0, 0.0, 0.0]),
            [0.0, 0.0, -1.0]
        ));
        assert!(close(
            rotate(q(0.0, FRAC_PI_2, 0.0), [1.0, 0.0, 0.0]),
            [0.0, 1.0, 0.0]
        ));
        assert!(close(
            rotate(q(0.0, 0.0, FRAC_PI_2), [0.0, 1.0, 0.0]),
            [0.0, 0.0, 1.0]
        ));
        // Composition order: bank first, then attitude, then heading.
        let v = rotate(q(FRAC_PI_2, FRAC_PI_2, 0.0), [1.0, 0.0, 0.0]);
        assert!(close(v, [0.0, 1.0, 0.0]));
        let v = rotate(q(FRAC_PI_2, 0.0, FRAC_PI_2), [0.0, 1.0, 0.0]);
        assert!(close(v, [1.0, 0.0, 0.0]));
    }
}
