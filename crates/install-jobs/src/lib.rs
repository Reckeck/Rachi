//! The steps of an installation.

mod job;
mod steps;

pub use job::{Context, Job, Secrets};
pub use steps::jobs;
