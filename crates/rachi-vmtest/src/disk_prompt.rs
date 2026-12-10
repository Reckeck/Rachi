//! What the serial console tells about the disk passphrase prompt.
//!
//! The installed system asks for the passphrase on every console, and each
//! console is asked by a process of its own. A scenario reads the serial
//! console and types on the keyboard, so the prompt it sees says nothing of
//! the keyboard's side: keys pressed before that side took its terminal are
//! dropped, and the rest, with Enter, is refused as a wrong passphrase. A
//! scenario therefore reads what became of each passphrase it typed.
//!
//! The prompt is printed once for a question and never drawn again: a second
//! one means that an answer was given and refused.

use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::error::{Result, VmError};
use crate::machine::Machine;

const ANSWER_LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(200);

/// How the prompt starts, on every console.
pub const PROMPT: &str = "Please enter passphrase";

const OPENED: &str = "Finished Cryptography Setup";

/// What became of a typed passphrase.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Answer {
    /// The disk was opened with it.
    Opened,
    /// It was taken and refused: the question came again.
    Refused,
}

/// The text without the colour sequences systemd puts around names.
fn plain(console: &str) -> String {
    let mut text = String::with_capacity(console.len());
    let mut rest = console;
    while let Some(start) = rest.find("\u{1b}[") {
        text.push_str(&rest[..start]);
        let sequence = &rest[start + 2..];
        let end = sequence
            .find(|character: char| !character.is_ascii_digit() && character != ';')
            .map_or(sequence.len(), |index| index + 1);
        rest = &sequence[end..];
    }
    text.push_str(rest);
    text
}

/// How many times the console has asked for the passphrase.
pub fn prompts(console: &str) -> usize {
    console.matches(PROMPT).count()
}

/// What became of a passphrase typed when the console had asked `asked`
/// times; `None` while the console does not tell yet.
pub fn answer(console: &str, asked: usize) -> Option<Answer> {
    if plain(console).contains(OPENED) {
        Some(Answer::Opened)
    } else if prompts(console) > asked {
        Some(Answer::Refused)
    } else {
        None
    }
}

/// Types a passphrase at the prompt and waits for what became of it;
/// `None` when the console told nothing in a minute. The line is emptied
/// first, so that keys of an earlier try that were taken without their
/// Enter do not join this one.
pub fn type_answer(vm: &mut dyn Machine, passphrase: &str) -> Result<Option<Answer>> {
    // Typed ahead of the first question, it is that question's answer.
    let asked = prompts(&vm.console()).max(1);
    vm.press(&["ctrl", "u"])?;
    vm.type_text(passphrase)?;
    vm.press(&["ret"])?;
    let started = Instant::now();
    loop {
        let told = answer(&vm.console(), asked);
        if told.is_some() || started.elapsed() > ANSWER_LIMIT {
            return Ok(told);
        }
        sleep(POLL);
    }
}

/// Opens the disk with the right passphrase in at most `tries` tries, and
/// returns how many times it was refused on the way. A refused or unanswered
/// try means lost keys; each one is printed, so that it stays visible.
pub fn unlock(vm: &mut dyn Machine, passphrase: &str, tries: usize) -> Result<usize> {
    let started = Instant::now();
    let mut refused = 0;
    for attempt in 1..=tries {
        match type_answer(vm, passphrase)? {
            Some(Answer::Opened) => return Ok(refused),
            Some(Answer::Refused) => {
                refused += 1;
                println!(
                    "repeat: the passphrase was refused at try {attempt} of {tries}: keys were lost"
                );
            }
            None => println!(
                "repeat: no answer to the passphrase at try {attempt} of {tries}: Enter was lost"
            ),
        }
    }
    Err(VmError::Timeout {
        what: format!("the disk to open with the passphrase typed {tries} times"),
        after: started.elapsed(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ASKED: &str = "         Starting \u{1b}[0;1;39mCryptography Setup for rachi-root\u{1b}[0m...\r\n\
        \u{1b}[0;1;39mPlease enter passphrase for disk RACHI_ROOT (rachi-root): (press TAB for no echo) \u{1b}[0m\r\n";
    const WAITING: &str = "\u{1b}[K[\u{1b}[0m\u{1b}[0;31m*     \u{1b}[0m] (1 of 3) A start job is running for…/mapper/rachi-root (2s / no limit)\r\n";

    #[test]
    fn a_prompt_alone_tells_nothing_yet() {
        assert_eq!(prompts(ASKED), 1);
        assert_eq!(answer(ASKED, 1), None);
    }

    #[test]
    fn the_status_line_of_a_waiting_start_is_not_an_answer() {
        let console = format!("{ASKED}{WAITING}{WAITING}");
        assert_eq!(answer(&console, 1), None);
    }

    #[test]
    fn the_question_coming_again_is_a_refusal() {
        let again = ASKED.lines().nth(1).unwrap();
        let console = format!("{ASKED}{WAITING}{again}\r\n");
        assert_eq!(prompts(&console), 2);
        assert_eq!(answer(&console, 1), Some(Answer::Refused));
        assert_eq!(answer(&console, 2), None);
    }

    #[test]
    fn the_finished_setup_is_an_opened_disk_whatever_was_refused_before() {
        let again = ASKED.lines().nth(1).unwrap();
        let console = format!(
            "{ASKED}{again}\r\n[\u{1b}[0;32m  OK  \u{1b}[0m] Finished \u{1b}[0;1;39mCryptography Setup for rachi-root\u{1b}[0m.\r\n"
        );
        assert_eq!(answer(&console, 1), Some(Answer::Opened));
        assert_eq!(answer(&console, 2), Some(Answer::Opened));
    }

    #[test]
    fn a_setup_that_only_started_is_not_an_opened_disk() {
        assert!(plain(ASKED).contains("Starting Cryptography Setup"));
        assert_eq!(answer(ASKED, 1), None);
    }
}
