//! The open round of `sb orchestrate`: a goal in the words of the owner and a closed list of
//! tasks. While it is open every new task becomes a finding. It lasts until it is closed, also
//! when the session that opened it ends. It belongs to this machine: `runs/` is never synced.

use crate::store::{Dossier, read_optional, write_atomic};
use crate::task::{Task, one_line};
use anyhow::{Context as _, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Round {
    pub goal: String,
    pub opened: String,
    /// The stable keys of its tasks, because a sync can change a number.
    pub tasks: Vec<String>,
}

impl Round {
    pub(crate) fn has(&self, task: &Task) -> bool {
        task.key
            .as_ref()
            .is_some_and(|key| self.tasks.contains(key))
    }
}

impl Dossier {
    fn round_path(&self) -> PathBuf {
        self.dir.join("runs").join("round.json")
    }

    /// The open round. A file that cannot be read is an error: taken for no round, it would
    /// open the list again.
    pub(crate) fn round(&self) -> Result<Option<Round>> {
        let path = self.round_path();
        read_optional(&path)?
            .map(|text| {
                serde_json::from_str(&text).with_context(|| {
                    format!(
                        "reading the open round in {}; close it with `sb orchestrate --close`",
                        path.display()
                    )
                })
            })
            .transpose()
    }

    pub(crate) fn save_round_locked(&self, round: &Round) -> Result<()> {
        write_atomic(
            &self.round_path(),
            &(serde_json::to_string_pretty(round)? + "\n"),
        )
    }

    /// Opens a round with the open tasks `ids`, or with all of them.
    pub(crate) fn start_round(&self, goal: &str, ids: Option<&[u32]>) -> Result<Round> {
        let goal = one_line(goal);
        if goal.is_empty() {
            bail!("say the goal of the round in one sentence");
        }
        self.with_lock(|| {
            if let Some(round) = self.round()? {
                bail!(
                    "a round is open since {}: {}. Go on with it (`sb orchestrate`) or close it (`sb orchestrate --close`)",
                    round.opened,
                    round.goal
                );
            }
            let open: Vec<Task> = self.tasks()?.into_iter().filter(Task::is_open).collect();
            let chosen: Vec<&Task> = match ids {
                None => open.iter().collect(),
                Some(ids) => ids
                    .iter()
                    .map(|id| {
                        open.iter()
                            .find(|t| t.id == *id)
                            .ok_or_else(|| anyhow!("no open task #{id} in {}", self.meta.identity))
                    })
                    .collect::<Result<_>>()?,
            };
            if chosen.is_empty() {
                bail!("a round needs at least one open task");
            }
            let round = Round {
                goal,
                opened: crate::date::today(),
                tasks: chosen.iter().filter_map(|t| t.key.clone()).collect(),
            };
            self.save_round_locked(&round)?;
            Ok(round)
        })
    }

    /// Closes the open round, also one whose file is damaged. Its tasks stay as they are.
    pub(crate) fn close_round(&self) -> Result<()> {
        self.with_lock(|| {
            let path = self.round_path();
            match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    bail!("no round is open in {}", self.meta.identity)
                }
                Err(e) => Err(e).with_context(|| format!("removing {}", path.display())),
            }
        })
    }
}

pub(crate) fn started_text(round: &Round) -> String {
    format!(
        "Round opened with {} task(s): {}\nUntil it is closed every new task is stored as a finding. Go on with `sb orchestrate`, close it with `sb orchestrate --close`.\n",
        round.tasks.len(),
        round.goal
    )
}

pub(crate) fn closed_text(d: &Dossier) -> Result<String> {
    let open = d.tasks()?.iter().filter(|t| t.is_open()).count();
    let findings = d.finding_count()?;
    Ok(format!(
        "Round closed. {open} open task(s), {findings} finding(s) stored (`sb finding list`).\n"
    ))
}

/// The lines about findings and the open round for an overview; empty when there is neither.
pub(crate) fn overview(d: &Dossier) -> Result<String> {
    let mut s = String::new();
    if let Some(round) = d.round()? {
        s.push_str(&format!(
            "Round open since {}: {} (new tasks become findings; see `sb orchestrate`)\n",
            round.opened, round.goal
        ));
    }
    let findings = d.finding_count()?;
    if findings > 0 {
        s.push_str(&format!(
            "Findings stored: {findings} (`sb finding list`)\n"
        ));
    }
    Ok(s)
}
