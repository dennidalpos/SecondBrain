//! `sb run`: works through a repository's open tasks with bounded review and correction rounds.
//!
//! Safety model: the run happens on its own `sb/run-*` branch created from a clean tree;
//! agents may edit files and run only the programs a task names (its acceptance command, the
//! handoff **Commands** and `--allow-cmd`) in Claude Code and Gemini CLI, or inside the Codex
//! sandbox; they never commit or push;
//! `sb` commits each task's changes locally and never pushes. A task whose programs are not
//! on the PATH is skipped before it starts. The person reviews and merges the branch.
//!
//! The allowed list limits only the agent's own shell tool. Programs taken from a task never
//! include shells, interpreters or wrappers (`sh`, `python`, `env`, ...), which would run
//! anything, unless the owner passes them with `--allow-cmd`; `git` taken from a task is
//! limited to `git status`, `git diff`, `git log` and `git show`. This is best effort, not a
//! sandbox: a build tool a task names (`cargo run`, `npm exec`, `make`) can still run code, and
//! Git runs what `.git/config` configures. The list does not apply to the acceptance command,
//! which `sb` itself runs through the system shell, nor to Git hooks or anything else the
//! repository configures.
//!
//! `--sandbox` adds real isolation where the agent offers it: the agent and everything it starts
//! run in its OS sandbox, and the steps sb runs itself (acceptance, Git) get no credentials and
//! no network Git transports.

mod agent;
mod cycle;
mod interrupt;
mod process;
mod programs;
mod prompt;
mod sandbox;
mod shell;
mod worktree;

pub use agent::{
    Agent, Choices, DEFAULT_MODEL, KNOWN_AGENTS, choose_count, custom_agent, known_agent,
    provider_choices, resolve_choices, which,
};
use agent::{ask_agent, ask_choice, chosen_effort, chosen_model, with_choices};
pub use programs::{Allowed, Shell, allowed_for, allowed_programs};
pub(crate) use programs::{describe_allowed, describe_commands};
use programs::{gemini_policy, gemini_supports_policy, preflight, with_allowed_policy};
pub use prompt::{Outcome, parse_outcome, prompt};
pub use sandbox::with_sandbox;
use sandbox::{SandboxScope, refuse_sandbox_exclusions};
use worktree::{git_timed, head_unborn, lock_worktree, run_branch_base, worktree_changed};

use crate::date;
use crate::ops;
use crate::store::{Dossier, Home, write_atomic};
use crate::task::{Status, Task, acceptance_command};
use anyhow::{Context as _, Result, anyhow, bail};
use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const BRANCH_PREFIX: &str = "sb/run-";
const QUOTA_HINTS: &[&str] = &[
    "usage limit",
    "hit your limit",
    "reached your limit",
    "out of usage",
    "quota",
    "resource_exhausted",
];

pub struct RunOptions {
    pub agent: Option<String>,
    pub agent_cmd: Option<String>,
    pub task: Option<u32>,
    pub limit: Option<usize>,
    /// Run every ready task (instead of `limit`).
    pub all: bool,
    /// Model and effort for a known agent; asked for in a terminal, required without one.
    pub model: Option<String>,
    pub effort: Option<String>,
    pub timeout_minutes: u64,
    /// Maximum implementation rounds. Zero keeps a single implementation without review.
    pub rounds: Option<u8>,
    /// Extra programs Claude Code and Gemini CLI may run without asking (`--allow-cmd`).
    pub allow_cmd: Vec<String>,
    /// Run acceptance checks in a temporary worktree holding exactly the candidate tree.
    pub isolated_accept: bool,
    /// Run the agent in its OS sandbox and sb's own steps without credentials (`--sandbox`).
    pub sandbox: bool,
    /// Domains the Claude Code sandbox may reach (`--sandbox-allow-domain`).
    pub sandbox_allow_domain: Vec<String>,
    pub dry_run: bool,
}

/// Tasks an unattended run may take now: open, `todo` (or an expired claim), not waiting on a
/// person, every blocker done, not held by someone else. Best first.
pub fn runnable(d: &Dossier, only: Option<u32>, limit: Option<usize>) -> Result<Vec<Task>> {
    if let Some(id) = only {
        let all = d.tasks()?;
        crate::store::validate_graph(&all)?;
        let now = date::now_secs();
        let t = all
            .iter()
            .find(|t| t.id == id)
            .cloned()
            .ok_or_else(|| anyhow!("no task #{id}"))?;
        if t.needs_user {
            bail!("task #{id} needs you, so it cannot run unattended");
        }
        if t.status != Status::Todo && t.status != Status::Doing {
            bail!("task #{id} is {}, not todo", t.status);
        }
        if t.is_claimed(now) {
            bail!(
                "task #{id} is held by {}",
                t.claimed_by.as_deref().unwrap_or("someone")
            );
        }
        if !t.interview_ready() {
            bail!("task #{id} needs a confirmed owner interview; run `sb task prepare {id}`");
        }
        if t.status == Status::Doing && t.claimed_until.is_none() {
            bail!("task #{id} is not ready: {}", crate::store::STARTED_BY_HAND);
        }
        if !crate::store::is_ready(&t, &all, now) {
            bail!("task #{id} is waiting for its blockers");
        }
        return Ok(vec![t]);
    }
    let mut tasks = d.ready_tasks()?;
    if let Some(n) = limit {
        tasks.truncate(n);
    }
    Ok(tasks)
}

/// Whether `sb run` can check the acceptance command of the task as a whole.
fn checkable(t: &Task) -> Result<()> {
    acceptance_command(t.accept.as_deref().unwrap_or_default()).map(|_| ())
}

fn tail(text: &str, chars: usize) -> &str {
    let start = text
        .char_indices()
        .rev()
        .nth(chars)
        .map_or(0, |(index, ch)| index + ch.len_utf8());
    &text[start..]
}

/// Lets [`run`] handle Ctrl+C and stop signals: it stops the agent, gives the task back and
/// ends with the exit code of the signal. For the `sb` program only.
pub fn handle_signals() {
    interrupt::enable();
}

/// Runs the selected tasks; `progress` receives one line per step as it happens.
pub fn run(
    home: &Home,
    cwd: &Path,
    opts: RunOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<String> {
    run_tasks(home, cwd, opts, progress).map_err(|error| {
        if error.is::<interrupt::Interrupted>() {
            let text = format!("Run stopped: {error:#}");
            return interrupted_exit(text);
        }
        error
    })
}

fn interrupted_exit(text: String) -> anyhow::Error {
    crate::cli::Exit {
        code: interrupt::exit_code(),
        text,
    }
    .into()
}

/// Gives the task of an interrupted run back: it can start again, and its edits stay. Returns
/// what the summary says and whether there are edits.
fn give_back(
    d: &Dossier,
    root: &Path,
    claim: &Task,
    agent: &str,
    log: &Path,
    error: Option<&anyhow::Error>,
    timeout: Duration,
) -> Result<(String, bool)> {
    let _shield = interrupt::shield();
    let edits = worktree_changed(root, timeout).unwrap_or(true);
    let mut detail = format!(
        "{}; {}",
        interrupt::Interrupted,
        if edits {
            "changes are left in the worktree"
        } else {
            "no file changed"
        }
    );
    if let Some(error) = error.filter(|error| !error.is::<interrupt::Interrupted>()) {
        detail.push_str(&format!(" ({error:#})"));
    }
    let signature = crate::actor::from_run(agent, None);
    d.finish_owned_claim(claim, |task| {
        task.status = Status::Todo;
        task.updated_by = Some(signature.clone());
        task.body = note(&task.body, agent, &detail, log.is_file().then_some(log));
        Ok(())
    })
    .with_context(|| format!("{detail}; giving the task back"))?;
    Ok((detail, edits))
}

fn run_tasks(
    home: &Home,
    cwd: &Path,
    opts: RunOptions,
    progress: &mut dyn FnMut(&str),
) -> Result<String> {
    // Options that would be ignored are refused before anything is read or changed. The command
    // line refuses them already; these checks are for callers of the library.
    if opts.limit == Some(0) {
        bail!("--limit must be at least 1");
    }
    if opts.task.is_some() && opts.all {
        bail!("--task and --all cannot be used together");
    }
    if opts.task.is_some() && opts.limit.is_some() {
        bail!("--task and --limit cannot be used together");
    }
    if opts.agent_cmd.is_some() && (opts.model.is_some() || opts.effort.is_some()) {
        bail!("--model and --effort do not apply to --agent-cmd, which chooses its own model");
    }
    let d = home.resolve_repo(None, cwd)?;
    let (root, _) = ops::checkout(cwd)?;
    let root_path = PathBuf::from(&root);
    let custom = opts.agent_cmd.is_some();
    let rounds = opts.rounds.unwrap_or(if custom { 0 } else { 2 });
    if rounds > 10 {
        bail!("--rounds must be between 0 and 10");
    }
    let tasks = runnable(&d, opts.task, None)?;
    let configured_limit = if opts.all { None } else { opts.limit };
    if tasks.is_empty() {
        return Ok(
            "No task can run unattended. Use `sb prepare` for tasks that need an owner interview or input. Nothing to do.\n"
                .into(),
        );
    }
    if opts.dry_run {
        // A dry run asks nothing and needs no model, but refuses what a real run would refuse.
        let named = opts.agent.as_deref().map(str::to_lowercase);
        if let Some(agent) = &named {
            if let Some(model) = &opts.model {
                chosen_model(agent, model)?;
            }
            if let Some(effort) = &opts.effort {
                chosen_effort(agent, effort)?;
            }
        }
        // Without --agent or --agent-cmd the agent is not known yet, so there is nothing to check.
        if opts.sandbox && (custom || named.is_some()) {
            // A stand-in that is never started: the program need not be installed for a dry run.
            let name = named.unwrap_or_default();
            let stand_in = Agent {
                name: name.clone(),
                program: PathBuf::new(),
                args: Vec::new(),
                model: None,
                effort: None,
            };
            with_sandbox(stand_in, &opts.sandbox_allow_domain, custom)?;
            refuse_sandbox_exclusions(&name, &root_path)?;
        }
        // Skipped tasks do not count toward the limit, as in a run.
        let mut checked = Vec::new();
        let mut startable = Vec::new();
        for t in tasks {
            if configured_limit.is_some_and(|limit| startable.len() >= limit) {
                break;
            }
            let found = preflight(&t, &opts.allow_cmd, &root_path);
            if found.skip.is_none() {
                startable.push(t.clone());
            }
            checked.push((t, found));
        }
        let tasks = startable;
        let mut s = format!(
            "{} task(s) would run now, in this order (tasks they unblock follow):\n",
            tasks.len()
        );
        s.push_str(&ops::task_list_text(&tasks, &tasks));
        s.push_str(if custom {
            "Programs each task names (a custom --agent-cmd gets no shell; Codex uses its sandbox instead):\n"
        } else {
            "Programs Claude Code or Gemini CLI may run for each task (Codex uses its sandbox instead):\n"
        });
        for (t, found) in &checked {
            s.push_str(&format!(
                "  #{}: {}\n",
                t.id,
                describe_allowed(&allowed_for(t, &opts.allow_cmd, &root_path))
            ));
            for note in &found.notes {
                s.push_str(&format!("  #{} note: {note}\n", t.id));
            }
            if let Some(why) = &found.skip {
                s.push_str(&format!("  #{} would be skipped: {why}\n", t.id));
            }
        }
        if rounds > 0 {
            s.push_str(&format!(
                "Each task gets up to {rounds} implementation round(s) with separate review.\n"
            ));
        }
        return Ok(s);
    }

    let mut agent = match (&opts.agent_cmd, &opts.agent) {
        (Some(cmd), _) => custom_agent(cmd)?,
        (None, Some(name)) => known_agent(&name.to_lowercase())?,
        (None, None) => ask_agent()?,
    };
    // The queue only starts once the model, the effort and the number of tasks are settled.
    // A custom agent command owns its own model, so only the number of tasks applies to it,
    // and it needs the same explicit choice as a known agent.
    let interactive = std::io::stdin().is_terminal();
    let limit = if custom {
        choose_count(&opts, tasks.len(), interactive, &mut ask_choice)?
    } else {
        let c = resolve_choices(
            &agent.name,
            &opts,
            tasks.len(),
            interactive,
            &mut ask_choice,
        )?;
        agent = with_choices(agent, c.model.as_deref(), c.effort.as_deref());
        c.count
    };
    progress(&format!(
        "Starting with {}, {}",
        agent.label(),
        match limit {
            Some(n) => format!("up to {n} of {} ready task(s)", tasks.len()),
            None => format!("all {} ready task(s)", tasks.len()),
        }
    ));
    if opts.sandbox {
        agent = with_sandbox(agent, &opts.sandbox_allow_domain, custom)?;
        progress(
            "Sandbox: the agent runs in its OS sandbox; acceptance and Git steps run without credentials",
        );
    }
    let _credentials = SandboxScope::enter(opts.sandbox);
    let _signals = interrupt::watch()?;
    let reviewer = (rounds > 0).then(|| cycle::reviewer(agent.clone(), custom));
    let timeout = Duration::from_secs(opts.timeout_minutes.max(1).saturating_mul(60));
    let hook_timeout = timeout.min(HOOK_TIMEOUT);
    let _worktree = lock_worktree(&root_path, hook_timeout)?;
    // sb run needs a commit to branch from, to compare against and to return to.
    if head_unborn(&root_path, hook_timeout)? {
        bail!("the current branch has no commits yet; make a first commit before `sb run`");
    }
    if worktree_changed(&root_path, hook_timeout)? {
        bail!("the working tree has uncommitted changes; commit or stash them before `sb run`");
    }
    let current = git_timed(
        &root_path,
        &["rev-parse", "--abbrev-ref", "HEAD"],
        hook_timeout,
    )?;
    if current == "HEAD" {
        bail!("HEAD is detached; check out a branch before `sb run`");
    }
    // `base` is where the run branch started, for the closing `git log base..branch`.
    let (branch, base) = if current.starts_with(BRANCH_PREFIX) {
        (current.clone(), run_branch_base(&root_path, &current))
    } else {
        let name = format!("{BRANCH_PREFIX}{}", date::stamp());
        // `switch` runs the post-checkout hook.
        git_timed(&root_path, &["switch", "-q", "-c", &name], hook_timeout)
            .map_err(|error| branch_left(&root_path, &name, &current, error, hook_timeout))?;
        progress(&format!("Created branch {name} from {current}"));
        (name, Some(current.clone()))
    };
    let logs = d.dir.join("runs");
    let mut summary = Vec::new();
    let mut stopped_with_edits = false;
    let mut interrupted = false;

    let max = limit.unwrap_or(usize::MAX);
    let mut attempted = Vec::new();
    // Tasks that are skipped before their agent starts do not use up the limit.
    let mut started = 0;
    loop {
        if started >= max {
            break;
        }
        // The queue is recomputed after every task: finishing one can unblock the next.
        let next = if opts.task.is_some() {
            tasks.iter().find(|t| !attempted.contains(&t.key)).cloned()
        } else {
            d.ready_tasks()?
                .into_iter()
                .find(|t| !attempted.contains(&t.key))
        };
        let Some(task) = next else {
            break;
        };
        if interrupt::requested().is_some() {
            summary.push(format!("Stopped: {}.", interrupt::Interrupted));
            interrupted = true;
            break;
        }
        attempted.push(task.key.clone());
        let programs = allowed_programs(&task, &opts.allow_cmd, &root_path);
        if let Some(why) = preflight(&task, &opts.allow_cmd, &root_path).skip {
            progress(&format!("#{} {} skipped: {why}", task.id, task.title));
            summary.push(format!("#{} skipped: {why}", task.id));
            continue;
        }
        let mut policy = None;
        if !custom
            && agent.name == "gemini"
            && !programs.is_empty()
            && gemini_supports_policy(&agent)
        {
            let path = d.dir.join("policies").join(format!("{}.toml", task.id));
            write_atomic(&path, &gemini_policy(&programs))?;
            policy = Some(path);
        }
        let (task_agent, shell) =
            with_allowed_policy(agent.clone(), &programs, custom, policy.as_deref());
        progress(&format!("#{} {} ({})", task.id, task.title, agent.label()));
        let head = git_timed(&root_path, &["rev-parse", "HEAD"], hook_timeout)?;
        let lease = opts
            .timeout_minutes
            .max(1)
            .saturating_mul(if rounds == 0 {
                2
            } else {
                3 * u64::from(rounds)
            })
            .saturating_add(5);
        let signature = crate::actor::from_run(&agent.name, agent.model.as_deref());
        let owner = format!("sb run ({}) {}", agent.name, crate::store::unique_token());
        let t = match d.claim_selected_task_with_actor(&task, &owner, &signature, lease) {
            Ok(t) => t,
            Err(e) => {
                progress(&format!("  skipped: {e}"));
                summary.push(format!("#{} skipped: {e}", task.id));
                continue;
            }
        };
        started += 1;

        let log = logs.join(format!(
            "{}-{}-{}.log",
            date::stamp(),
            t.id,
            crate::store::unique_token()
        ));
        let mut cycle = cycle::Cycle {
            root: &root_path,
            branch: &branch,
            head: &head,
            timeout,
            log: &log,
            progress,
            transcript: String::new(),
            reviewed_tree: None,
            hook_timeout,
            isolated_accept: opts.isolated_accept,
        };
        let result = prompt(&d, &root, &branch, &t, &shell).and_then(|input| {
            cycle.ensure_checkout()?;
            cycle.run(&t, &task_agent, reviewer.as_ref(), rounds, &input)
        });
        // Also when the step ended by itself: a console sends Ctrl+C to the agent as well.
        if interrupt::requested().is_some() {
            let error = result.as_ref().err();
            let (detail, edits) =
                give_back(&d, &root_path, &t, &agent.name, &log, error, hook_timeout)?;
            progress(&format!("  {detail}"));
            summary.push(format!("#{} {detail}", t.id));
            stopped_with_edits = edits;
            interrupted = true;
            break;
        }
        let (outcome, quota) = match result {
            Ok(result) => result,
            Err(error) => {
                let detail = if log.is_file() {
                    format!("Run stopped: {error:#}")
                } else {
                    format!("Could not run the agent: {error:#}")
                };
                d.finish_owned_claim(&t, |task| {
                    task.status = Status::Blocked;
                    task.updated_by = Some(signature.clone());
                    task.body = note(
                        &task.body,
                        &agent.name,
                        &detail,
                        log.is_file().then_some(log.as_path()),
                    );
                    Ok(())
                })
                .with_context(|| format!("{error:#}; recording the run failure"))?;
                return Err(error);
            }
        };
        let (status, needs_user, label) = match &outcome {
            Outcome::Done => (Status::Done, false, "done".to_string()),
            Outcome::Blocked(r) => (Status::Blocked, false, format!("blocked: {r}")),
            Outcome::NeedsUser(r) => (Status::Todo, true, format!("needs you: {r}")),
            Outcome::Failed(r) => (Status::Blocked, false, format!("failed: {r}")),
        };
        if let Err(error) =
            crate::checkpoint::record_for_task(&d, &root_path, Some((t.id, t.status)))
        {
            (cycle.progress)(&format!("  checkpoint unavailable: {error:#}"));
        }
        if cycle.reviewed_tree.is_some() {
            (cycle.progress)("  verifying the reviewed tree before finalizing");
        }
        // Finalizing takes three steps so Git hooks never run while the dossier lock is held:
        // under the lock, confirm the claim and extend its lease to cover the commit; commit
        // without the lock (hooks and signing have a deadline); take the lock again and record
        // the outcome only if the claim is still the one extended here.
        let window = hook_timeout
            .as_secs()
            .div_ceil(60)
            .saturating_mul(COMMIT_STEPS)
            .saturating_add(5);
        let claim = d.update_task(t.id, |task| {
            if !holds_claim(task, &t) {
                bail!(
                    "task #{} is no longer owned by this run; its changes are left in the worktree",
                    t.id
                );
            }
            let until = date::now_secs().saturating_add(window.saturating_mul(60));
            task.claimed_until = Some(until.max(task.claimed_until.unwrap_or(0)));
            task.updated_by = Some(signature.clone());
            Ok(())
        })?;
        let staged = (|| -> Result<Staged> {
            cycle.ensure_checkout()?;
            let changed = worktree_changed(&root_path, hook_timeout)?;
            // The owner's decision is read again right before committing.
            let current = d.task(t.id)?;
            if !holds_claim(&current, &claim) {
                bail!(
                    "task #{} is no longer owned by this run; its changes are left in the worktree",
                    t.id
                );
            }
            let scope_changed = !current.interview_ready()
                || current.interview_revision() != claim.interview_revision();
            let held_for_review = changed && reviewer.is_some() && outcome != Outcome::Done;
            let held_for_owner = changed
                && (scope_changed
                    || !claim.interview_allows_commit()
                    || !current.interview_allows_commit());
            // `git status` also names edits inside a submodule, which no commit here can hold.
            let unrecorded = changed
                && !held_for_owner
                && !held_for_review
                && cycle.candidate_tree()?
                    == git_timed(&root_path, &["rev-parse", "HEAD^{tree}"], hook_timeout)?;
            let mut reviewed_tree_changed = false;
            // Hooks and signing can take minutes: ask again right before the branch moves.
            let still_allowed = || -> Result<()> {
                let now = d.task(t.id)?;
                if !holds_claim(&now, &claim)
                    || !now.interview_ready()
                    || now.interview_revision() != claim.interview_revision()
                    || !now.interview_allows_commit()
                {
                    bail!(
                        "the claim or the owner's commit authorization changed while the commit hooks ran; no commit was kept"
                    );
                }
                Ok(())
            };
            let commit = if changed && !held_for_owner && !held_for_review && !unrecorded {
                let subject = if outcome == Outcome::Done {
                    format!("Complete sb task #{}", t.id)
                } else {
                    format!("Not done: sb task #{}", t.id)
                };
                // Reasons and check output can hold private text: they stay in the dossier.
                let word = match &outcome {
                    Outcome::Done => "done",
                    Outcome::Blocked(_) => "blocked",
                    Outcome::NeedsUser(_) => "needs you",
                    Outcome::Failed(_) => "failed",
                };
                let body = format!("sb run with {}: {word}", agent.commit_label());
                if let Some(tree) = cycle.reviewed_tree.as_deref() {
                    let result = cycle.commit_reviewed(tree, &subject, &body, &still_allowed)?;
                    reviewed_tree_changed = result.is_none();
                    result
                } else {
                    let before = git_timed(&root_path, &["rev-parse", "HEAD"], hook_timeout)?;
                    git_timed(&root_path, &["add", "-A"], hook_timeout)?;
                    let made = git_timed(
                        &root_path,
                        &["commit", "-q", "-m", &subject, "-m", &body],
                        hook_timeout,
                    );
                    let _shield = interrupt::shield();
                    if let Err(error) = made {
                        // A commit interrupted in its last hook is made all the same.
                        let head = ["rev-parse", "HEAD"];
                        if interrupt::requested().is_none()
                            || git_timed(&root_path, &head, hook_timeout)? == before
                        {
                            return Err(error);
                        }
                    }
                    if let Err(error) = still_allowed() {
                        // `git commit` moves the branch itself; take the commit back and keep
                        // its changes staged in the worktree.
                        if let Err(reset) = git_timed(
                            &root_path,
                            &["reset", "-q", "--soft", &before],
                            hook_timeout,
                        ) {
                            let made = git_timed(
                                &root_path,
                                &["rev-parse", "--short", "HEAD"],
                                hook_timeout,
                            )
                            .unwrap_or_else(|_| "the new commit".into());
                            return Err(error.context(format!(
                                "commit {made} is still on {branch} and must be removed by hand (git reset --soft {before}): {reset:#}"
                            )));
                        }
                        return Err(error);
                    }
                    Some(git_timed(
                        &root_path,
                        &["rev-parse", "--short", "HEAD"],
                        hook_timeout,
                    )?)
                }
            } else {
                if !changed && let Some(tree) = cycle.reviewed_tree.as_deref() {
                    reviewed_tree_changed =
                        git_timed(&root_path, &["rev-parse", "HEAD^{tree}"], hook_timeout)? != tree;
                }
                None
            };
            // The commit is made: a failing status check must not report it as lost.
            let _shield = interrupt::shield();
            let more_edits =
                commit.is_some() && worktree_changed(&root_path, hook_timeout).unwrap_or(true);
            Ok(Staged {
                held_for_review,
                held_for_owner,
                scope_changed,
                reviewed_tree_changed,
                unrecorded,
                commit,
                more_edits,
            })
        })();
        let staged = match staged {
            Ok(staged) => staged,
            Err(error) if interrupt::requested().is_some() => {
                let error = Some(&error);
                let (detail, edits) = give_back(
                    &d,
                    &root_path,
                    &claim,
                    &agent.name,
                    &log,
                    error,
                    hook_timeout,
                )?;
                progress(&format!("  {detail}"));
                summary.push(format!("#{} {detail}", t.id));
                stopped_with_edits = edits;
                interrupted = true;
                break;
            }
            Err(error) => {
                // A rejected hook, a failed signature or an old Git must not leave the task
                // claimed by a run that is about to stop.
                let detail =
                    format!("Commit step failed, changes are left in the worktree: {error:#}");
                d.finish_owned_claim(&claim, |task| {
                    task.status = Status::Blocked;
                    task.needs_user = true;
                    task.updated_by = Some(signature.clone());
                    task.body = note(
                        &task.body,
                        &agent.name,
                        &detail,
                        log.is_file().then_some(log.as_path()),
                    );
                    Ok(())
                })
                .with_context(|| format!("{error:#}; recording the commit failure"))?;
                return Err(error.context(format!(
                    "task #{} could not be committed and is now blocked",
                    t.id
                )));
            }
        };
        let finished = d.finish_owned_claim(&claim, |task| {
            task.updated_by = Some(signature.clone());
            let scope_changed = staged.scope_changed
                || !task.interview_ready()
                || task.interview_revision() != claim.interview_revision();
            let held_with_edits =
                staged.held_for_owner
                    || staged.held_for_review
                    || staged.reviewed_tree_changed
                    || staged.unrecorded;
            task.status = if scope_changed
                || staged.reviewed_tree_changed
                || ((staged.held_for_owner || staged.unrecorded) && status == Status::Done)
            {
                Status::Todo
            } else {
                status
            };
            task.needs_user |= needs_user || held_with_edits || scope_changed;
            let detail = match &staged.commit {
                Some(c) if scope_changed => format!(
                    "needs you: task scope changed during the run; commit {c} on {branch} was made before the change was seen"
                ),
                Some(c) => format!("{label}; commit {c} on {branch}"),
                None if scope_changed => {
                    "needs you: task scope changed during the run; confirm the interview again"
                        .into()
                }
                None if staged.reviewed_tree_changed => {
                    "needs you: the checkout or index changed after review; no commit was made"
                        .into()
                }
                None if staged.held_for_owner && outcome == Outcome::Done => {
                    "needs you: local commits were not authorized; changes left uncommitted".into()
                }
                None if staged.held_for_owner => format!(
                    "{label}; local commits were not authorized, changes left uncommitted"
                ),
                None if staged.unrecorded => {
                    let what = "the only changes are inside a submodule, where sb makes no commit; they are left there";
                    if outcome == Outcome::Done {
                        format!("needs you: {what}")
                    } else {
                        format!("{label}; {what}")
                    }
                }
                None if staged.held_for_review => {
                    format!("{label}; changes left uncommitted pending review")
                }
                None => format!("{label}; no file changed"),
            };
            task.body = note(&task.body, &agent.name, &detail, Some(&log));
            Ok((detail, task.status, held_with_edits || staged.more_edits))
        });
        let (detail, final_status, stop_queue) = match (finished, &staged.commit) {
            (Ok(finished), _) => finished,
            (Err(error), Some(c)) => {
                bail!(
                    "{error:#}; commit {c} was made on {branch}, but the task record was left unchanged"
                )
            }
            (Err(error), None) => return Err(error),
        };
        if let Err(error) =
            crate::checkpoint::record_for_task(&d, &root_path, Some((t.id, final_status)))
        {
            progress(&format!("  checkpoint unavailable: {error:#}"));
        }

        let line = format!("#{} {}", t.id, detail);
        progress(&format!("  {detail}"));
        summary.push(line);
        if stop_queue {
            stopped_with_edits = true;
            summary.push("Stopped: review the retained changes before resuming the queue.".into());
            break;
        }
        if quota {
            summary.push("Stopped: the agent's output looks like a usage limit.".into());
            break;
        }
    }

    let mut s = format!(
        "\nRun {} on branch {branch} (nothing pushed):\n",
        if interrupted { "stopped" } else { "finished" }
    );
    for l in &summary {
        s.push_str(&format!("- {l}\n"));
    }
    if stopped_with_edits {
        s.push_str("Inspect the retained edits with `git status` and `git diff HEAD`. ");
    } else {
        s.push_str(&match &base {
            Some(base) => {
                format!("Review with `git log {base}..{branch}`, then merge or delete the branch. ")
            }
            None => format!(
                "Review the commits with `git log {branch}`, then merge or delete the branch. "
            ),
        });
    }
    s.push_str(&format!("Logs: {}\n", logs.display()));
    if interrupted {
        return Err(interrupted_exit(s));
    }
    Ok(s)
}

/// The error of a failed `git switch -c`. A failing or stopped post-checkout hook does not undo
/// the switch: the message then names the new branch and the way back.
fn branch_left(
    root: &Path,
    branch: &str,
    previous: &str,
    error: anyhow::Error,
    timeout: Duration,
) -> anyhow::Error {
    let _shield = interrupt::shield();
    let head = git_timed(root, &["symbolic-ref", "--short", "-q", "HEAD"], timeout);
    if !head.is_ok_and(|head| head == branch) {
        return error;
    }
    error.context(format!(
        "the new branch {branch} is checked out, but Git reported a failure, for example of the post-checkout hook, so no task was started. Go back with `git switch {previous}` and `git branch -d {branch}`, or fix the cause and run `sb run` again to use the branch"
    ))
}

/// Longest a single Git step of the commit (a hook, signing) may take.
const HOOK_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Git steps of a commit that can each take up to the hook timeout.
const COMMIT_STEPS: u64 = 6;

/// What the commit step did, recorded in the task afterwards.
struct Staged {
    held_for_review: bool,
    held_for_owner: bool,
    scope_changed: bool,
    reviewed_tree_changed: bool,
    /// The worktree changed, but a commit would hold nothing of it.
    unrecorded: bool,
    commit: Option<String>,
    more_edits: bool,
}

/// Whether `task` still carries exactly the claim `claim` was taken with.
fn holds_claim(task: &Task, claim: &Task) -> bool {
    task.key == claim.key
        && task.status == Status::Doing
        && task.is_claimed(date::now_secs())
        && task.claimed_by == claim.claimed_by
        && task.claimed_until == claim.claimed_until
}

fn note(body: &str, agent: &str, detail: &str, log: Option<&Path>) -> String {
    let mut entry = format!("## sb run {} ({agent})\n\n{detail}.", date::today());
    if let Some(log) = log {
        entry.push_str(&format!(" Log: {}", log.display()));
    }
    if body.trim().is_empty() {
        entry
    } else {
        format!("{}\n\n{entry}", body.trim_end())
    }
}
