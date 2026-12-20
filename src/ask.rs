//! `--on-conflict ask`: asks about each conflict that a policy can resolve,
//! before the run changes anything.

use std::io::{BufRead, Write};

use crate::error::{IoContext, Result};
use crate::execute::{self, Policy};
use crate::inspect;
use crate::plan::{Plan, PlanItem};
use crate::report::{Printer, Tone, shown};
use crate::state::State;

/// One answer to a question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Answer {
    Resolve(Policy),
    /// The same policy for all that follow.
    ResolveAll(Policy),
    Diff,
    Quit,
    Unknown,
}

impl Answer {
    fn parse(line: &str) -> Answer {
        match line.trim() {
            "" | "s" | "skip" => Answer::Resolve(Policy::Skip),
            "b" | "backup" => Answer::Resolve(Policy::Backup),
            "o" | "overwrite" => Answer::Resolve(Policy::Overwrite),
            "S" => Answer::ResolveAll(Policy::Skip),
            "B" => Answer::ResolveAll(Policy::Backup),
            "O" => Answer::ResolveAll(Policy::Overwrite),
            "d" | "diff" => Answer::Diff,
            "q" | "quit" => Answer::Quit,
            _ => Answer::Unknown,
        }
    }
}

/// Sets the policy of each item with such a conflict from an answer on
/// `input`; the questions go to `out`. False when the user quits.
pub fn ask(
    plan: &mut Plan,
    state: &State,
    printer: &Printer,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<bool> {
    let conflicts: Vec<(&mut PlanItem, String)> = (plan.items.iter_mut())
        .filter_map(|item| execute::resolvable_conflict(item).map(|detail| (item, detail)))
        .collect();
    let total = conflicts.len();
    let mut all = None;
    for (n, (item, detail)) in conflicts.into_iter().enumerate() {
        if let Some(policy) = all {
            item.policy = policy;
            continue;
        }
        let question = format!(
            "{} {} of {total}: {}  <- {} ({}): {}\n",
            printer.paint_err("conflict", Tone::Warn),
            n + 1,
            printer.path(&item.dest),
            shown(item.source.path.as_str()),
            item.source.mode.shown_label(),
            shown(&detail)
        );
        out.write_all(question.as_bytes()).ctx(|| "write the question".into())?;
        match answer(item, state, printer, input, out)? {
            Some((policy, for_all)) => {
                item.policy = policy;
                all = for_all.then_some(policy);
            }
            None => return Ok(false),
        }
    }
    Ok(true)
}

/// Asks until the answer resolves the conflict of `item`: the policy, and
/// whether it holds for all that follow. `None` when the user quits.
fn answer(
    item: &PlanItem,
    state: &State,
    printer: &Printer,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<(Policy, bool)>> {
    loop {
        out.write_all(choices(printer).as_bytes())
            .and_then(|()| out.flush())
            .ctx(|| "write the question".into())?;
        match read_answer(input)? {
            Answer::Resolve(policy) => return Ok(Some((policy, false))),
            Answer::ResolveAll(policy) => return Ok(Some((policy, true))),
            Answer::Quit => return Ok(None),
            Answer::Diff => {
                let text = inspect::item_diff(item, state.entries.get(&item.dest), printer);
                writeln!(out, "{}", text.trim_end_matches('\n')).ctx(|| "write the diff".into())?;
            }
            Answer::Unknown => {}
        }
    }
}

/// The answer on the next line of `input`. Only Enter gives an answer: the end
/// of the input (Ctrl-D), also after a letter, quits.
fn read_answer(input: &mut dyn BufRead) -> Result<Answer> {
    let mut line = Vec::new();
    input.read_until(b'\n', &mut line).ctx(|| "read the answer".into())?;
    if !line.ends_with(b"\n") {
        return Ok(Answer::Quit);
    }
    Ok(Answer::parse(&String::from_utf8_lossy(&line)))
}

fn choices(printer: &Printer) -> String {
    let words = [
        ("[s]kip", Tone::Warn),
        ("[b]ackup", Tone::Change),
        ("[o]verwrite", Tone::Change),
        ("[d]iff", Tone::Note),
        ("[q]uit", Tone::Error),
    ];
    let words = words.map(|(word, tone)| printer.paint_err(word, tone));
    format!("{}? (S, B, O: also for all others) [s] ", words.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The colors are those of the status words for the same result.
    #[test]
    fn choices_have_the_colors_of_the_status_words() {
        assert_eq!(
            choices(&Printer::colored(true)),
            "\x1b[33m[s]kip\x1b[0m, \x1b[32m[b]ackup\x1b[0m, \x1b[32m[o]verwrite\x1b[0m, \
             \x1b[36m[d]iff\x1b[0m, \x1b[31m[q]uit\x1b[0m? (S, B, O: also for all others) [s] "
        );
        assert_eq!(
            choices(&Printer::colored(false)),
            "[s]kip, [b]ackup, [o]verwrite, [d]iff, [q]uit? (S, B, O: also for all others) [s] "
        );
    }

    #[test]
    fn only_a_capital_letter_answers_for_all() {
        use Answer::{Diff, Quit, Resolve, ResolveAll, Unknown};
        for (line, want) in [
            ("\n", Resolve(Policy::Skip)),
            ("s\n", Resolve(Policy::Skip)),
            ("b\r\n", Resolve(Policy::Backup)),
            (" overwrite \n", Resolve(Policy::Overwrite)),
            ("S\n", ResolveAll(Policy::Skip)),
            ("B\n", ResolveAll(Policy::Backup)),
            ("O", ResolveAll(Policy::Overwrite)),
            ("d\n", Diff),
            ("q\n", Quit),
            ("y\n", Unknown),
            ("D\n", Unknown),
            ("bo\n", Unknown),
        ] {
            assert_eq!(Answer::parse(line), want, "{line:?}");
        }
    }
}
