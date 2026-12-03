//! Which of the two panels: the left one or the right one.

use std::ops::{Index, IndexMut};

/// One of the two panels. Everything kept per panel is a `[T; 2]`,
/// indexed by this.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    /// Both, left first: the order the panels are drawn in.
    pub const BOTH: [Side; 2] = [Side::Left, Side::Right];

    /// The panel across from this one.
    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }

    /// Its place in a `[T; 2]`.
    pub fn index(self) -> usize {
        match self {
            Side::Left => 0,
            Side::Right => 1,
        }
    }
}

impl<T> Index<Side> for [T; 2] {
    type Output = T;
    fn index(&self, side: Side) -> &T {
        &self[side.index()]
    }
}

impl<T> IndexMut<Side> for [T; 2] {
    fn index_mut(&mut self, side: Side) -> &mut T {
        &mut self[side.index()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_side_is_its_place_and_the_other_is_across() {
        let pair = ["left", "right"];
        assert_eq!(pair[Side::Left], "left");
        assert_eq!(pair[Side::Right], "right");
        assert_eq!(Side::BOTH.map(Side::index), [0, 1]);
        for side in Side::BOTH {
            assert_ne!(side.other(), side);
            assert_eq!(side.other().other(), side);
        }
    }
}
