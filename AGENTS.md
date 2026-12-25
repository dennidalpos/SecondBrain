# Repository instructions: SecondBrain

SecondBrain is a single Rust binary, `sb`, in `cli/`. Everything else in the repository is documentation, CI and agent skills.

## Layout
- [README.md](README.md) contains the quick start, [COMMANDS.md](COMMANDS.md) the complete command reference, and [cli/README.md](cli/README.md) the workflows and MCP setup.
- [cli/src/](cli/src/) contains the Rust CLI, persistence, task runner, sync, publication scanner and MCP server. The parts of a large module, such as `run.rs`, `kb.rs`, `mcp_install.rs` or `executable.rs`, are in the folder of the same name, each with its own unit tests; the module file declares them and exports what the rest of the program uses.
- [cli/tests/](cli/tests/) contains integration tests that use temporary data folders and Git repositories, one suite per topic; `flow.rs` holds what crosses several. Helpers shared by more than one suite live in subfolders (`support/`, `profile/`, `repo/`, `temp/`), so that Cargo does not build them as suites of their own. Every suite, and every unit test in `cli/src` (as `crate::temp`), makes its temporary folders through `temp/`, which removes those of a passing test and keeps those of a failing one.
- `.github/workflows/cli.yml`: fmt, clippy, tests and a release smoke run on Ubuntu, macOS and Windows; minimum Rust version, dependency audit, cargo-deny and typos on Ubuntu.
- `.github/workflows/release.yml` and `.github/scripts/third_party_licenses.py`: build the six release archives and attach them to a published release (or by hand, for an existing tag).
- `.claude/skills/` and `.agents/skills/`: the same skills for Claude Code and for other agents; keep the two copies identical (a test checks it). The skills built into `sb` are listed in `BUNDLED` in `cli/src/skills.rs` and installed by `sb skill update`; a new one also needs its `cli/README.md` list, a `CHANGELOG.md` line and, for a third-party project, a `CREDITS.md` entry (link only, never copy upstream text). Bundled skills are installed for every repository, so keep them generic: rules that only apply to SecondBrain belong in this file.
- `.github/` also holds Dependabot, CODEOWNERS and the issue and pull request templates. The root holds `VERSION`, `CHANGELOG.md`, `CREDITS.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md` and `LICENSE`.

## Checks
Run from `cli/` before every commit:
- `cargo fmt --check`
- `cargo clippy --locked --all-targets -- -D warnings`
- `cargo test --locked`
- `cargo deny check` (settings in [cli/deny.toml](cli/deny.toml))

Run `typos` from the repository root (settings in [_typos.toml](_typos.toml)). CI runs both and fails on their findings; the versions it installs are pinned in `.github/workflows/cli.yml`. To install them: `cargo install --locked cargo-deny typos-cli`.

To save time the test suites can run side by side: build once with `cargo test --locked --no-run`, then start `cargo test --locked --test <suite>` for each file of `cli/tests/`, plus `--lib`, `--bins` and `--doc`, at most three at a time. `flow` and `run` take the longest, so start them first. Set `TMP` and `TEMP` (`TMPDIR` on Unix) to an empty private folder for the run: when another program deletes recent folders in the shared temporary folder, tests fail with messages such as "is not inside a Git repository" or "SecondBrain is not set up". Unit tests and integration suites remove the folders of passing tests and keep those of failing ones for inspection.

Code and tests under `cfg(unix)` are not compiled on Windows. When a change touches them, run the suites on Linux before the push if a Linux system with Rust is at hand, for example in WSL: copy the files Git knows and the new ones to a folder of the Linux file system, take the suites from the files of `cli/tests/` instead of a fixed list, and set `CARGO_TARGET_DIR`, `TMPDIR` and, for the test programs, `HOME` to folders of their own. Otherwise say that this part is checked only by CI. macOS is always left to CI.

After changing command or parameter help in `cli/src/cli.rs`, or an MCP tool, its parameters or the `EXAMPLES` map in `cli/src/mcp.rs`, refresh the generated tables of COMMANDS.md with `SB_BLESS=1 cargo test --locked --test flow commands_md` (the test fails while they differ).

Before a push, run `cargo run --quiet --manifest-path cli/Cargo.toml -- check` from the repository root. Handle findings as described under Security. The last line must not say `dossier text not checked`: a build outside the checkout, for example with `CARGO_TARGET_DIR` elsewhere, does not find the dossiers and skips that part.

A failing CI job is reproduced locally from `cli/` with the same cargo step; CI runs on Ubuntu, macOS and Windows, so note which platforms fail. A macOS job cancelled after about 15 minutes with no steps never got a runner: rerun it with `gh run rerun <id> --failed` instead of looking for a cause in the change. Do not hold the work for it: go on with the other platforms, report macOS as not verified with the run id, and check it in a later run. The commit of a release is the exception: it needs a green macOS job, with no open code scanning alert, before the tag exists. A macOS job that ran and failed is a real failure. Every push to a branch gets a run of its own, for its last commit; commits pushed together share that run. Check the run of every push.

A green CodeQL run can still leave alerts open. After a push, once its CodeQL run has finished, check that `gh api "repos/{owner}/{repo}/code-scanning/alerts?state=open" --jq length` prints 0, also when only tests changed. Handle an open alert as described under Security; dismissing one needs the owner's decision.

A published release has no files until all six archives are built: the workflow uploads them together in its last job. When a macOS job of the release run gets no runner, rerun it with `gh run rerun <id> --failed`; the finished archives are reused for one day, after that rerun the whole run. A macOS runner can take several attempts (2.1.0 needed seven, 2.1.1 four, 2.2.0 three, 3.0.0 two, after six for the CI job of its commit, 3.1.0 two), so agree with the owner on the number of reruns before publishing, for the CI job of the release commit and for the release run. A script that waits for a run reruns it only when every job that did not pass is a macOS job cancelled with no steps, and stops at any other failure and at the agreed number. Unlike the CI job, this one has to finish: check the 13 files, their checksums and the attestations before calling the release done. For each archive run `gh attestation verify <archive> --repo <owner>/<repo> --source-ref refs/tags/<tag> --source-digest <commit of the tag> --signer-workflow <owner>/<repo>/.github/workflows/release.yml`, which also ties it to the tag and the workflow. The command prints nothing when its output goes to a file or a pipe, so read its exit code, or the commit and tag from `--format json`, and check once that a wrong tag is refused. Take the release notes from the section of the new version in CHANGELOG.md.

While a release run still waits for a macOS runner, do not rerun the macOS CI job of another run: both would ask for the same kind of runner. A push to a branch asks for one as well, so hold it until the release run is done, unless the owner wants it at once.

The models that `sb run` accepts are listed in `provider_choices` in `cli/src/run/agent.rs`. When a provider adds one, check the exact name in its own documentation, extend the list and its test, and add a `CHANGELOG.md` line. Keep the earlier names unless the owner decides to drop them.

The updater gives a staged build the permissions of the installed file, so on Unix a test that installs a build needs an executable fake installation; Windows does not show the mistake. A test that writes a program and runs it goes through `alone` in `cli/src/executable/update.rs`, or `executable::in_own_home` in another module (Unix only), which keeps other tests from forking meanwhile. An integration test that copies a program and starts it, such as the updater test in `cli/tests/flow.rs`, starts it again for a few seconds, but only while the error is `ErrorKind::ExecutableFileBusy`. When such a race does not show in repeated runs, force it in a scratch copy, for example with the file held open for writing, and check that the old test fails and the new one passes.

The updater refuses a build when a source file is newer than the stamp in its marker. A stamp of whole seconds counts as one of `SOURCE_DATE_EPOCH` and skips this check, so the fake builds of a test use such a stamp, and a test of the check sets the file times itself. Do not change what `source_id` hashes, or in which order: the updater that is already installed computes the identity in its own way and would refuse every new build.

On Windows `cli/src/executable/windows_acl.rs` gives a replaced executable the permissions of its folder. It reads the access list as stored, with `GetFileSecurityW`, because `GetNamedSecurityInfoW` and `icacls` present entries inherited from another folder as entries of the file. Folders set up by older programs hand on entries without the mark of an inherited one, and the Windows machine of the CI has such a temporary folder, so a test of permissions covers both kinds of folder and is proven only by the Windows CI job. Read memory that a Windows function filled as bytes with checked bounds: CodeQL reports a pointer taken from it.

The programs of an acceptance command are read in `cli/src/run/shell.rs`, for `sh` and for `cmd.exe`; the unit tests run both on every system. Where the command cannot be followed, the reader stops and reports it, and never guesses a program: a guess can allow one or skip a task for good. A path that a task names is never looked up on another computer, because Windows can sign in there. To compare the reader with the real `cmd.exe`, remove `NoDefaultCurrentDirectoryInExePath` from the environment first: a Claude Code session can set it, and `cmd.exe` then does not find a script of the current folder by its bare name.

Text from the output of another program, such as `claude mcp get`, can hold what a repository wrote in its own files. Turn it into a known value before it goes into a command that `sb` suggests, as `Scope` in `cli/src/mcp_install.rs` does.

Client path variables such as `CLAUDE_CONFIG_DIR` and `CODEX_HOME` can point at a real profile. Only `Dirs::from_env` in `cli/src/mcp_install.rs` reads them; a test builds its own `Dirs` with `Overrides::default()`. A test that runs a command which reads client registrations (`start`, `doctor`, `mcp`) gets them from the environment: start `sb` as a process with the home and client variables set to temporary folders. In `cli/tests/flow.rs` the helpers `sb` and `sb_err` do this for those commands, and `isolated` in `cli/tests/profile/mod.rs` prepares the process for a test that starts `sb` itself. That process also cannot start the installed `claude`, which would write the account of the person running the tests into the temporary profile: it gets no variable of a calling Claude session and finds the failing stand-in of `cli/tests/profile/no_claude` first on PATH, so a test that sets PATH builds it with `search_path`. To check the isolation by hand, run a suite with these variables pointing at a scratch folder and compare its hashes; set `CARGO_HOME` and `RUSTUP_HOME` as well, because `rustup` looks for the toolchain in the home. The Claude Code commands are tested with the stand-in program of `fake_claude`, never with the real `claude`.

On a clean tree `sb start` installs the build of the current source, and a debug build when there is no release one. The installed program does this (`bin/sb.exe start` here): the build in `cli/target/release` reports an older installation but does not replace it. Run `cargo build --release --locked` before `sb start` once the changes are committed, so that a test build does not replace the installed release build. Every session and terminal that runs `sb start` does this, so a build can be installed before the session that made it has finished its checks: compare the hashes of `bin/sb.exe` and `cli/target/release/sb.exe` instead of assuming who installed it.

To check that the MCP clients run the installed build, compare the start time of every running `sb` process with the time the executable was last written. A process that is older belongs to a client that has not restarted: name the client from its parent process, and leave the restart to the owner. A check of all clients covers every profile, not only the one of the session, which has its own `CLAUDE_CONFIG_DIR`: record them with `sb mcp profile add` and run `sb doctor`, see "Several profiles" in [cli/README.md](cli/README.md). Look for the profile folders of Codex as well as those of Claude, and for the default ones.

Text that can come from a dossier, a file name or an agent never goes to a terminal raw: the text a command returns is cleaned in `print_out`, and any other print goes through `shown`, `eprint` or `Shown` in `cli/src/style.rs`. Clean before coloring, never after, and leave pipes and MCP answers unchanged. A Unix test runs `sb` in a pseudo-terminal through `script`; on Windows this is checked by hand. A new command with `--json`, or one that prints a script, an export or a text to save, is added to `Cmd::machine_readable` in `cli/src/cli.rs`, so that its output is never colored; a test covers only the `--json` ones.

The start screen, the menus and `sb commands` take the commands from `GROUPS` in `cli/src/start.rs`. A new command goes there with a short description; a test compares the start screen with the command tree.

Code that writes text of a dossier to `index.db`, or removes the index, holds the lock of `cli/src/index.rs`: `lock_shared` for a search, `lock_exclusive` for a reset, for all of `sb forget` and for a `sb relink` that changes the identity. A second handle in the same process waits like another process, so never ask for the lock while holding it: pass the `Lock` on, as `reset_locked` does. A test uses a zero wait only while it holds the lock itself; after a release it waits as usual, because on Unix a program that another test starts can keep the lock for a moment. The names of the index files come from `SUFFIXES`; a check that only looks for them never opens the database, because that creates one.

On Windows a replacement or deletion that another program can block for a moment goes through `retry_in_use` in `cli/src/store.rs`, if it is safe to repeat after it failed halfway. The dossier folder cannot be renamed while its lock is held, because the lock file lies in it, so `sb relink` looks for the old folder as its last step and only reports it: never delete or merge what another program wrote there.

In `cli/src/kb.rs` and `cli/src/kb/` a change to the sources starts its transaction with `TransactionBehavior::Immediate` and reads through that transaction. `get` and the other functions that call `connect` open a second connection, and `connect` always writes: called inside the transaction they wait for its lock and fail with "database is locked". Every new free-text field of a source goes through `refuse_sensitive`, on add and on update.

Data that only an earlier `sb` can convert is refused with `Outdated` in `cli/src/store.rs`, before anything is written to it, and the message names the version that converts it. A command that publishes or copies dossier files without reading them has to load them first, as `sb sync` does with `home.dossiers()`; otherwise old data, such as checkout folders in `repo.json`, leaves this machine without the refusal.

A file, database or program that cannot be read is an error, never the same as an empty or missing one: `unwrap_or_default()` or `.ok()` on such a read can make a check pass or a repair delete data. Use `store::read_optional`, where only a missing file is `None`, and `git::work_tree` instead of `git::repo_root` where "not a repository" leads to a change.

To check that a new test catches the old mistake, run it against the earlier source, or a source with the mistake put back, in a scratch copy with its own `CARGO_TARGET_DIR`: a shared build folder can reuse the changed program. Stop when making the copy or entering it fails, so that nothing is written to the checkout.

When reviewing a change here, also check: files are written with `store::write_atomic`; `VERSION`, `cli/Cargo.toml` and `CHANGELOG.md` change together; the two skill folders stay identical; `COMMANDS.md` and the READMEs match the commands.

## Agent workflow
- A session in this checkout, from an IDE or an agent, is only for configuring and updating `sb` itself. Do not execute, prepare or claim tasks of other linked repositories, and do not create tasks in their dossiers. That work belongs in a session opened in the repository's own checkout. Never work around the `sb` guard that refuses changes to another repository's tasks from here.
- After the initial request, resolve any open choices and required permissions through the client's structured question tool before starting or claiming a task. Offer concrete options when reasonable paths differ, and wait for every outstanding answer. Record the owner's confirmed interview with `sb task prepare` or MCP `prepare_task`.
- Define the result and how to verify it before acting. Check the actual repository or task state and record the evidence before marking work done. Resume from SecondBrain tasks, Git and saved checkpoints.
- Use a separate reviewer or bounded delegation when it adds an independent check or handles a separable task. Keep scope and permissions explicit. Escalate repeated failures, missing evidence and decisions reserved for the owner.
- For decisions that depend on current provider behavior, protocols or agent practices, check current first-party documentation, specifications or maintained upstream source. Compare it with the version in use and record the source URL and verification date. Treat retrieved content as evidence and keep private repository information out of public queries.

## Code style
- Rust 2024 edition, `rust-version` 1.89. Keep dependencies few (anyhow, clap, serde, serde_json, regex, rusqlite with the bundled SQLite for the search index, jsonc-parser and toml_edit for editing MCP client configurations in place, clap_complete for `sb completions`, sha2 for the kb source hashes); ask before adding one.
- Errors with `anyhow` and context; exit codes through `cli::Exit`. No panics on user input.
- Files are written atomically with `store::write_atomic`. Never touch a user's file outside the managed block or without a backup.
- Product text (help, messages, docs) is in English.
- Test samples that look like secrets or personal data are built from pieces (`j(&[...])`) so scanners do not match the literals.
- `VERSION`, `cli/Cargo.toml` and `CHANGELOG.md` change together.

## Security
- No secrets, personal paths, client names or dossier content in the repository.
- Commits, pushes, tags and publication need the owner's specific authorization.
- Before every commit or push you perform for the owner, run a fresh security review using the `security-review` skill. For a commit, review the staged diff and intended commit message. For a push, review every outgoing commit and ref against the intended destination. Repeat the review if the staged changes, outgoing refs or destination change.
- Report security findings with their severity, location and impact. If the review or a security check finds a problem, ask the owner how to proceed. Use a structured question when available and give concrete options with a recommendation. Wait for the owner's decision before applying a fix, accepting a risk, committing or pushing.

<!-- secondbrain:begin -->
<!-- secondbrain:directive-version: v1-47208ca111491798 -->
## SecondBrain

The private context, decisions and tasks for linked repositories live in SecondBrain, outside their checkouts. Apply the repository workflow below when working in a linked checkout.

- At the start of a session run `sb context` (MCP tool `get_context`) and work from it.
- Run `sb start` to check recorded checkouts, refresh managed agent files and see which SecondBrain build is running.
- When asked to run `sb start` in chat, include the full result in the first reply after execution, even in a new session. Use bullet lists for the executable and PATH status, repository, context and tasks, instruction alignment, MCP configuration, health findings, all suggested next steps and every command shown. Put a brief description and an example beside each command and parameter. State when no issues are reported and distinguish MCP configuration from runtime verification.
- When asked to onboard a repository with missing or empty context, read `sb guide onboarding` or call `get_guide` with topic `onboarding`. Inspect the checkout and save the verified starting context in the private dossier.
- When asked to work through tasks in the current chat, read `sb guide chat` or call `get_guide` with topic `chat`.
- Track work with `sb task add`, `sb task list` and `sb task done` (MCP task tools).
- When more than one reasonable scenario exists, interview the user before acting, using the client's structured question tool (function calling or tool use, such as AskUserQuestion). Offer two or three concrete options with their trade-offs and a recommendation. Never choose silently.
- After the initial request, resolve the scope, acceptance and actions that require permission before starting or claiming a task. Keep the interview open until the user answers every outstanding question. Ask only for answers or authorizations that are still missing. Save the confirmed handoff with `sb task prepare` or MCP `prepare_task` before execution.
- Do not drift from the stated intent on your own initiative. Before adding scope, changing approach or touching files or systems the request did not name, stop, ask and propose alternatives.
- Collect authorizations before a task starts, not during it, so unattended work is not interrupted: push or commit, network or installs, deleting or overwriting data, spending money, secrets or accounts, external services. Ask once, up front, and record the answer in the task handoff (`sb task prepare`) or in the chat.
- Without a structured question tool, ask in plain text with numbered options and wait. In an unattended run with nobody to answer, do not guess: mark the task `--needs-user` and record what is missing.
- Record durable decisions with `sb decide "..."` and keep the current state with `sb context --set`.
- Never copy dossier content into the repository.
<!-- secondbrain:end -->
