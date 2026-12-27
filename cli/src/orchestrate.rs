//! `sb orchestrate`: the open tasks, grouped by what they need, and the guide that makes the
//! agent of the current chat their coordinator. The text only reads; the agent does the rest.
//! With a round open (`round.rs`) it shows the goal and the tasks of the round.

use crate::round::Round;
use crate::store::{Dossier, is_ready};
use crate::task::{Status, Task};
use anyhow::Result;

/// Every open task once, in the order the coordinator looks at them.
struct Groups {
    ready: Vec<Task>,
    prepare: Vec<Task>,
    claimed: Vec<Task>,
    waiting: Vec<Task>,
}

fn groups(open: Vec<Task>, all: &[Task], now: u64) -> Groups {
    let mut groups = Groups {
        ready: Vec::new(),
        prepare: Vec::new(),
        claimed: Vec::new(),
        waiting: Vec::new(),
    };
    for task in open {
        let group = if task.is_claimed(now) {
            &mut groups.claimed
        } else if crate::prepare::needs_preparation(&task, now) {
            &mut groups.prepare
        } else if is_ready(&task, all, now) {
            &mut groups.ready
        } else {
            &mut groups.waiting
        };
        group.push(task);
    }
    groups
}

impl Groups {
    /// Whether an agent can still go on: a task is ready or in progress.
    fn moving(&self) -> bool {
        !self.ready.is_empty()
            || !self.claimed.is_empty()
            || self.waiting.iter().any(|t| t.status == Status::Doing)
    }

    fn text(&self, all: &[Task]) -> String {
        let mut out = String::new();
        for (title, tasks) in [
            ("Ready", &self.ready),
            ("To prepare with the owner", &self.prepare),
            ("Claimed by an agent or a person", &self.claimed),
            (
                "Waiting (another task, a blocker, or work in progress without a claim)",
                &self.waiting,
            ),
        ] {
            if !tasks.is_empty() {
                out.push_str(&format!("\n{title}: {}\n", tasks.len()));
                out.push_str(&crate::ops::task_list_text(tasks, all));
            }
        }
        out
    }
}

/// The goal of the round, its open tasks and how far it is.
fn round_text(round: &Round, open: Vec<Task>, all: &[Task], now: u64) -> String {
    let (inside, outside): (Vec<Task>, Vec<Task>) = open.into_iter().partition(|t| round.has(t));
    let mut out = format!(
        "Round open since {}: {}\n{} of {} task(s) still open. New tasks are stored as findings until `sb orchestrate --close`.\n",
        round.opened,
        round.goal,
        inside.len(),
        round.tasks.len()
    );
    let none_left = inside.is_empty();
    let groups = groups(inside, all, now);
    out.push_str(&groups.text(all));
    if none_left {
        out.push_str("\nThe round is complete: no task of it is open.\n");
    } else if !groups.moving() {
        out.push_str("\nThe round is complete: the tasks left cannot go on without the owner.\n");
    }
    if !outside.is_empty() {
        out.push_str(&format!(
            "\nNot in this round, leave them alone: {}\n",
            outside.len()
        ));
        out.push_str(&crate::ops::task_list_text(&outside, all));
    }
    out
}

/// Text for `sb orchestrate`.
pub(crate) fn text(dossier: &Dossier) -> Result<String> {
    let all = dossier.tasks()?;
    crate::store::validate_graph(&all)?;
    let now = crate::date::now_secs();
    let mut open: Vec<Task> = all.iter().filter(|t| t.is_open()).cloned().collect();
    crate::ops::sort_open(&mut open);
    let findings = match dossier.finding_count()? {
        0 => String::new(),
        n => format!("\nFindings stored, not part of the work: {n} (`sb finding list`)\n"),
    };
    let mut out = match dossier.round()? {
        Some(round) => round_text(&round, open, &all, now),
        None if open.is_empty() => {
            return Ok(format!(
                "No open tasks in {}. Nothing to orchestrate.\n{findings}",
                dossier.meta.identity
            ));
        }
        None => {
            format!("{} open task(s) in {}\n", open.len(), dossier.meta.identity)
                + &groups(open, &all, now).text(&all)
        }
    };
    out.push_str(&findings);
    out.push('\n');
    out.push_str(crate::guide::ORCHESTRATE);
    Ok(out)
}
