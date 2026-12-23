//! `sb orchestrate`: the open tasks, grouped by what they need, and the guide that makes the
//! agent of the current chat their coordinator. It only reads; the agent does the rest.

use crate::store::{Dossier, is_ready};
use crate::task::Task;
use anyhow::Result;

/// Every open task once, in the order the coordinator looks at them.
struct Groups {
    ready: Vec<Task>,
    prepare: Vec<Task>,
    claimed: Vec<Task>,
    waiting: Vec<Task>,
}

fn groups(all: &[Task], now: u64) -> Groups {
    let mut open: Vec<Task> = all.iter().filter(|t| t.is_open()).cloned().collect();
    crate::ops::sort_open(&mut open);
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

/// Text for `sb orchestrate`.
pub(crate) fn text(dossier: &Dossier) -> Result<String> {
    let all = dossier.tasks()?;
    crate::store::validate_graph(&all)?;
    let groups = groups(&all, crate::date::now_secs());
    let sections = [
        ("Ready", &groups.ready),
        ("To prepare with the owner", &groups.prepare),
        ("Claimed by an agent or a person", &groups.claimed),
        (
            "Waiting (another task, a blocker, or work in progress without a claim)",
            &groups.waiting,
        ),
    ];
    let open: usize = sections.iter().map(|(_, tasks)| tasks.len()).sum();
    if open == 0 {
        return Ok(format!(
            "No open tasks in {}. Nothing to orchestrate.\n",
            dossier.meta.identity
        ));
    }
    let mut out = format!("{open} open task(s) in {}\n", dossier.meta.identity);
    for (title, tasks) in sections {
        if !tasks.is_empty() {
            out.push_str(&format!("\n{title}: {}\n", tasks.len()));
            out.push_str(&crate::ops::task_list_text(tasks, &all));
        }
    }
    out.push('\n');
    out.push_str(crate::guide::ORCHESTRATE);
    Ok(out)
}
