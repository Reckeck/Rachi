//! Facts about a machine, read out of text.
//!
//! Every function here takes what a command printed or what a file of the
//! kernel holds and returns plain data. Nothing is run and nothing is read:
//! whoever calls decides where the text comes from, so the same code is
//! exercised by fixtures in tests and by the live system in the installer.

mod block;
mod cpu;
mod memory;
mod pci;

pub use block::{
    BlockDevice, Partition, PartitionTable, Signature, block_devices, partition_table, signature,
};
pub use cpu::{CpuVendor, cpu_vendor};
pub use memory::memory_bytes;
pub use pci::{GpuVendor, PciDevice, gpu_vendors, pci_device, pci_devices};

use std::fmt;

/// Text that is not what the named source prints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub source: &'static str,
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.source, self.message)
    }
}

impl std::error::Error for ParseError {}

/// The parts of a machine that decide which packages it needs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Hardware {
    /// `None` for a processor whose maker ships no microcode package.
    pub cpu: Option<CpuVendor>,
    /// Makers of the display adapters, each once, in a fixed order.
    pub gpus: Vec<GpuVendor>,
}

impl Hardware {
    /// From the processor table of the kernel and the PCI devices found.
    pub fn from_parts(cpuinfo: &str, devices: &[PciDevice]) -> Self {
        Self {
            cpu: cpu_vendor(cpuinfo),
            gpus: gpu_vendors(devices),
        }
    }
}
