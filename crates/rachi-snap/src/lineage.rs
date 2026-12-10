//! Which snapshots the content of a configuration descends from.
//!
//! A snapshot is a state the content once had. A rollback makes an old
//! state the content again and so takes out of it everything that came
//! after that state; a second rollback may bring some of it back. Both
//! implementations number their snapshots in the order they take them, so
//! the question is answered once, here, from those numbers.

use std::collections::{BTreeMap, BTreeSet};

/// One rollback: the snapshot whose state became the content, and the
/// newest snapshot there was when it happened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Step {
    pub to: u64,
    pub after: u64,
}

/// What is known of the rollbacks that led to the content, oldest first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum History {
    /// Every rollback there ever was.
    Whole(Vec<Step>),
    /// The last rollbacks; there were others before them that nothing
    /// tells of any more.
    Since(Vec<Step>),
    /// Nothing can be told.
    Unknown,
}

enum Parent {
    /// The state this one was taken on top of; `None` is the first content.
    Known(Option<u64>),
    Unknown,
}

fn in_order(steps: &[Step]) -> bool {
    steps.iter().all(|step| step.to <= step.after)
        && steps.windows(2).all(|pair| pair[0].after <= pair[1].after)
}

/// For every listed snapshot: `Some(true)` when the content descends from
/// its state, `Some(false)` when a rollback took that state out, `None`
/// when what is known does not decide it.
pub(crate) fn descent(listed: &[u64], history: &History) -> BTreeMap<u64, Option<bool>> {
    let undecided = || listed.iter().map(|number| (*number, None)).collect();
    let (steps, uncertain_up_to) = match history {
        History::Whole(steps) => (steps, 0),
        History::Since(steps) => match steps.first() {
            Some(first) => (steps, first.after),
            None => return undecided(),
        },
        History::Unknown => return undecided(),
    };
    if !in_order(steps) {
        return undecided();
    }

    let mut numbers: BTreeSet<u64> = listed.iter().copied().collect();
    numbers.extend(steps.iter().map(|step| step.to));
    let mut parents: BTreeMap<u64, Parent> = BTreeMap::new();
    let mut head: Option<u64> = None;
    let mut waiting = steps.iter().peekable();
    for number in numbers {
        while let Some(step) = waiting.next_if(|step| step.after < number) {
            head = Some(step.to);
        }
        let parent = if number <= uncertain_up_to {
            Parent::Unknown
        } else {
            Parent::Known(head)
        };
        parents.insert(number, parent);
        head = Some(number);
    }
    if let Some(last) = waiting.last() {
        head = Some(last.to);
    }

    let mut ancestors: BTreeSet<u64> = BTreeSet::new();
    let mut unknown_below: Option<u64> = None;
    while let Some(number) = head {
        ancestors.insert(number);
        match parents.get(&number) {
            Some(Parent::Known(parent)) => head = *parent,
            Some(Parent::Unknown) | None => {
                unknown_below = Some(number);
                break;
            }
        }
    }
    let verdict = |number: u64| {
        if ancestors.contains(&number) {
            Some(true)
        } else if unknown_below.is_none_or(|limit| number > limit) {
            Some(false)
        } else {
            None
        }
    };
    listed
        .iter()
        .map(|number| (*number, verdict(*number)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(listed: &[u64], history: &History) -> Vec<Option<bool>> {
        descent(listed, history).into_values().collect()
    }

    const IN: Option<bool> = Some(true);
    const OUT: Option<bool> = Some(false);

    #[test]
    fn without_a_rollback_the_content_descends_from_every_snapshot() {
        assert_eq!(told(&[1, 2, 5], &History::Whole(Vec::new())), [IN, IN, IN]);
        assert_eq!(told(&[], &History::Whole(Vec::new())), []);
    }

    #[test]
    fn a_rollback_takes_out_what_came_after_its_snapshot() {
        let history = History::Whole(vec![Step { to: 3, after: 4 }]);
        assert_eq!(
            told(&[1, 2, 3, 4, 5, 6], &history),
            [IN, IN, IN, OUT, IN, IN]
        );
    }

    #[test]
    fn a_second_rollback_can_bring_back_what_the_first_took_out() {
        let history = History::Whole(vec![Step { to: 1, after: 4 }, Step { to: 3, after: 6 }]);
        assert_eq!(
            told(&[1, 2, 3, 4, 5, 6, 7], &history),
            [IN, IN, IN, OUT, OUT, OUT, IN]
        );
    }

    #[test]
    fn rollbacks_one_after_another_without_a_snapshot_between_them() {
        let history = History::Whole(vec![Step { to: 3, after: 4 }, Step { to: 1, after: 4 }]);
        assert_eq!(told(&[1, 2, 3, 4, 5], &history), [IN, OUT, OUT, OUT, IN]);
    }

    #[test]
    fn a_deleted_snapshot_still_has_its_place() {
        let history = History::Whole(vec![Step { to: 3, after: 5 }]);
        assert_eq!(told(&[1, 2, 4, 6], &history), [IN, IN, OUT, IN]);
    }

    #[test]
    fn before_the_first_known_rollback_only_its_own_snapshot_is_certain() {
        let history = History::Since(vec![Step { to: 3, after: 5 }]);
        assert_eq!(
            told(&[1, 2, 3, 4, 5, 6], &history),
            [None, None, IN, OUT, OUT, IN]
        );
    }

    #[test]
    fn nothing_known_decides_nothing() {
        assert_eq!(told(&[1, 2], &History::Unknown), [None, None]);
        assert_eq!(told(&[1, 2], &History::Since(Vec::new())), [None, None]);
    }

    #[test]
    fn a_history_that_cannot_have_happened_decides_nothing() {
        let backwards = History::Whole(vec![Step { to: 1, after: 6 }, Step { to: 2, after: 4 }]);
        assert_eq!(told(&[1, 2, 7], &backwards), [None, None, None]);
        let from_the_future = History::Whole(vec![Step { to: 5, after: 4 }]);
        assert_eq!(told(&[1, 5], &from_the_future), [None, None]);
    }
}
