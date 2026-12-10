//! Transactions over snapshots.

mod state;
mod store;

pub use state::{Condition, SCHEMA, TxConfig, TxId, TxState, Who};
pub use store::TxStore;
