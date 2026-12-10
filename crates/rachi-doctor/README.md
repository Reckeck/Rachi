# rachi-doctor

Health checks of a RachiOS system. Each check reports findings with a severity, the evidence
and, where there is one, a fix. It is what `rachi doctor` runs.

## What is inside

| Part | For |
|---|---|
| `Finding`, `Severity`, `Fix` | one thing a check found: `{id, severity, evidence, fix: {hint, command, auto}}`; the id is stable and dotted |
| `Check` | the trait: `run` looks and changes nothing, `fix` repairs one finding whose fix is automatic |
| `Context` | what a check may touch: the host seam and the system paths |
| `run(checks, context, fix)` | walks the checks and returns one `DoctorReport`; with `fix`, automatic repairs are applied and the check is run again |
| `DoctorReport` | `schema`, `findings` (worst first), `fixed`, `summary`; `has_problems()` is true from a warning up (exit code 4) |
| `checks::all()` | the checks in the order they run |
| `schema()` | the JSON Schema of the report (`rachi schema doctor`) |

## Findings

| Id | Severity | When | Automatic fix |
|---|---|---|---|
| `units.failed` | critical | a unit of the system manager is in the failed state; one finding per unit | no |
| `space.root_low` | warning below 15 % free, critical below 5 % | the root file system is nearly full | no |
| `doctor.check_failed` | warning | a check could not look (its command failed or answered nonsense) | no |
| `doctor.fix_failed` | warning | an automatic repair was tried and did not work; the original finding stays | no |

The checks ask the system through `rachi-host`: `systemctl --failed --output=json --no-pager`
and `df --block-size=1 --output=size,avail <root>`. Evidence and hints are English and do not
depend on the locale.

## Check

```
cargo test -p rachi-doctor
```

The checks run against `FakeHost`; the schemas of a finding and of the report are snapshots in
`tests/snapshots`.
