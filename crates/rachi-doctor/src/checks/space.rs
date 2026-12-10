use crate::{Check, CheckError, Context, Finding, Fix, Severity};

pub const ROOT_LOW: &str = "space.root_low";

const WARNING_BELOW_PERCENT: u128 = 15;
const CRITICAL_BELOW_PERCENT: u128 = 5;
const MEASURE: &[&str] = &["df", "--block-size=1", "--output=size,avail"];
const GIB: f64 = (1u64 << 30) as f64;

/// Free space on the root file system.
pub struct RootSpace;

struct Space {
    size: u64,
    available: u64,
}

impl Space {
    fn parse(listing: &str) -> Option<Self> {
        let mut numbers = listing.lines().nth(1)?.split_whitespace();
        let size = numbers.next()?.parse().ok()?;
        let available = numbers.next()?.parse().ok()?;
        (size > 0 && available <= size).then_some(Self { size, available })
    }

    fn free_below(&self, percent: u128) -> bool {
        u128::from(self.available) * 100 < u128::from(self.size) * percent
    }
}

impl Check for RootSpace {
    fn id(&self) -> &'static str {
        "space"
    }

    fn run(&self, context: &mut Context) -> Result<Vec<Finding>, CheckError> {
        let root = context.paths.root().to_string_lossy().into_owned();
        let mut argv = MEASURE.to_vec();
        argv.push(&root);
        let output = context.host.query(&argv)?.checked(&argv)?;
        let space = Space::parse(&output.stdout_text()).ok_or_else(|| {
            CheckError::new(format!("{}: the answer is not two sizes", argv.join(" ")))
        })?;
        let severity = if space.free_below(CRITICAL_BELOW_PERCENT) {
            Severity::Critical
        } else if space.free_below(WARNING_BELOW_PERCENT) {
            Severity::Warning
        } else {
            return Ok(Vec::new());
        };
        let percent = u128::from(space.available) * 100 / u128::from(space.size);
        Ok(vec![Finding {
            id: ROOT_LOW,
            severity,
            evidence: format!(
                "{percent}% of the root file system is free: {:.1} GiB of {:.1} GiB",
                space.available as f64 / GIB,
                space.size as f64 / GIB
            ),
            fix: Some(Fix {
                hint: "Free space on the root: old snapshots and the package cache are the usual weight"
                    .to_owned(),
                command: None,
                auto: false,
            }),
        }])
    }
}
