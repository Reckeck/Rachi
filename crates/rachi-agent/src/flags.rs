use clap::Args;

/// `--json`, present on every command of every binary.
#[derive(Args, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputFlags {
    /// Print machine-readable JSON; never localised
    #[arg(long, global = true)]
    pub json: bool,
}

/// `--dry-run`, flattened into every command that changes something.
#[derive(Args, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DryRunFlag {
    /// Show what would change and change nothing
    #[arg(long)]
    pub dry_run: bool,
}
