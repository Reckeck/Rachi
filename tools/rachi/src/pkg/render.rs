//! The answers as a person reads them.

use rachi_pkg_core::diff::{Diff, DriftReason};
use rachi_pkg_core::engine::{Answered, Change, Compared, Done, Unavailable, Verb};
use rachi_pkg_core::plan::Warning;
use rachi_pkg_core::types::{PkgInfo, PkgRef};

const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];

fn lines(mut lines: Vec<String>, unavailable: &[Unavailable], nothing: &str) -> String {
    if lines.is_empty() {
        lines.push(nothing.to_owned());
    }
    for source in unavailable {
        lines.push(format!(
            "no answer from {}: {}",
            source.backend, source.error.message
        ));
    }
    lines.join("\n")
}

fn named(package: &PkgRef) -> String {
    match &package.version {
        Some(version) => format!("{} {version}", package.name),
        None => package.name.clone(),
    }
}

fn names(packages: &[PkgRef]) -> String {
    packages.iter().map(named).collect::<Vec<_>>().join(", ")
}

fn size(bytes: u64) -> String {
    let mut unit = 0;
    let mut scale: u64 = 1;
    while bytes / scale >= 1024 && unit + 1 < UNITS.len() {
        scale *= 1024;
        unit += 1;
    }
    let tenths = u128::from(bytes) * 10 / u128::from(scale);
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[unit])
    }
}

pub fn search(found: &Answered<PkgRef>) -> String {
    let hits = found
        .items
        .iter()
        .map(|package| format!("{}  {}", package.backend, named(package)))
        .collect();
    lines(hits, &found.unavailable, "nothing found")
}

pub fn info(found: &Answered<PkgInfo>) -> String {
    let described = found
        .items
        .iter()
        .map(|package| {
            let mut text = vec![format!(
                "{}  {} {}",
                package.backend,
                package.name,
                package.version.as_deref().unwrap_or_default()
            )];
            text.extend(package.description.iter().map(|line| format!("  {line}")));
            text.extend(
                package
                    .origin
                    .iter()
                    .map(|origin| format!("  from {origin}")),
            );
            text.extend(
                package
                    .size
                    .map(|bytes| format!("  {} installed", size(bytes))),
            );
            let state = if package.installed {
                "  installed"
            } else {
                "  not installed"
            };
            text.push(state.to_owned());
            text.join("\n")
        })
        .collect();
    lines(described, &found.unavailable, "nothing found")
}

pub fn list(found: &Answered<PkgInfo>) -> String {
    let packages = found
        .items
        .iter()
        .map(|package| {
            let version = package.version.as_deref().unwrap_or_default();
            format!("{}  {} {version}", package.backend, package.name)
                .trim_end()
                .to_owned()
        })
        .collect();
    lines(packages, &found.unavailable, "nothing installed")
}

fn differences(diff: &Diff) -> Vec<String> {
    let mut text = Vec::new();
    for package in &diff.missing {
        text.push(format!("missing  {}  {}", package.backend, named(package)));
    }
    for drift in &diff.drift {
        let have = drift.have.as_deref().unwrap_or("another one");
        let why = if drift.reasons.contains(&DriftReason::Version) {
            format!("have {have}")
        } else {
            "other settings".to_owned()
        };
        text.push(format!(
            "differs  {}  {} ({why})",
            drift.package.backend,
            named(&drift.package)
        ));
    }
    for package in &diff.extra {
        text.push(format!("extra    {}  {}", package.backend, named(package)));
    }
    for skipped in &diff.skipped {
        text.push(format!(
            "skipped  {}  {}: {}",
            skipped.backend,
            skipped.packages.join(", "),
            skipped.reason
        ));
    }
    text
}

pub fn compared(compared: &Compared) -> String {
    let mut text = differences(&compared.diff);
    if compared.diff.is_settled() {
        text.insert(0, "the system is as the manifest says".to_owned());
    }
    let unmanaged = compared.diff.unmanaged.len();
    if unmanaged > 0 {
        text.push(format!("{unmanaged} more installed outside the manifest"));
    }
    lines(text, &compared.unavailable, "")
}

fn done(step: &Done, dry_run: bool) -> String {
    let verb = match (step.verb, dry_run) {
        (Verb::Install, false) => "installed",
        (Verb::Install, true) => "would install",
        (Verb::Remove, false) => "removed",
        (Verb::Remove, true) => "would remove",
        (Verb::Update, false) => "updated",
        (Verb::Update, true) => "would update",
    };
    format!("{verb}  {}  {}", step.backend, names(&step.packages))
        .trim_end()
        .to_owned()
}

pub fn change(change: &Change, dry_run: bool) -> String {
    let mut text: Vec<String> = change.done.iter().map(|step| done(step, dry_run)).collect();
    if text.is_empty() {
        text.push("nothing to do".to_owned());
    } else if !change.changed && !dry_run {
        text.push("it was so already".to_owned());
    }
    for warning in &change.warnings {
        text.push(match warning {
            Warning::ExtraKept { package } => format!(
                "kept  {}  {}: no longer in the manifest, `--prune` removes it",
                package.backend,
                named(package)
            ),
            Warning::Skipped { backend, reason } => format!("skipped  {backend}: {reason}"),
        });
    }
    lines(text, &change.unavailable, "")
}

#[cfg(test)]
mod tests {
    use super::size;

    #[test]
    fn sizes_are_in_the_unit_that_fits() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(1023), "1023 B");
        assert_eq!(size(1536), "1.5 KiB");
        assert_eq!(size(5_284_823), "5.0 MiB");
        assert_eq!(size(3 * 1024 * 1024 * 1024 * 1024), "3072.0 GiB");
    }
}
