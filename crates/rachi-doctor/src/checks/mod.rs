//! The checks themselves, one file each.

mod space;
mod units;

pub use space::RootSpace;
pub use units::Units;

use crate::Check;

/// Every check, in the order `rachi doctor` runs them.
pub fn all() -> Vec<Box<dyn Check>> {
    vec![Box::new(Units), Box::new(RootSpace)]
}
