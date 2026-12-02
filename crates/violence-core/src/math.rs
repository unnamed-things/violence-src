//! Vector types laid out to match the game's own `Vec2`/`Vec3`.
//!
//! Every type here is `#[repr(C)]` and made of `f32` fields in declaration
//! order, so a `&Vec3` may be handed straight to game code that expects a
//! `Vec3 *`.

use core::fmt;
use core::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Sub, SubAssign};

/// Half a turn, in radians. The game stores rotations in degrees.
pub const DEGREES_TO_RADIANS: f32 = core::f32::consts::PI / 180.0;
pub const RADIANS_TO_DEGREES: f32 = 180.0 / core::f32::consts::PI;

macro_rules! impl_binary_ops {
    ($type:ty, $($field:ident),+) => {
        impl Add for $type {
            type Output = Self;
            fn add(self, other: Self) -> Self {
                Self { $($field: self.$field + other.$field),+ }
            }
        }

        impl Sub for $type {
            type Output = Self;
            fn sub(self, other: Self) -> Self {
                Self { $($field: self.$field - other.$field),+ }
            }
        }

        impl Mul<f32> for $type {
            type Output = Self;
            fn mul(self, scalar: f32) -> Self {
                Self { $($field: self.$field * scalar),+ }
            }
        }

        impl Div<f32> for $type {
            type Output = Self;
            fn div(self, scalar: f32) -> Self {
                Self { $($field: self.$field / scalar),+ }
            }
        }

        impl Neg for $type {
            type Output = Self;
            fn neg(self) -> Self {
                Self { $($field: -self.$field),+ }
            }
        }

        impl AddAssign for $type {
            fn add_assign(&mut self, other: Self) {
                *self = *self + other;
            }
        }

        impl SubAssign for $type {
            fn sub_assign(&mut self, other: Self) {
                *self = *self - other;
            }
        }

        impl MulAssign<f32> for $type {
            fn mul_assign(&mut self, scalar: f32) {
                *self = *self * scalar;
            }
        }

        impl DivAssign<f32> for $type {
            fn div_assign(&mut self, scalar: f32) {
                *self = *self / scalar;
            }
        }
    };
}

/// A screen-space or rotation pair. For rotations the game orders them
/// `{ pitch, yaw }`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    pub const fn splat(value: f32) -> Self {
        Self::new(value, value)
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    #[must_use]
    pub fn normalised(self) -> Self {
        let length = self.length();
        if length > f32::EPSILON {
            self / length
        } else {
            Self::ZERO
        }
    }

    #[must_use]
    pub fn lerp(self, target: Self, t: f32) -> Self {
        self + (target - self) * t
    }
}

impl_binary_ops!(Vec2, x, y);

impl fmt::Display for Vec2 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "({:.2}, {:.2})", self.x, self.y)
    }
}

/// A world-space position, velocity or direction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self::new(0.0, 0.0, 0.0);
    pub const UP: Self = Self::new(0.0, 1.0, 0.0);

    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    pub const fn splat(value: f32) -> Self {
        Self::new(value, value, value)
    }

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    #[must_use]
    pub fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    pub fn length(self) -> f32 {
        self.dot(self).sqrt()
    }

    /// Distance ignoring the vertical axis, which is what reach checks use.
    pub fn horizontal_length(self) -> f32 {
        (self.x * self.x + self.z * self.z).sqrt()
    }

    pub fn distance_to(self, other: Self) -> f32 {
        (other - self).length()
    }

    #[must_use]
    pub fn normalised(self) -> Self {
        let length = self.length();
        if length > f32::EPSILON {
            self / length
        } else {
            Self::ZERO
        }
    }

    #[must_use]
    pub fn lerp(self, target: Self, t: f32) -> Self {
        self + (target - self) * t
    }

    /// The unit vector a `{ pitch, yaw }` rotation points along.
    pub fn from_rotation(rotation: Vec2) -> Self {
        let pitch = rotation.x * DEGREES_TO_RADIANS;
        let yaw = rotation.y * DEGREES_TO_RADIANS;
        let horizontal = pitch.cos();
        Self::new(-horizontal * yaw.sin(), -pitch.sin(), horizontal * yaw.cos())
    }

    /// The `{ pitch, yaw }` rotation that looks along this vector.
    pub fn to_rotation(self) -> Vec2 {
        let direction = self.normalised();
        Vec2::new(
            -direction.y.asin() * RADIANS_TO_DEGREES,
            (-direction.x).atan2(direction.z) * RADIANS_TO_DEGREES,
        )
    }
}

impl_binary_ops!(Vec3, x, y, z);

impl fmt::Display for Vec3 {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "({:.2}, {:.2}, {:.2})", self.x, self.y, self.z)
    }
}

/// An integer block coordinate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Hash)]
#[repr(C)]
pub struct BlockPos {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

impl BlockPos {
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self { x, y, z }
    }

    /// The block containing `position`, matching the game's floor semantics.
    pub fn containing(position: Vec3) -> Self {
        Self::new(
            position.x.floor() as i32,
            position.y.floor() as i32,
            position.z.floor() as i32,
        )
    }

    pub fn centre(self) -> Vec3 {
        Vec3::new(self.x as f32 + 0.5, self.y as f32 + 0.5, self.z as f32 + 0.5)
    }
}

impl fmt::Display for BlockPos {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "({}, {}, {})", self.x, self.y, self.z)
    }
}

/// An axis-aligned bounding box in world space.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct Aabb {
    pub min: Vec3,
    pub max: Vec3,
}

impl Aabb {
    pub const fn new(min: Vec3, max: Vec3) -> Self {
        Self { min, max }
    }

    /// The box `width` across and `height` tall, standing on `position`.
    pub fn standing(position: Vec3, width: f32, height: f32) -> Self {
        let half = width * 0.5;
        Self::new(
            Vec3::new(position.x - half, position.y, position.z - half),
            Vec3::new(position.x + half, position.y + height, position.z + half),
        )
    }

    pub fn centre(self) -> Vec3 {
        (self.min + self.max) * 0.5
    }

    pub fn contains(self, point: Vec3) -> bool {
        point.x >= self.min.x
            && point.x <= self.max.x
            && point.y >= self.min.y
            && point.y <= self.max.y
            && point.z >= self.min.z
            && point.z <= self.max.z
    }

    /// The eight corners, ordered so that bit 0 is X, bit 1 is Y and bit 2 is Z.
    pub fn corners(self) -> [Vec3; 8] {
        let mut corners = [Vec3::ZERO; 8];
        for (index, corner) in corners.iter_mut().enumerate() {
            *corner = Vec3::new(
                if index & 1 == 0 { self.min.x } else { self.max.x },
                if index & 2 == 0 { self.min.y } else { self.max.y },
                if index & 4 == 0 { self.min.z } else { self.max.z },
            );
        }
        corners
    }
}

/// A screen-space rectangle, in pixels, with the origin at the top left.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
#[repr(C)]
pub struct Rect {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Rect {
    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self { left, top, right, bottom }
    }

    pub fn from_size(origin: Vec2, size: Vec2) -> Self {
        Self::new(origin.x, origin.y, origin.x + size.x, origin.y + size.y)
    }

    pub fn width(self) -> f32 {
        self.right - self.left
    }

    pub fn height(self) -> f32 {
        self.bottom - self.top
    }

    pub fn size(self) -> Vec2 {
        Vec2::new(self.width(), self.height())
    }

    pub fn origin(self) -> Vec2 {
        Vec2::new(self.left, self.top)
    }

    pub fn centre(self) -> Vec2 {
        Vec2::new((self.left + self.right) * 0.5, (self.top + self.bottom) * 0.5)
    }

    pub fn contains(self, point: Vec2) -> bool {
        point.x >= self.left && point.x <= self.right && point.y >= self.top && point.y <= self.bottom
    }

    /// Grows the rectangle by `amount` on every side.
    #[must_use]
    pub fn expanded(self, amount: f32) -> Self {
        Self::new(
            self.left - amount,
            self.top - amount,
            self.right + amount,
            self.bottom + amount,
        )
    }

    #[must_use]
    pub fn translated(self, delta: Vec2) -> Self {
        Self::new(
            self.left + delta.x,
            self.top + delta.y,
            self.right + delta.x,
            self.bottom + delta.y,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx(left: f32, right: f32) -> bool {
        (left - right).abs() < 1e-3
    }

    #[test]
    fn rotation_round_trips_through_a_direction() {
        let rotation = Vec2::new(30.0, -120.0);
        let recovered = Vec3::from_rotation(rotation).to_rotation();

        assert!(approx(recovered.x, rotation.x), "pitch {recovered}");
        assert!(approx(recovered.y, rotation.y), "yaw {recovered}");
    }

    #[test]
    fn zero_yaw_looks_down_positive_z() {
        let forward = Vec3::from_rotation(Vec2::ZERO);
        assert!(approx(forward.z, 1.0) && approx(forward.x, 0.0) && approx(forward.y, 0.0));
    }

    #[test]
    fn normalising_a_zero_vector_is_not_a_nan() {
        assert_eq!(Vec3::ZERO.normalised(), Vec3::ZERO);
        assert_eq!(Vec2::ZERO.normalised(), Vec2::ZERO);
    }

    #[test]
    fn block_pos_floors_towards_negative_infinity() {
        assert_eq!(BlockPos::containing(Vec3::new(-0.5, 0.5, -1.5)), BlockPos::new(-1, 0, -2));
    }

    #[test]
    fn standing_box_is_centred_horizontally() {
        let box_ = Aabb::standing(Vec3::new(10.0, 64.0, -4.0), 0.6, 1.8);
        assert!(approx(box_.centre().x, 10.0));
        assert!(approx(box_.min.y, 64.0));
        assert!(approx(box_.max.y, 65.8));
    }

    #[test]
    fn aabb_corners_are_distinct() {
        let corners = Aabb::new(Vec3::ZERO, Vec3::splat(1.0)).corners();
        for (index, corner) in corners.iter().enumerate() {
            assert!(!corners[..index].contains(corner), "duplicate corner at {index}");
        }
    }
}
