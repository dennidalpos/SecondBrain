//! Findings: problems seen along the way that nobody asked to solve now. They are files like
//! tasks, in `findings/` beside `tasks/`, and share the numbers of the tasks: a finding keeps its
//! number when it becomes a task, and a task when it becomes a finding.
//!
//! In the front matter `status: done` means dropped, `found_in` is the task it was seen in and
//! `stops` the reason why the work cannot go on without it.

use crate::date;
use crate::store::{Dossier, bind_blockers, file_name, task_files_in, unique_token};
use crate::task::{Status, Task};
use anyhow::{Context as _, Result, anyhow, bail};
use serde_json::{Value, json};
use std::fs;
use std::path::PathBuf;

const FOUND_IN: &str = "found_in";
const STOPS: &str = "stops";

/// The only reasons for a finding to interrupt the work, with the text shown for each.
const REASONS: &[(&str, &str)] = &[
    ("task", "the task cannot be completed"),
    ("build", "the build is broken"),
    ("data", "data is lost"),
    ("security", "this round introduced a security hole"),
];

/// The values of `--stops`.
pub(crate) const STOP_VALUES: &[&str] = &["task", "build", "data", "security"];

/// What a new finding says beside its title.
#[derive(Default)]
pub(crate) struct Details {
    pub body: String,
    pub found_in: Option<u32>,
    pub stops: Option<String>,
    pub by: Option<String>,
}

fn field<'a>(finding: &'a Task, name: &str) -> Option<&'a str> {
    finding
        .extra
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.as_str())
}

fn set_field(finding: &mut Task, name: &str, value: &str) {
    finding.extra.retain(|(key, _)| key != name);
    finding.extra.push((name.to_string(), value.to_string()));
}

fn reason(value: &str) -> Result<&'static str> {
    REASONS
        .iter()
        .find(|(name, _)| *name == value)
        .map(|(_, text)| *text)
        .ok_or_else(|| anyhow!("stops must be one of {}", STOP_VALUES.join(", ")))
}

impl Dossier {
    pub fn findings_dir(&self) -> PathBuf {
        self.dir.join("findings")
    }

    /// Every finding with its file, dropped ones included, sorted by number.
    pub fn finding_files(&self) -> Result<Vec<(PathBuf, Task)>> {
        task_files_in(&self.findings_dir())
    }

    /// Every finding, dropped ones included, sorted by number.
    pub fn findings(&self) -> Result<Vec<Task>> {
        Ok(self.finding_files()?.into_iter().map(|(_, f)| f).collect())
    }

    /// How many findings are stored and not dropped.
    pub(crate) fn finding_count(&self) -> Result<usize> {
        Ok(self.findings()?.iter().filter(|f| f.is_open()).count())
    }

    pub fn finding(&self, id: u32) -> Result<Task> {
        Ok(self.finding_file(id)?.1)
    }

    fn finding_file(&self, id: u32) -> Result<(PathBuf, Task)> {
        let mut found: Vec<_> = self
            .finding_files()?
            .into_iter()
            .filter(|(_, f)| f.id == id)
            .collect();
        match (found.pop(), found.is_empty()) {
            (Some(one), true) => Ok(one),
            (Some(_), false) => bail!("finding #{id} is ambiguous; run `sb doctor`"),
            (None, _) => bail!("no finding #{id} in {}", self.meta.identity),
        }
    }

    /// Writes `finding` to a new file. The caller holds the lock.
    pub(crate) fn store_finding_locked(&self, finding: &Task) -> Result<()> {
        let path = self.findings_dir().join(file_name(finding));
        crate::store::write_atomic(&path, &finding.to_markdown())
    }

    pub(crate) fn add_finding(&self, title: &str, details: &Details) -> Result<Task> {
        if title.trim().is_empty() {
            bail!("the title of the finding is empty");
        }
        self.with_lock(|| {
            let mut finding = Task::new(self.next_id()?, title, &date::today());
            finding.key = Some(unique_token());
            finding.body = details.body.trim().to_string();
            if let Some(id) = details.found_in {
                if !self
                    .tasks()?
                    .iter()
                    .chain(&self.archived_tasks()?)
                    .any(|t| t.id == id)
                {
                    bail!("no task #{id} in {}", self.meta.identity);
                }
                set_field(&mut finding, FOUND_IN, &id.to_string());
            }
            if let Some(stops) = &details.stops {
                reason(stops)?;
                set_field(&mut finding, STOPS, stops);
            }
            if let Some(by) = details.by.as_deref().and_then(crate::actor::normalize) {
                finding.created_by = Some(by.clone());
                finding.updated_by = Some(by);
            }
            self.store_finding_locked(&finding)?;
            Ok(finding)
        })
    }

    /// Turns an open task that nobody works on, and that no open task waits for, into a finding.
    pub(crate) fn move_to_findings_by(&self, id: u32, by: &str) -> Result<Task> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let tasks = self.tasks()?;
            let mut task = tasks
                .iter()
                .find(|t| t.id == id)
                .cloned()
                .ok_or_else(|| self.no_task(id))?;
            if !matches!(task.status, Status::Todo | Status::Blocked) {
                bail!(
                    "task #{id} is {}; only a task that is todo or blocked can become a finding",
                    task.status
                );
            }
            if let Some(other) = tasks
                .iter()
                .find(|t| t.is_open() && t.blocked_by.contains(&id))
            {
                bail!(
                    "task #{} waits for #{id}; change its blockers first",
                    other.id
                );
            }
            let (path, _) = self
                .task_files()?
                .into_iter()
                .find(|(_, t)| t.key == task.key)
                .ok_or_else(|| self.no_task(id))?;
            let dest = self.renamed(&path, self.findings_dir())?;
            task.status = Status::Todo;
            task.updated = date::today();
            task.updated_by = Some(actor);
            crate::store::write_atomic(&dest, &task.to_markdown())?;
            Ok(task)
        })
    }

    /// Makes a finding, also a dropped one, a task with the same number, text and evidence. One
    /// that stops the work joins the open round; any other waits outside it.
    /// Returns the task and whether it joined a round.
    pub(crate) fn promote_finding_by(
        &self,
        id: u32,
        stops: Option<&str>,
        by: &str,
    ) -> Result<(Task, bool)> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let (path, mut task) = self.finding_file(id)?;
            if let Some(stops) = stops {
                reason(stops)?;
                set_field(&mut task, STOPS, stops);
            }
            // A blocker that was archived meanwhile is done; one that is a finding is not.
            let tasks = self.tasks()?;
            let findings = self.findings()?;
            let mut blockers = Vec::new();
            for key in &task.blocker_keys {
                if let Some(blocker) = tasks.iter().find(|t| t.key.as_ref() == Some(key)) {
                    blockers.push(blocker.id);
                } else if let Some(f) = findings
                    .iter()
                    .find(|f| f.is_open() && f.key.as_ref() == Some(key))
                {
                    bail!("#{id} waits for finding #{}; promote that one first", f.id);
                }
            }
            task.blocked_by = blockers;
            bind_blockers(&mut task, &tasks)?;
            task.status = Status::Todo;
            task.updated = date::today();
            task.updated_by = Some(actor);

            let round = self.round()?;
            let dest = self.renamed(&path, self.tasks_dir())?;
            crate::store::write_atomic(&dest, &task.to_markdown())?;
            let joined = match (round, &task.key) {
                // It was in the round before it became a finding.
                (Some(round), _) if round.has(&task) => true,
                (Some(mut round), Some(key)) if field(&task, STOPS).is_some() => {
                    round.tasks.push(key.clone());
                    self.save_round_locked(&round)?;
                    true
                }
                _ => false,
            };
            Ok((task, joined))
        })
    }

    pub(crate) fn drop_finding_by(&self, id: u32, by: &str) -> Result<Task> {
        let actor = crate::actor::normalize(by).unwrap_or_else(|| crate::actor::DEFAULT.into());
        self.with_lock(|| {
            let (path, mut finding) = self.finding_file(id)?;
            if !finding.is_open() {
                bail!("finding #{id} is dropped already");
            }
            finding.status = Status::Done;
            finding.updated = date::today();
            finding.updated_by = Some(actor);
            crate::store::write_atomic(&path, &finding.to_markdown())?;
            Ok(finding)
        })
    }

    /// Moves a file to `folder` under the same name, and never over another file.
    pub(crate) fn renamed(&self, path: &std::path::Path, folder: PathBuf) -> Result<PathBuf> {
        let name = path
            .file_name()
            .ok_or_else(|| anyhow!("the file has no name: {}", path.display()))?;
        let dest = folder.join(name);
        if dest.exists() {
            bail!(
                "{} already exists; compare it with {}",
                dest.display(),
                path.display()
            );
        }
        fs::create_dir_all(&folder).with_context(|| format!("creating {}", folder.display()))?;
        fs::rename(path, &dest).with_context(|| format!("moving {}", path.display()))?;
        Ok(dest)
    }

    /// The error for a number that is not a task; it says so when it is a finding.
    pub(crate) fn no_task(&self, id: u32) -> anyhow::Error {
        if self
            .findings()
            .is_ok_and(|all| all.iter().any(|f| f.id == id))
        {
            anyhow!("#{id} is a finding, not a task; read it with `sb finding show {id}`")
        } else {
            anyhow!("no task #{id} in {}", self.meta.identity)
        }
    }
}

/// One line: `#12 finding Title`.
pub(crate) fn summary(finding: &Task) -> String {
    let dropped = if finding.is_open() { "" } else { " (dropped)" };
    format!("#{} finding{dropped} {}", finding.id, finding.title)
}

pub(crate) fn list(d: &Dossier, all: bool) -> Result<Vec<Task>> {
    let mut findings = d.findings()?;
    findings.retain(|f| all || f.is_open());
    // The ones that stop the work first.
    findings.sort_by_key(|f| (field(f, STOPS).is_none(), f.id));
    Ok(findings)
}

pub(crate) fn list_text(findings: &[Task]) -> String {
    if findings.is_empty() {
        return "No findings.\n".into();
    }
    findings
        .iter()
        .map(|f| {
            let mut line = format!("#{}  {}  {}", f.id, f.created, f.title);
            if let Some(id) = field(f, FOUND_IN) {
                line.push_str(&format!(" · found in #{id}"));
            }
            if let Some(stops) = field(f, STOPS) {
                line.push_str(&format!(" · stops the work: {}", reason_text(stops)));
            }
            if !f.is_open() {
                line.push_str(" · dropped");
            }
            line + "\n"
        })
        .collect()
}

/// The text of a reason; one written by hand in the file is shown as it is.
fn reason_text(value: &str) -> &str {
    reason(value).unwrap_or(value)
}

pub(crate) fn text(finding: &Task) -> String {
    let created = match &finding.created_by {
        Some(by) => format!("{} (by {by})", finding.created),
        None => finding.created.clone(),
    };
    let updated = match &finding.updated_by {
        Some(by) => format!("{} (by {by})", finding.updated),
        None => finding.updated.clone(),
    };
    let mut s = format!("{}\n\nCreated: {created}\n", summary(finding));
    s.push_str(&format!("Updated: {updated}\n"));
    if let Some(id) = field(finding, FOUND_IN) {
        s.push_str(&format!("Found in: #{id}\n"));
    }
    if let Some(stops) = field(finding, STOPS) {
        s.push_str(&format!("Stops the work: {}\n", reason_text(stops)));
    }
    if !finding.body.is_empty() {
        s.push_str(&format!("\n{}\n", finding.body));
    }
    s
}

pub(crate) fn to_json(findings: &[Task]) -> Value {
    findings
        .iter()
        .map(|f| {
            json!({
                "id": f.id,
                "title": f.title,
                "dropped": !f.is_open(),
                "found_in": field(f, FOUND_IN).and_then(|id| id.parse::<u32>().ok()),
                "stops": field(f, STOPS),
                "created": f.created,
                "updated": f.updated,
                "body": f.body,
            })
        })
        .collect()
}

/// The answer to a new task: created, or stored as a finding because a round is open.
pub(crate) fn created_text(task: &Task, stored: bool) -> String {
    if stored {
        format!(
            "Stored as finding #{}, not as a task: {}\nA round of `sb orchestrate` is open and its list of tasks is closed. The owner can make it a task with `sb finding promote {}`.\n",
            task.id, task.title, task.id
        )
    } else {
        format!("Created {}\n", task.summary())
    }
}

pub(crate) fn promoted_text(task: &Task, joined: bool, round_open: bool) -> String {
    let place = match (joined, round_open) {
        (true, _) => "It is part of the open round.\n",
        (false, true) => "It is not part of the open round and waits for the next one.\n",
        (false, false) => "",
    };
    format!("Promoted {}\n{place}", task.summary())
}
