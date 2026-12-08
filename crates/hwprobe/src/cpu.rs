#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CpuVendor {
    Intel,
    Amd,
}

/// The maker named by the first `vendor_id` line of `/proc/cpuinfo`.
pub fn cpu_vendor(cpuinfo: &str) -> Option<CpuVendor> {
    let vendor = cpuinfo.lines().find_map(|line| {
        let (key, value) = line.split_once(':')?;
        (key.trim() == "vendor_id").then(|| value.trim())
    })?;
    match vendor {
        "GenuineIntel" => Some(CpuVendor::Intel),
        "AuthenticAMD" => Some(CpuVendor::Amd),
        _ => None,
    }
}
