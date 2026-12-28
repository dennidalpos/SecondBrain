# SecondBrain user guide

Start with the [first setup](../README.md#first-setup) in the main README. Use `sb commands` or the [command reference](../COMMANDS.md) to see a description and example next to each command and parameter.

The start screen visits all locally recorded checkouts, including when started outside Git. For each checkout whose Git identity still matches its dossier, it refreshes the existing SecondBrain block in `AGENTS.md` and installs the pre-push hook where it is missing. A missing `CLAUDE.md` or `GEMINI.md` pointer is only reported. It reports each repair and shows how to address remaining findings, such as linking a checkout with `sb add` or refreshing a stale MCP registration. A checkout linked with `sb add --no-files` can keep that setup. Command menus such as `sb start work task` are read-only.

A repository without an `origin` remote (or with one that is a local path) is identified as `local/<name>@<hash>`, which follows its folder. If you move or rename the folder, run `sb relink <identity-or-name>` inside it (`sb repos` lists the identities, and `sb doctor` suggests the command): the context, decisions and tasks follow, and the old path is forgotten. The same command rescues a dossier whose GitHub remote no longer exists: after the remote is removed, run `sb relink github.com/owner/name` inside the checkout and the dossier takes its local identity. It also covers the opposite case: after you add a GitHub remote to a repository that was added without one, run `sb relink <identity-or-name>` inside the checkout and the dossier takes the GitHub identity, so other clones find it too.

Run `sb start --details` to see the running executable and the first native `sb` on `PATH`. The dashboard looks for newer build markers on `PATH`, in Cargo's bin directory and in the default build folders of the current or recorded SecondBrain source checkouts. Build markers carry the package version, a source fingerprint and a build time. A higher version takes precedence. Within the same version, a later build from different source takes precedence. A marked newer build that has not been installed pauses managed file repairs, unless it is one that the trusted updater holds back: a build that was rolled back, which `--details` names, or one of the trusted checkout that waits for a commit or a new build. The dashboard also flags MCP configurations that point to an older marked build. Shell aliases and wrappers can be checked with the shell's own command lookup.

## Install

Install Git on the machine and check that `git --version` works in a terminal. Git is used to identify checkouts and manage repository work. Then use the instructions that match what you downloaded.

### If you downloaded the source or cloned this repository

1. Install Rust with `rustup` and use Rust 1.89 or later. On Windows, install the Visual Studio C++ build tools if `rustup` asks for them. [Official Rust installation instructions](https://rust-lang.org/tools/install/)
2. Extract the source ZIP if needed. Open a terminal in the extracted or cloned folder that contains `cli/Cargo.toml`.
3. Build and install the executable, then verify the terminal can find it.

   ```sh
   cargo --version
   cargo install --locked --path ./cli
   sb --version
   ```

Cargo installs into `%USERPROFILE%\.cargo\bin` on Windows or `~/.cargo/bin` on macOS and Linux by default. If `sb --version` fails, open a new terminal. If it still fails, add Cargo's bin directory to your user `PATH`.

### If you downloaded a prebuilt archive

Choose the archive that matches your system and architecture. Prebuilt archives contain `sb.exe` on Windows and `sb` on macOS and Linux. [GitHub releases](https://github.com/dennidalpos/SecondBrain/releases)

| System | Target | Format |
|---|---|---|
| Windows x64 | `x86_64-pc-windows-msvc` | `.zip` |
| Windows ARM64 | `aarch64-pc-windows-msvc` | `.zip` |
| macOS Apple Silicon | `aarch64-apple-darwin` | `.tar.gz` |
| macOS Intel | `x86_64-apple-darwin` | `.tar.gz` |
| Linux x64 | `x86_64-unknown-linux-musl` | `.tar.gz` |
| Linux ARM64 | `aarch64-unknown-linux-musl` | `.tar.gz` |

The archive name is `sb-v<version>-<target>`. Compare its SHA-256 hash with the release's `SHA256SUMS` before extracting. PowerShell can compute it with `Get-FileHash <archive> -Algorithm SHA256`. Use `shasum -a 256 <archive>` on macOS or `sha256sum <archive>` on Linux. If you have GitHub CLI, `gh attestation verify <archive> --repo dennidalpos/SecondBrain` verifies build provenance.

**Windows (PowerShell)**

Extract the ZIP and open PowerShell in the folder containing `sb.exe`. Copy the binary into a folder of your own and add it to the user `PATH`; `sb` keeps its data in `repo_data` beside it.

```powershell
$sbBin = Join-Path $HOME 'SecondBrain\bin'
New-Item -ItemType Directory -Path $sbBin -Force | Out-Null
Copy-Item -LiteralPath '.\sb.exe' -Destination (Join-Path $sbBin 'sb.exe')
$sbUserPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if ($sbBin -notin ($sbUserPath -split ';')) {
    [Environment]::SetEnvironmentVariable('Path', "$sbBin;$sbUserPath", 'User')
}
$env:Path = "$sbBin;$env:Path"
sb --version
```

**macOS and Linux**

Extract the archive and open a terminal in the folder containing `sb`. Install it for your user account.

```sh
mkdir -p "$HOME/SecondBrain/bin"
install -m 0755 ./sb "$HOME/SecondBrain/bin/sb"
export PATH="$HOME/SecondBrain/bin:$PATH"
sb --version
```

Add the `export PATH` line to the startup file for your shell, such as `~/.zshrc` or `~/.bashrc`, to use `sb` in new terminals.

The binaries are unsigned. macOS may require approval in **System Settings → Privacy & Security**. Windows SmartScreen may warn on first run.

### Update an existing installation

For an installation built from source, run `sb start --update-from .` once from a SecondBrain checkout you control. Consent is stored for the current account and bound to the first native `sb` on `PATH`. After each build, the next `sb start` checks that checkout's `cli/target/release` and `cli/target/debug` folders. When both hold a build of the current source, the release build is installed, even if the debug build is newer; if only a debug build matches, that one is installed, and a release build of the same source replaces it later. A newer build waits while `git status` shows uncommitted or untracked changes under `cli/` or `.claude/skills/` (or Git cannot read the checkout): `sb start` says so and keeps the installed build, so code nobody has committed does not repair managed files. On a clean tree only a build whose source identity (the hash in its build marker) matches the checkout's current files is installed, so a build made before changes were discarded is not. A build is also refused when one of its source files changed after the build started, because the compiler may have read the changed file; this cannot be told for a build with a fixed `SOURCE_DATE_EPOCH`. The checkout must be tracked by Git itself: a folder that an outer repository ignores is refused. Commit or discard the changes, rebuild and run `sb start` again. A build that waits, or that was rolled back, does not pause the repairs of managed files; a newer build found elsewhere does. If a newer build can run, startup installs it at the same path, keeps the previous executable in a sibling backup (`<name>.backup-<token>`) and continues with the new build. On Windows the new file takes the permissions of its folder, plus those set on the previous executable itself. On Windows it waits up to two seconds for an executable that another process, such as an antivirus scan, still has open; if the file stays in use, `sb start` reports it and the next start tries again. Once the new build's dashboard has run, older backups are deleted: the one just made and the most recent one of another build are kept, and a backup that cannot be removed (for example a previous build still running as an MCP server) is left for the next update. If the new build's dashboard fails or takes more than two minutes, the previous executable is restored, that build is remembered and not tried again, and the next eligible build (the other profile) is tried; running `sb start --update-from` again clears the list. Only grant this trust to a checkout and build directories you control. Run `sb start --forget-update-source` to revoke consent.

Replace the binary with the new release archive, or run `cargo install --locked --force --path ./cli` from the updated source folder. If Windows reports that `sb.exe` is in use, close the clients running `sb mcp` before replacing it and reopen them afterward.

Data written by SecondBrain 2.0.0 or older, such as task files, source databases and exported packs, is not converted by 3.0.0 or later: `sb` refuses it, leaves it unchanged and names the version to use. Run `sb doctor --fix` once with [SecondBrain 2.2.0](https://github.com/dennidalpos/SecondBrain/releases/tag/v2.2.0), then go back to the newer version. A pack exported by 1.0.0 is imported with 2.2.0 and exported again. A pre-push hook installed by 1.0.0 still works, but scans the whole history of a new branch; renew it with `sb check --uninstall-hook` and then `sb check --install-hook`.

To identify the executable used by the terminal, run `Get-Command sb -All` in PowerShell or `command -v sb` in a POSIX shell. From the source folder, `cargo run --locked --manifest-path ./cli/Cargo.toml -- start` opens the dashboard directly from the checkout.

## Start screen

`sb start` and bare `sb` show the current project, its link and context status, and a summary of the task queue. The preview includes up to three tasks. The screen highlights problems and repairs, lists every command by area with a short description, then suggests one next action. When the task graph is invalid, it points to diagnostics before suggesting a run.

Use `sb start --details` for paths, executable and directive versions, MCP registrations, the pre-push hook and individual findings. The MCP section reads local configuration. Use your client's MCP status to check the connection, and `sb doctor` for a full local scan. `sb doctor --fix` forgets a recorded checkout when its folder is gone or Git says that it is not a repository; when Git is missing or cannot read the folder, it keeps the checkout and shows the reason.

Use `sb start help` to browse command areas and `sb start work task add` for task creation syntax and examples.

In a terminal, sb colors headings, task states and examples. Output to a pipe, a file or an MCP client is plain text. Set `NO_COLOR` (any value that is not empty) or `SB_COLOR=never` to turn colors off, or `SB_COLOR=always` to keep them when piping to a pager such as `less -R`. `SB_COLOR` applies to `--help` and argument errors too. `--json` output, `sb export` to standard output, `sb completions`, `sb skill show`, `sb rules show` and `sb mcp config` are never colored. Whatever the color settings, a terminal gets control characters in stored text in a visible form such as `\x1b`, while a pipe or a file gets the text unchanged.

`sb completions <SHELL>` prints a completion script for bash, zsh, fish, powershell or elvish. For PowerShell, add `sb completions powershell | Out-String | Invoke-Expression` to your profile; for bash, `source <(sb completions bash)` in `~/.bashrc`.

## Rules and skills

- **General rules** (`rules.md`) apply to every repository. `sb rules set --general` replaces them from standard input, and `sb rules sync` copies them into the managed block of every linked `AGENTS.md`. If a file cannot be written, it updates the others, names that file and ends with exit code 1. If `rules.md` itself cannot be read, for example because it is not UTF-8, no block is changed.
- **Interviews and approvals** are part of the managed block: with several possible scenarios, or before leaving the stated intent, agents ask with the client's structured question tool and propose options; approvals (push, installs, network, deletions, accounts) are collected before a task starts, so an unattended run is not interrupted. `sb task prepare` records them as **Authorizations**.
- **Directive version** identifies the exact normalized managed text, including shared rules. It is stamped in the block and displayed by `sb start --details`. Use `sb rules sync --agent-file ./agent-profile/AGENTS.md` to refresh managed text in a global agent instructions file. Repeat `--agent-file` to select more files. Add `--check` to compare the entire managed block without writing. Existing personal instructions outside the markers are preserved and the original file is backed up on the first change.
- **Repository rules** are kept in the private dossier. `sb rules set --repo <name>` replaces them from standard input and `sb rules show` prints both levels. Agents read them from the dossier through `sb context` and receive them in the `sb run` prompt.
- **Skills** are `SKILL.md` files stored in `<data folder>/skills/<name>/`. An initialized `sb start` dashboard compares the installed skills with the bundled copies on every invocation and refreshes missing or changed entries. `sb start --details` lists the updated skills and any errors. If startup detects a newer executable, it checks against the running build and pauses updates until you run the newer executable.
- The refresh uses the files embedded in `sb`. Other skill names, including third-party skills you added, are outside this refresh. Modified bundled copies are saved as `SKILL.md.bak`, with additional backups kept as `SKILL.md.bak.<id>`. Sync ignores newly created backups. Use `sb skill update` to refresh on demand or `sb skill update --check` to check without writing.
- Add your own file with `sb skill add <name> --file SKILL.md`. The bundled names below cannot be replaced or removed, because the refresh would restore them. Agents can list skills in `sb context`, then read them with `sb skill show <name>` or the MCP tools `list_skills` and `get_skill`.
- **Bundled skills** installed by `sb skill update`: `android-kotlin-checks`, `billion-context`, `ci-failure-triage`, `code-audit`, `community-skills`, `database-work`, `docker-checks`, `dotnet-wpf-checks`, `ecc`, `file-to-markdown`, `github-hardening`, `go-checks`, `human-writing`, `node-ts-checks`, `official-skills`, `php-web-checks`, `powershell-scripts`, `python-checks`, `repo-map`, `review-checklist`, `rust-checks`, `secondbrain-context`, `security-review`, `ui-ux-review`, `web-site-management`, `web-ui-audit`.

```mermaid
flowchart LR
    G["rules.md<br/>general"] -- "sb rules sync" --> A["AGENTS.md block<br/>(in the repository)"]
    P["repository rules<br/>(private dossier)"] --> X["sb context"]
    K["skills/&lt;name&gt;/SKILL.md"] -- "list" --> X
    X --> AG["Agent"]
    A --> AG
    AG -- "sb skill show &lt;name&gt;" --> K
    P -- "added to the prompt" --> R["sb run"]
```

## Tasks

Use `sb task list` to see open work and `sb task ready` to see what can start. A task needs a confirmed owner interview, completed prerequisites and a free claim. This also applies to existing tasks. `sb task claim` sets a limited lease. Use `sb task release` to return a claimed task to `todo`. A claim ends as soon as its task is no longer `doing`: closing, blocking or reopening it leaves no holder.

```mermaid
stateDiagram-v2
    [*] --> todo
    todo --> doing: sb task claim (lease)
    doing --> todo: sb task release or lease expires
    doing --> done: acceptance met
    doing --> blocked: SB-RESULT blocked
    doing --> todo: needs you (--needs-user)
    blocked --> todo: sb task set
    done --> [*]
```

Use `--needs-user` when a person must act or decide. Set an optional `--accept` command through the CLI to verify a task before an unattended run marks it done. See [Task commands](../COMMANDS.md#tasks).

In a connected chat, ask the agent to run task 7 or work through the next 3 eligible tasks. The agent can load `get_guide` with `topic: "chat"` and claim each task immediately before doing the work. [MCP examples](../COMMANDS.md#mcp-tools)

### Coordinate all open tasks from a chat

Ask the agent in the chat to run `sb orchestrate`. It prints the open tasks in four groups (ready, to prepare, claimed, waiting) and the instructions that make that agent the team leader for them:

1. It analyzes every open task and asks you all questions together: the goal of the round in one sentence, what each task needs, and the authorizations. It orders the tasks by the goal and names those that do not serve it.
2. It shows the order, the model for each task, the tasks it will do itself and what is left out, and waits for your go-ahead. Then it opens a [round](#findings-and-rounds), which closes the list of tasks.
3. It gives one writing task at a time to a new subagent, with the files, the limits and the exact tests, follows it, reads the diff and runs the final targeted check once. A task of a few commands it may do itself, if the go-ahead named it. It runs one heavy job at a time.
4. With your authorization it makes one local commit per task on the current branch. Technical details it decides alone and notes; a task with a doubt about scope, cost or deletions is set aside and you are asked at the end.
5. What it finds along the way is stored as a finding and left alone. Only four cases interrupt the work: the task cannot be completed, the build is broken, data is lost, or the round introduced a security hole.
6. When every task is done or waits for you, it runs the full checks and a security review once, pushes once if you authorized it, without waiting for the checks on the server, deletes the temporary files of the round and closes it. The report proposes at most 3 findings; the others stay stored.

The subagents run inside the same chat. They are not separate sessions, so the client's session list does not show them; the agent tells you when each one starts and what came of it.

Subagents use lighter models where the work allows it and never one above the coordinator's. This is an instruction to the agent: `sb` does not see which model a chat or its subagents use, so it cannot enforce it. `sb` starts no process for it. For fresh agent processes on a branch of their own, with the model fixed on the command line, use [`sb run`](../COMMANDS.md). The same instructions are in `sb guide orchestrate` and MCP `get_guide` with `topic: "orchestrate"`.

### Findings and rounds

A finding is a problem seen along the way that nobody asked to solve now. It is stored apart from the tasks: `sb task list`, `sb orchestrate`, `sb context` and `sb start` show at most how many there are. `sb finding list` lists them, `sb search` finds them, and `sb finding show 9` prints one with its evidence.

- `sb finding add "The login page logs a warning" --body "Seen after a redirect" --found-in 7` stores one. `--stops` is only for a finding without which the work cannot go on: `task` (the task cannot be completed), `build` (the build is broken), `data` (data is lost) or `security` (a hole that this round introduced).
- `sb finding promote 9` makes it a task with the same number. `sb finding drop 9` discards it; `sb finding list --all` still shows it.
- `sb finding add --move-task 7` turns an open task into a finding, with its number and text. A task that is in progress, or that another open task waits for, is refused.

A round keeps the list of tasks closed while the agent works through it:

```sh
sb orchestrate --start "Publish the release" --tasks 3,5   # without --tasks: all open tasks
sb orchestrate                                             # the goal and what is left of the round
sb orchestrate --close
```

While a round is open every new task is stored as a finding, also one that you add yourself: `sb` cannot tell you from an agent in a terminal. The answer says so and names the command that makes it a task. A finding promoted during a round waits for the next one, unless it stops the work. The round stays open when the session ends, and the next `sb orchestrate` goes on with it. It is complete when none of its tasks is open or the ones left cannot go on without you. A round belongs to this machine and is not synchronized; findings are.

### Prepare a task for unattended work

Run `sb task prepare <ID>` and answer one line per question. Provide the scope and acceptance criteria, then the checks, the programs the agent may run, the inputs, the decisions and the actions you authorize, and say whether `sb run` may commit. An optional acceptance command is saved for a future run. Press Enter to keep the existing command.

Finish with `ready` when the agent has what it needs. Use `hold` to save the handoff while marking the task as needing a person. `cancel` leaves the task as it was. A later interview replaces the saved handoff while preserving the original description. Check task readiness and preview the run before starting it.

After your initial request, the agent uses its structured question tool for outstanding choices and authorizations. It waits for every answer before doing the work. Run `sb prepare` or use MCP `prepare_queue` to find incomplete interviews. `sb task prepare <id>` runs the interview in a terminal.

The handoff records scope, acceptance, checks, commands, inputs, decisions and scoped authorizations. Use `none` for inapplicable fields. The MCP client submits `confirmed: true`, the current interview revision from `get_task`, and the owner's `allow_commit` decision with `prepare_task` before making a task ready. Use `hold` while anything is unresolved. Changing the title, body or acceptance command requires a fresh confirmation. The handoff is saved inside the task body: a new body from `sb task set <id> --body` or MCP `update_task` replaces it too, so prepare the task again afterwards.

An authorized local runner commit applies to the task and its runner branch. If the owner declines it, the runner can verify the edits and leaves them uncommitted for the owner.

## Sources

Sources keep what a repository's documents, web pages, chats and media say, so an agent can find them again. The caller extracts the text: in a desktop app the agent reads the file with its own tools (OCR, transcription, a connector for Notion, GitHub or Slack) and calls the MCP tool `add_source`, or a person runs `sb kb add`. sb stores the text as Markdown chunks in `kb.db` inside the dossier and indexes it with SQLite FTS5 and BM25. Read `sb guide sources` for the full workflow.

Each source has a PARA group: `project` (tied to a goal or task), `area` (an ongoing responsibility), `resource` (reference) or `archive` (inactive, still searchable and ranked lower), plus tags, a summary and an optional task. Storing the same origin again creates a new revision, and storing the same text twice is refused. A text, title, summary or origin that looks like a secret or personal data is refused until the user agrees (`--allow-sensitive`; MCP `allow_sensitive`, also for a title or summary changed with `update_source`). An origin may be a path in the home folder. `sb kb list --tag` filters by one tag and refuses more.

An original file can be copied once with `--original FILE` (MCP `original_path`) into `originals/<repository folder>/` in the data folder, or under `SB_ORIGINALS`, which must be outside any Git repository. That folder is for the user: sb never opens, indexes, exports or deletes the copies after the copy, and `sb kb rm` leaves them in place. `sb kb stats` lists copies without a source by name. `sb context` shows the number of sources per group and the newest titles, `sb search` adds source hits labelled `src#N`, and `sb kb search` shows snippets.

`sb kb compact` shrinks the sources without a model: it drops superseded revisions, exact duplicate chunks (hash) and near-duplicate chunks (64-bit simhash over three-word shingles, Hamming distance 3 or less), strips lines repeated in at least three chunks of one source and base64 blobs, then runs `VACUUM` and an FTS5 optimize. The first copy is kept and a source never loses its last chunk. Use `--dry-run` to see the counts first. Originals are not touched.

## Agent workflow and evidence

Give each task a clear outcome and a way to check it. Use the existing task queue, Git state and local checkpoints to resume. A separate reviewer is useful when it can check acceptance or spot regressions independently. Keep the work and any delegation within the permissions recorded in the handoff.

Verify changing provider features and protocol behavior against the installed version and current primary sources. Record the source URL and date checked. When required evidence is unavailable, record the gap and ask for the decision that would let work continue.

The workflow guidance was checked on 2026-12-02.

- Use independent evaluation where the criteria are clear and delegate when it helps the task. [Anthropic's workflow patterns](https://www.anthropic.com/research/building-effective-agents)
- Check the state left behind by a run and turn known failure paths into regression tests. [Anthropic's agent evaluations](https://www.anthropic.com/research/demystifying-evals-for-ai-agents) · [OpenAI's workflow evaluations](https://developers.openai.com/api/docs/guides/agent-evals)
- Settle questions and approvals before delegating: Claude Code subagents cannot ask the user, and the documentation names no limit that keeps a subagent at or below the model of the main conversation (checked on 2026-12-22). [Claude Code subagents](https://code.claude.com/docs/en/sub-agents)
- Resume from durable progress and repository artifacts. [Anthropic's long-running agent harness](https://www.anthropic.com/research/effective-harnesses-for-long-running-agents)
- Use automated checks for verification and involve the owner when a decision requires their authority. [OpenAI's guardrails and human review](https://developers.openai.com/api/docs/guides/agents/guardrails-approvals) · [MCP tool interaction guidance](https://modelcontextprotocol.io/specification/2026-07-28/server/tools#user-interaction-model)

## Resume after a session change

Run `sb context` at the start of the next session. MCP clients use `get_context`. The output shows open tasks and claims, recent completions, and the branch, changed paths, commits and stashes for the available checkouts. It includes a history of local checkpoints even when the checkout has moved to another branch or is unavailable. It also names the open round and the number of findings. Use `sb task list --all` for current task records and `sb search` for archived tasks.

`sb start`, context reads, task status and claim changes, and `sb run` capture checkpoints automatically. Each checkpoint records the checkout and base commit. It also keeps separate patches for staged, unstaged and untracked changes, with a copy of readable conflict files when present. Observed stashes have their own patches. The checkpoints live under `runs/checkpoints` in the local dossier. Sync and portable exports omit this directory. The context output shows metadata and the local directory, while the patches remain on disk.

To recover edits, inspect the checkpoint's `state.json` and use a separate checkout on the recorded base. Check each patch with `git apply --check` before applying it. Apply `staged.patch` with `git apply --index`, followed by `unstaged.patch` and `untracked.patch` with `git apply`. Skip empty patches. For conflicts, inspect `conflicts.patch` and the unmerged index entries in `state.json`.

Checkpoints capture what SecondBrain sees at those entry points. Git supplies commit history and its local reflog. Changes made and discarded entirely between observations leave no checkpoint. Use `sb context --set` when you want to save written notes such as decisions or remaining questions.

Both `sb context --set` and MCP `set_context` replace the entire context. Before replacing an existing file, they save its contents to `context.md.bak` in the same dossier. If the backup fails, the current context stays intact. Only one previous version is kept. To recover it, read the backup and pass its contents to `sb context --set`.

## Unattended runs

```sh
sb run --dry-run
sb run --agent claude --model sonnet --effort high --limit 3 --timeout 30 --rounds 2
sb run --agent-cmd "my-agent --flag" --task 12
```

- The working tree must be clean. One `sb run` at a time owns each Git worktree. The run creates an `sb/run-<UTC time>` branch from the current one, or reuses it if you are already on one. When Git reports a failure after it made the branch, for example of a post-checkout hook, the run stops before the first task and names the new branch and the commands to go back.
- `--model` takes a name that `sb` lists for the agent, or `default` to leave the choice to the provider. For Claude Code these are the aliases `opus`, `sonnet`, `haiku` and `fable`, which Claude Code resolves to a current version, and some full names, such as `claude-opus-5-6`, which keep a run on one version. Any other name is refused with the list of accepted ones.
- Options that would have no effect are refused before a branch is created: `--limit 0`, `--timeout 0`, `--task` with `--all` or `--limit`, and `--model` or `--effort` with `--agent-cmd`, which chooses its own model. With `--agent`, a `--dry-run` refuses the same model and effort names as a run. With `--sandbox` and `--agent` or `--agent-cmd`, a `--dry-run` also refuses wherever the sandbox would stop a run.
- An implementation round starts a fresh process with the task, project context and rules on standard input. The agent reports `SB-RESULT: done`, `SB-RESULT: blocked <reason>` or `SB-RESULT: needs-user <what is needed>`. Only standard output counts. Any text after `done` can be a reservation, so the task then needs you, with that text as the reason.
- When the agent reports success, `sb` runs the task's acceptance command if configured. A passing check leads to a separate review process with the same provider and model settings. The reviewer reports `SB-REVIEW: pass`, `SB-REVIEW: revise <actionable findings>` or `SB-REVIEW: needs-user <what prevents a review>`.
- A failed check or a request for changes starts a fresh implementation round with the findings and the edits already in the checkout. Identical feedback after a correction marks the task as needing the owner. The reviewer can also request owner input immediately for a security decision or missing evidence. The task becomes blocked if it still needs changes at the round limit. Each invocation and acceptance check has its own `--timeout`.
- Built-in agents get up to two implementation rounds by default. Use `--rounds 1` for one implementation with review, up to `--rounds 10` for more retries, or `--rounds 0` for one implementation and its acceptance check. Custom commands default to `0`. To opt in, pass `--rounds` explicitly and use a command that handles both prompts and keeps the checkout read-only during review.
- For implementation, the built-in launchers use `acceptEdits` for Claude Code, `auto_edit` for Gemini CLI and `workspace-write` for Codex. The runner pre-approves the programs named in the acceptance command, the task's **Commands** handoff and `--allow-cmd` in Claude Code and Gemini CLI. Shells, interpreters and wrappers (such as sh, cmd, pwsh, python, node, env, xargs), also with a version (`node20`) or as a Windows launcher (`npx.cmd`), are only allowed through `--allow-cmd`, and so are files of the repository, such as `./check.sh`, which the agent could change to run anything, and `git` named by a task is limited to `git status`, `git diff`, `git log` and `git show`. The list limits only the agent's own shell and is best effort, not a sandbox: a build tool a task names (`cargo run`, `npm exec`) can still run code, and the acceptance command and Git hooks are run by sb itself. sb's own Git calls ignore a `core.fsmonitor` set in the repository. The **Commands** answer accepts names separated by commas, spaces, "and" or "or"; none, n/a and - mean no program, and `sb task prepare` shows the resulting list before you confirm, compared with the current checkout of the repository or another recorded one. When there is none that Git can read, it says that a script of the repository can be listed although `sb run` leaves it out. Gemini CLI 0.68 and later gets a per-run policy file. Older versions get `--allowed-tools`. sb reads the acceptance command as the system shell does (`sh`, or `cmd.exe` on Windows), so quoted text and redirections name no program. A task is skipped when a program it names is not installed; skipped tasks do not count toward `--limit`. On Windows a missing program in a pipe behind a change of folder, such as `other` in `cd sub && tool | other`, does not skip the task: `--dry-run` lists it as left out, like a file of the repository, and adds a note that sb cannot tell whether it is in that folder, and the check fails later. On Windows a name without a folder that is not on the PATH, such as `check.cmd`, also counts as a file of the repository when the checkout has it. On Windows `cmd.exe` does not keep the exit code of a batch file that ends with a bare `exit /b`, unless `call` stands before it, so a failed check could count as passed. sb therefore starts the batch files that it recognizes, such as `check.cmd` or `npm`, with `call`, also in `check,1`, `"check"2>&1`, `cd sub & check` or `cmd /c check`. A name that `cmd.exe` takes for a command of its own, as in `time /t` or `rem.x`, stays as written also when the checkout has a `time.cmd` or `rem.x.cmd`, because `call` would start that file. To start it, write its ending or put the name in quotes, as in `time.cmd /t` or `"time" /t`. Forms such as `title.x.cmd`, `cd.x.cmd`, `echo.x.cmd` and `dir.cmd+x` (when `dir.cmd` exists) also get `call`; `cd\check.cmd`, `chdir\check.cmd`, `popd\check.cmd` and `pushd\both` (when `pushd\both` also exists) are refused like `color\check.cmd`, and `title.x.cmd/1`, `dir.cmd+x/1` and `cd\check.cmd/1` (also behind `call`) are refused for the missing space before `/`. `dir.cmd+x` gets `call` as well when only `dir.cmd+x.cmd` is there, because `dir.cmd` can still be created before the check. When a change of folder is written without a space, as in `cd\sub && tool`, sb does not read the rest of the command and does not allow `tool`: write `cd \sub && tool`. A command that also has `^` or `%` is refused, because `call` reads these a second time: write `call` yourself and check these characters. Keep the quotes around a name with a space or one that `cmd.exe` also has as a command, as in `call "my check"` or `call "date"`: `call my check` looks for `my`, and `call date` runs the command of `cmd.exe`, which can report success, when there is no `date.cmd`. The messages of sb keep these quotes. sb adds `call` only where it is sure which word is the program and where it starts. Elsewhere it refuses a command that names a batch file without `call`, so write it there by hand too: behind `if` and `for`, in quotes behind `cmd /c`, with a missing closing quote, or behind a variable without quotes, as in `%TOOL% check` or `if exist x %A%check`, because that variable can be empty. A command with too many programs, nested `cmd` or changes of folder is refused too. sb keeps a `call` that you wrote. Some forms are refused also with `call`. `check/x` and `call check/x` lose the exit code of the batch file: write `call check /x`, with a space. `call @check` and `call (check)` start nothing and report success: write `@call check` or `(call check)`. Both forms are also refused behind a variable that can be empty, as in `call %A% check/x` or `call %A% @check`, and with another separator behind `call`, as in `%A% call;check/x` or `%A% >nul;call;@check`. If the word is an argument of the program in the variable, put it in quotes, as in `call %TOOL% "@args.txt"`. `cmd /k` does not hand on the exit code of any program: write `cmd /c`. sb reads a name such as `%DIR%cmd` as `cmd` too, because the variable can hold its folder. With `/?` outside quotes, `call` shows its own help and starts nothing: write `call check "/?"`. Only a `rem` as the message of a failure at the end, as in `tool || call rem/?`, is accepted, because that help counts as a failure. A program that is not a batch file and has no `call`, as in `tool /?`, is not affected. A command is also refused when a single `&` drops the result of a program and only `echo`, `rem` or nothing follows, as in `tool & echo done`: it reports success in any case, so write `&&`. An `exit` in it, as in `tool || exit /b 1 & echo done`, can still report the failure, and such a command is accepted, but not when that `exit` is only an argument, as in `tool & %A% x exit 1 & echo done`. On Windows the argument of `echo` or `rem` can also follow in quotes at once, as in `tool & echo."x"`. A `:` or `)` at the start of a command makes `cmd.exe` ignore the rest of the line, so `tool & ) & other` and `:x && tool` are refused too: remove that part. The same goes for a `rem` with a space, `,`, `;` or `=` behind it, as in `rem note & tool`. Behind `rem/x` or `call rem x` the line goes on. On Linux and macOS a command that ends with a single `&` is refused, because `sh` starts it in the background and does not wait. There a command is also refused when only `echo` stands behind its last `;` or `&`, as in `tool; echo done` or `tool & echo done`, because `sh` then drops the result of `tool`: write `&&`, as in `tool && echo done`. On every system a command is refused when only `echo` runs after a failure, as in `tool || echo failed`, because `echo` succeeds. On Windows this is also so for `rem`, as in `tool || rem x` or `tool || rem/x`, but not for `tool || >nul @echo x` or `tool || ^@echo x`, where `cmd.exe` looks for a program named `@echo` and fails. It is also so when more follows that never runs, as in `tool || echo x || other` or `tool || echo x || exit 1`, on Windows for a group such as `tool || echo x || (other)`, and on Linux and macOS for `tool || echo x; echo y`, `tool || LC_ALL=C echo x`, `tool || command echo x` and a check such as `$TOOL x` or `[[ -f x ]]`. Remove that end, or add an exit code: `tool || (echo failed & exit /b 1)` on Windows, `tool || { echo failed; exit 1; }` on Linux and macOS. sb does not find every command that cannot fail: `tool || true` and `tool & ver` are accepted, and so is one whose `&` or `|| echo` stands in parentheses or braces, or behind `if` or `for`, such as `(tool & echo done)`, or `(tool &)` on Linux and macOS. There an `echo` at the end is also accepted when sb cannot read a part of the command, or when a command such as `set -e`, `export` or `exit` can end it earlier. This includes a variable as the program with such a name behind it, as in `$LINTER . || echo x`, where `.` is also a command of `sh`. Rarer forms are accepted as well, such as `tool | echo done` on Linux and macOS, or `tool & %A%rem/x` on Windows, where the variable can hold a program that gets `rem/x` as its argument, and the Windows lines `tool | @tool || >nul @echo x`, `tool || >nul @echo x || echo y || other`, `tool & >nul @exit 1 & echo x`, `%A% >nul;check"` and `%A% >n^ul;cmd /k tool`. `tool || echo x >log || exit 1` is accepted because its `echo` can fail. On Windows `@` behind `&&` holds the rest of the line, so `tool && @other & echo done` is accepted: a failure of `tool` counts, but one of `other` is lost, as in `tool && (other & echo done)`. In the other direction, a few such commands that can fail are refused, because a command of `cmd.exe`, a variable or another `cmd` stands before that `@`, as in `cmd /c tool && @other & echo done`: write `&&` there too. The task is skipped before the agent starts, and `--dry-run` shows the reason. sb does not see a batch file that another program starts, as in `start check`, or that only a variable names: the program in `"%TOOL%" check`, the folder in `cd %DIR%` or the `%i` of a loop, though not `%i.cmd`. Such a command is not refused, and `for /f` never keeps the exit code of the command whose output it reads, not even with `call`. A program on a network path is not looked up. A batch file named without its ending, as in `if exist x check`, is recognized only once it exists: when the agent creates it during the run, sb refuses the command at the check, the task becomes blocked and the run ends, and no failed check counts as passed. A file of the repository that is not there yet, or a part that sb cannot read, such as `$(...)`, or on Windows `if exist` or what follows a quoted name of a command of `cmd.exe`, as in `"call" tool`, does not stop the task: `--dry-run` shows these cases, and programs in an unread part are not allowed. On Windows this is also so behind a quoted path or name whose first part is named like a command of `cmd.exe`, such as `"path/to/tool.exe" x && curl`, `"copy/x.exe"` or `"date.test.exe"`: allow the programs with `--allow-cmd` or the **Commands** answer. Behind such a quoted name sb does not rely on a later `cd` either, so `"echo" %A% && cd sub && check` is refused when `check` is a batch file of the root folder: write `call check`. For review, the launchers use plan mode for Claude Code and Gemini CLI and a read-only sandbox for Codex.
- By default the acceptance command runs in the checkout. With `--isolated-accept` it runs in a temporary detached Git worktree inside the repository's Git folder that holds exactly the candidate tree, which is removed afterwards; the run holds the task if the checkout no longer matches that tree when the check ends. Ignored files such as dependencies, build output or `.env` are not in that worktree.
- `--sandbox` moves the agent into its own OS sandbox, which also covers the build tools it starts: Claude Code gets `--settings` with `sandbox.enabled`, `failIfUnavailable` and an empty network allow-list (add domains with `--sandbox-allow-domain`), Codex keeps `workspace-write` with `sandbox_workspace_write.network_access=false`, and Gemini CLI gets `--sandbox` (sandbox-exec on macOS, otherwise Docker or Podman). Claude Code has no sandbox on native Windows, so the run stops there; use WSL2, Codex or Gemini CLI. The acceptance command and sb's Git steps are not inside that sandbox: with `--sandbox` they run without credential helpers, askpass, SSH agent or GitHub tokens, and Git only allows local transports, so nothing they start can push or fetch with your identity. Hooks still run. sb refuses the run when the sandbox would be switched off: for Gemini CLI a false `GEMINI_SANDBOX` or a set `SANDBOX` in the environment, for Claude Code a `.claude/settings.json` or `settings.local.json` in the checkout that lists `sandbox.excludedCommands` (checked before every round). Credentials stored in files, such as `~/.git-credentials`, the GitHub CLI configuration or SSH keys without a passphrase, are not hidden from the acceptance command, which could still use them outside Git. [Claude Code sandboxing](https://code.claude.com/docs/en/sandboxing) · [Codex sandboxing](https://learn.chatgpt.com/codex/sandboxing) · [Gemini CLI sandbox](https://geminicli.com/docs/cli/sandbox/)
- sb commits outside the dossier lock, so other `sb` commands keep working while hooks run. Each hook and signing step has a deadline of `--timeout` (at most 10 minutes). When the only changes are inside a submodule, where sb makes no commit, they stay there and the task waits for you. If the commit fails (hook rejection, signing, Git without `git hook run`), the task becomes blocked and needs you, the claim is released, and the changes stay in the worktree.
- With review enabled, `sb` sends the full text patch for an immutable Git tree and commits only that approved tree. The runner preserves edits and pauses the queue if it cannot provide complete text evidence, including binary patches and patches over 48,000 bytes. It also pauses if the candidate changes during acceptance or before the commit, or if changes lack a passing review or local commit authorization. With `--rounds 0`, the single-pass mode can record completed and partial changes locally with your authorization. Commit messages hold the task ID, the outcome (`done`, `blocked`, `needs you` or `failed`), the file name of the agent program and the chosen model and effort. The agent's reasons, check output and logs stay in the local dossier.
- The run stops if the branch or HEAD changes during a task, or if an agent fails with what looks like a usage limit. In a terminal, SecondBrain can ask for the built-in agent and run settings. See [Run options](../COMMANDS.md#context-and-work) for noninteractive invocation.
- Ctrl+C, a closed terminal and, on Linux and macOS, `SIGTERM` stop the run: `sb` stops the running agent, check or hook with everything it started, sets the task back to `todo` with a note and keeps the edits in the worktree. A program gets up to two seconds to end by itself. The exit code is 130, or 129 and 143 for `SIGHUP` and `SIGTERM`. A closed output (`sb run | head`) does not stop the run.
- When `sb` is killed outright (`kill -9`, Task Manager), it cannot give the task back: the claim stays until its lease ends or you run `sb task release <id>`. Windows stops the agent in that case; on Linux and macOS it can go on, so check for a running agent before you start again.
- Processes that an agent, check or hook leaves in the background are stopped when the step ends. On Linux and macOS, a program that starts a session of its own, such as `gpg-agent`, keeps running.
- If a task claim expires or changes owners while the agent runs, the runner leaves its edits in the worktree for review.
- Review the commits against the branch you started from before merging.

## Publication check

```sh
sb check                     # working tree + commits not on any remote; exit 2 on findings
sb check --history           # every commit of every branch
sb check --json
sb check --install-hook      # Git pre-push hook that blocks the push on findings (--uninstall-hook)
```

- **Rules:** secrets (private keys; AWS, GitHub, Anthropic, OpenAI, Slack, Google and Stripe live keys; credential assignments such as `password = "..."`, `DB_PASSWORD=...` or `aws_secret_access_key: ...`, quoted or unquoted (an unquoted value must mix letters with digits or symbols and not look like a variable, reference or code); credentials in URLs) and personal data (email addresses, home folders such as `C:\Users\<name>` or `/home/<name>`, also in a `file:` address such as `file:///home/<name>`).
- **Dossier leaks:** text from the repository's own dossier copied into a file: task titles from 24 characters, lines of task bodies from 60, lines of the context from 40, decisions from 30, and titles and summaries of sources from 12, with findings, archived tasks and decisions and earlier revisions of a source. A line of a task body counts without its leading list, checkbox, heading and quote marks, and is found only when all of the rest is copied onto one line; HTML comments, lines without a letter or digit, a web address alone on its line and the note that `sb run` writes for an interrupted task without a log or an error are left out. `sb run` stores the reason of an agent and the path of its log on the same line, so a copy of the reason alone is not found. Private rules and the text of the sources are not compared. Only SecondBrain can check this one.
- **Git coverage:** checks include commit messages and changed Git blobs, including merge results. The message of an annotated tag, and the file or folder that a tag names instead of a commit, are checked when the tag is pushed, and `--history` checks those of all tags; without `--history`, a check run by hand does not look at tags, because Git does not record which ones are unpublished. For a pre-push update, the destination's old object ID sets the range. A new ref or an unknown destination object is checked from the local tip back to the commits the destination remote's tracking refs already hold (`<tip> --not --remotes=<remote>/*`); commits that only another remote holds are still checked. A push to a URL rather than a named remote, or a hook from an older build that does not pass the remote, checks the full local history. `sb start` and `sb doctor --fix` leave such a hook as it is: renew it with `sb check --uninstall-hook` and then `sb check --install-hook`. Blobs are read line by line through one `git cat-file --batch` process, whatever their size. At most 1 MiB of one line is held in memory: a longer line is scanned in pieces that overlap by 4 KiB, so a match up to that long that crosses a cut is still reported once, with its line number. An inline ignore marker covers the whole line, however long it is. When the hook gets a line from Git that it cannot read, it blocks the push instead of skipping that ref.
- **Text files:** UTF-8 and other text without NUL bytes, and UTF-16 with a byte order mark, which some Windows programs write. A text file of the working tree over 2 MiB is not read. The output names it (with `--json`, on standard error) if it is untracked or differs from the last commit, staged or not; an unchanged one is not named, and neither is one that Git reports as unchanged because of `git update-index --assume-unchanged` or `--skip-worktree`. It is checked in the commits that add or change it, whatever its size.
- **Kept quiet on purpose:**
  - placeholders (`${VAR}`, `$VAR`, `%VAR%`, `<value>`, `{{ var }}`, `your-key`, `changeme`, `xxxx`, or a value with a whole word such as `example`, `dummy` or `test`);
  - safe addresses (`example.com`, `.invalid`, noreply);
  - SSH remotes (`git@host:`);
  - personal data in license, notice, lockfile and vendored files;
  - generic credential values in test files;
  - the repository's own user in containers;
  - binary formats.
- **Silencing a reviewed false positive:** add `sb-check: ignore` to the line, or put its fingerprint (shown in brackets) and a reason in a tracked `.sbcheck-ignore`. `sb check` reads the staged copy from the Git index: an untracked or Git-ignored file, or unstaged edits, are not applied and the report warns about them. The ignore file is scanned too, except for the fingerprints themselves.
- **A secret that was already committed** stays in the history even after you delete the file: rotate it, then rewrite the unpushed commits.

The check covers eligible working-tree files and, for commits, their messages and added lines, merge results included. The hook runs the same scanner. `--install-hook` and `--uninstall-hook` scan nothing, so they refuse `--json` and `--history`. `sb add` installs it in every new checkout, and `sb start` and `sb doctor --fix` install it in recorded checkouts that lack it; an existing shell hook gets a managed block at the top and a `pre-push.sb-backup` copy, while a hook in another language, in a folder inside the repository, or in a folder outside it such as a global `core.hooksPath` that other repositories share is reported for you to change (`sb check --install-hook` writes a shared folder when you ask for it). Remove it from one checkout with `sb check --uninstall-hook`; `sb start` puts it back, so keep the call in a custom hook instead if you need one. Use exit code 2 to detect findings. When the check cannot read the private data it compares with, such as the sources in `kb.db`, it stops with exit code 1, and the hook blocks the push: run `sb doctor` to see what is wrong. See [Publication commands](../COMMANDS.md#publication-and-data-transfer).

## Data

All data lives in `repo_data`, never in a user profile folder. When `sb` runs from inside a SecondBrain checkout (such as `bin/sb` or `cli/target/release`), that is `<checkout>/repo_data`, which Git ignores, so a fresh clone starts empty. Elsewhere it is the `repo_data` folder beside the executable. Override it with `SB_HOME` or `--home`. `git clean -x` or deleting the folder removes the data.

```text
<data folder>/
  rules.md                         general rules
  skills/<name>/SKILL.md           stored skills
  index.db                         rebuildable local search index
  .lock                            lock file of the search index (local, not synchronized)
  profiles/profiles.json           recorded client profiles (local, not synchronized)
  backups/                         copies made by `sb forget` and `sb import --replace` (local, not synchronized)
  originals/<repository folder>/   copies of original files, for the user only
  repos/<repository folder>/
    repo.json                      repository identity
    paths.json                     checkout paths on this machine
    rules.md                       private repository rules
    context.md                     current state
    context.md.bak                 previous current state (local, not synchronized)
    decisions.md                   dated decisions
    decisions-archive.md           older decisions (`sb task archive`)
    tasks/<id>-<title>.md          task front matter and body
    tasks-archive/                 older done tasks (`sb task archive`)
    findings/                      problems kept apart from the tasks (`sb finding`)
    kb.db                          sources and their search index (local, not synchronized)
    runs/                          agent prompts, output and checkpoints (local, not synchronized)
    policies/                      Gemini CLI policy files of local runs (not synchronized)
```

A checkout normally resolves to its dossier through its `origin` remote. Without one, it is identified by its folder name and a hash of its path, so two local checkouts with the same name keep separate dossiers.

`sb import` copies supported agent instructions into the linked repository's private rules. It leaves out lines that only point to a file, such as `@AGENTS.md`, except inside a fenced code block. Use `--dry-run` to preview it. `sb export` produces Markdown or JSON for backup and sharing. `sb export --format sqlite --out team.sbkb` packs one repository (sources, context, decisions, rules, tasks; no originals or paths) and `sb import --pack team.sbkb [--merge|--replace] [--dry-run]` brings it into another home after checking the schema, the identity and secrets; `--replace` backs up first, archived tasks and decisions included. With `--merge`, a pack source whose origin is already in the dossier becomes the newest revision of the local one, which then drops out of lists and searches. A task or decision that is in the local archive, or a task that is a finding here, counts as present and is not added again; when an imported task depends on an archived one, that one comes back from the archive. The report (and `--dry-run`) names each local source replaced this way so a pack cannot hide one unnoticed. A pack import keeps an `import-journal.json` in the dossier while it writes; if the process ends before the import commits, the next sb command restores the previous dossier files, and if it ended after the commit, the import is kept. `sb kb export --out DIR` writes the sources as Markdown files. Exports leave out findings and archived tasks and decisions, and `sb export` says how many (on standard error when the export goes to standard output). The pack export also leaves out an origin that is a path in a home folder, so after an import that source no longer matches by origin. A pack import has no `--allow-sensitive`: it refuses the whole pack when a source has a secret or personal data in its text or details, which includes a home folder origin in a pack from an earlier version. The pack export warns at once when an import would refuse the pack, so that you can correct the sources first. Exports refuse an existing `--out` file and any target inside a Git repository, including one reached through `..`.

`sb sync` uses Git and scans local files and outgoing history for secrets and personal data. Text files over 2 MiB are read only in the scan of the outgoing commits; the output names those that are new or differ from what origin has, but not when the sync stops with an error other than a finding, such as a failed rebase. The data is unencrypted. Use a private remote. Git ignores the search index, the source databases, the originals folder, the copies in `backups/`, the previous context (`context.md.bak`), local checkout paths, the list of client profiles, run logs, Gemini policy files and the lock files by default. To move sources between machines, use the repository pack described above. It leaves out the original files and the record of which source each one belongs to, so copy the `originals/` folder yourself if you need them. Review the local changes before adopting a remote in a data folder containing customized files.

When two machines changed the same dossier, `sb sync` puts the local commits on top of the remote ones:

- New lines of `decisions.md` and `decisions-archive.md` are kept from both sides (`merge=union` in the `.gitattributes` of the data folder, which `sb sync` adds). For the same reason a line that one machine removed or archived can come back when the other machine changed the lines beside it: remove it once more.
- Tasks that got the same number on both sides are renumbered. An archived task that is open again on one side, or that an open task depends on, comes back from the archive. Findings share the numbers of the tasks: on a clash the finding gets a new one, and a finding that an open task depends on becomes a task again.
- For any other conflict, such as two versions of `context.md`, the command names the files, undoes the rebase and pushes nothing; the local changes stay committed. The message says how to settle them with Git.
- `sb sync` holds the locks of the dossiers while it changes files, so that other `sb` commands wait instead of writing in between.

`sb forget` deletes a dossier that no checkout uses any more, after a copy in `backups/` in the data folder. On Windows, it tries the deletion again for about 2 seconds while a file of the dossier is in use. It also removes the search index, `index.db` with its `-wal` and `-shm` files, so that the text of the dossier does not stay there; the next search rebuilds it from the other dossiers. If a file cannot be removed, for example because another program holds it open, the command says so: close the programs that use `sb` and delete the files that are left. While it works, `sb forget` holds the lock file `.lock` in the data folder, so that a search running at the same moment cannot write the text back. It waits up to 10 seconds for running searches; if they do not finish, it stops before it copies or deletes anything. A search that finds the index locked for that long reads the dossiers directly instead and says so in its first line: it then looks for the whole text of the query in the context, decisions and tasks, and searches the sources as usual. It does the same when the index stays unusable after it was rebuilt once, and then points to `sb doctor`. When the sources of a repository cannot be searched, the answer says so and shows the other results. `sb relink` takes the lock and removes the index in the same way when the dossier takes another identity, so that no text stays under the old one; if running searches do not finish, it changes nothing. If it cannot remove the index, it says so: close the programs that use `sb` and run `sb doctor --fix`. `sb doctor` also reports `-wal` or `-shm` files left without `index.db`, and `--fix` removes them. A relink that only records the new folder leaves the index alone. When another program writes to the dossier while `sb relink` renames it, the old folder can come back with that change in it: `sb relink` then names the folder and leaves it as it is. Look at what is in it, take over what is missing into the relinked dossier, then delete the folder. If the other program writes only after `sb relink` has finished, `sb doctor` still reports the folder when it holds no `repo.json`. A folder without `repo.json` that already has the name of the new identity stops `sb relink` before it changes anything: the message names the folder, which `sb forget` cannot find, so look into it and move or delete it by hand. `sb doctor` reports an index that still holds text of dossiers that no longer exist or have another identity now, for example because an earlier version forgot or relinked them, and `sb doctor --fix` removes it. Delete the copy in `backups/` yourself when you no longer need it.

## MCP

`sb mcp` serves local tools over standard input and output. See the [MCP command and tool reference](../COMMANDS.md#mcp).

```sh
sb mcp clients
sb mcp install --client codex
sb mcp align --client codex --check
sb mcp config --client vscode
sb mcp profile add --client codex ./work-profile/codex
```

| Client | Integration |
|---|---|
| `claude-desktop` | Local stdio server in `claude_desktop_config.json`. Windows checks the Microsoft Store package and roaming configuration. Set `CLAUDE_DESKTOP_CONFIG_DIR` to the configuration directory for a specific profile. [Claude Desktop local MCP](https://support.claude.com/en/articles/10949351-getting-started-with-local-mcp-servers-on-claude-desktop) |
| `claude-code` | User-scoped registration through `claude mcp add`. `sb mcp install` also adds one `mcp__secondbrain__<tool>` rule per tool to `permissions.allow` in the Claude Code user `settings.json` (`CLAUDE_CONFIG_DIR`, or `~/.claude`), so Claude Code no longer asks before each SecondBrain tool. It still asks before `prepare_task`, `prepare_queue`, `claim_task`, `promote_finding`, `start_round`, `close_round`, `link_repo` and `set_repo_rules`, which confirm handoffs and commits, claim work, open or close the list of a round, write into a checkout or rewrite the rules later agents follow, so text an agent reads cannot approve them. A broader rule of your own, such as `mcp__secondbrain` or `mcp__secondbrain__*`, approves these too: it stays, and `sb mcp install` and `sb mcp uninstall` name it. Other settings and rules are kept, the file is backed up to `settings.json.sb-backup` before the first change, `--no-allow` skips this and `sb mcp uninstall` removes only those rules ([permission rules](https://code.claude.com/docs/en/permissions)). The start screen also reads registrations from `CLAUDE_CONFIG_DIR` when set. The `claude` process runs with `HOME` and `USERPROFILE` pinned to the profile sb resolved, and with `CLAUDE_CONFIG_DIR` only when that profile has a folder of its own, so an isolated profile (temporary `USERPROFILE`/`HOME`) never writes the real user config. [Claude Code MCP](https://code.claude.com/docs/en/mcp) |
| `codex` | `[mcp_servers.secondbrain]` in `$CODEX_HOME/config.toml`, defaulting to `~/.codex/config.toml`. The CLI, desktop app and IDE extension share configuration on the same Codex host. [Codex MCP](https://learn.chatgpt.com/docs/extend/mcp?surface=cli) |
| `cursor` | `~/.cursor/mcp.json` is shared by the editor and its CLI on the same machine. [Cursor CLI MCP](https://cursor.com/docs/cli/using) |
| `vscode`, `copilot` | The native Copilot runtime in VS Code and the Copilot CLI both use `$COPILOT_HOME/mcp-config.json`, defaulting to `~/.copilot/mcp-config.json`. For remote sessions, run the installer on the host that runs Copilot. [VS Code MCP configuration](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) |
| `vscode-local` | The editor-managed default user profile's `Code/User/mcp.json` for existing Local harness setups. Use this ID to manage a registration created by older versions of SecondBrain with `--client vscode`. [VS Code MCP configuration](https://code.visualstudio.com/docs/agents/reference/mcp-configuration) |
| `devin` | Devin CLI and Devin Local global `devin/mcp_config.json` under `DEVIN_CONFIG_HOME` when set, or the OS configuration directory. [Devin CLI MCP configuration](https://docs.devin.ai/cli/extensibility/mcp/configuration) |
| `windsurf` | `~/.codeium/windsurf/mcp_config.json` for the Windsurf editor. Devin Desktop uses Devin CLI discovery. [Devin Desktop customization](https://docs.devin.ai/desktop/devin-local/customizations) |
| `gemini` | `~/.gemini/settings.json`, or `$GEMINI_CLI_HOME/.gemini/settings.json`. Gemini can disable MCP in an untrusted workspace. [Gemini CLI trusted folders](https://geminicli.com/docs/cli/trusted-folders/) |

Use the same SecondBrain executable and dossier across Codex, Claude Desktop, Claude Code and Gemini CLI. The Gemini CLI companion connects its CLI session to the editor. Each client sees the same MCP context, tasks, interview, sources and skills. Run local CLI operations such as `sb run`, `sb check` and `sb sync` from an authorized shell. [Gemini IDE integration](https://geminicli.com/docs/ide-integration/)

`sb mcp align --client <id>` changes only the executable of an existing first-party stdio registration. Run it from the executable you want the client to use. It preserves arguments, environment and other settings, saves a separate backup for each change and accepts `--check` to preview. The line endings and the byte order mark of a Codex configuration stay as they are. A Codex entry with `enabled = false` stays disabled, and the output says so. Restart the client to load the registration.

`sb add` links the shared `AGENTS.md` rules for Codex and creates the `CLAUDE.md` and `GEMINI.md` imports when missing. Later, `sb start` and `sb doctor --fix` only report a missing import, so a file left out on purpose is not recreated. MCP `link_repo` does the same when `link_agent_files` is enabled. [Claude Code memory](https://code.claude.com/docs/en/memory) · [Gemini CLI project context](https://geminicli.com/docs/cli/gemini-md/)

- **Which binary:** the entry uses the absolute path of the `sb` that ran the command, because desktop apps do not see your shell's PATH. When `--home` or `SB_HOME` is set, the entry also sets `SB_HOME`.
- **Existing configuration:** other servers and settings are kept in their order. The editor-managed VS Code file supports comments and trailing commas. In an existing `secondbrain` entry, `sb mcp install` changes only the command, the arguments and `SB_HOME`; settings such as a limit on the tools, a timeout or other variables stay, and an entry for a remote server is refused. `sb doctor --fix` changes only the part that is broken, so a client with a working `SB_HOME` keeps reading the same data. For files edited directly, each install, uninstall or repair first copies the file to a new `<file>.sb-backup.<token>` and names it; delete the copies you no longer need, because they can hold credentials. Claude Code registration is delegated to its CLI; an entry with settings of your own goes back in through `claude mcp add-json`, which needs Claude Code 2.1.327 or later; when `claude mcp remove` fails, `sb mcp uninstall` reads `.claude.json` and reports an error unless the file shows that there is no entry. For `vscode-local`, an `env` object left empty after `SB_HOME` is taken out goes too, while one with other keys or a comment stays. In a JSON configuration only the `secondbrain` entry is written again: the layout, the order and the numbers of the rest stay as they are. A configuration file that is a symbolic link is refused; edit its target instead. On Unix the copies have the original file's permissions, also those of `sb mcp align`.
- **Registration status:** `sb doctor` compares the data folder that an entry reads, from `--home`, `SB_HOME` or the place of its `sb`, with the one in use. It also reports a Codex entry with `enabled = false` and a client configuration that it cannot read. The MCP row in `sb start` reads known local user configuration files and marks a Codex entry with `enabled = false` as disabled. `sb doctor` reports a broken Claude Code entry in the project or local configuration for you to correct, because `sb` changes only the user configuration. Use the client's MCP status to check whether it can connect. Restart the client after installing and after every update of `sb`: an MCP server that is already running keeps the version it was started with, so new guide topics or tools are missing there until the restart. Quit the client completely: a desktop app can keep running in the system tray or menu bar after its window is closed, and its MCP servers with it.
- **Several profiles:** `sb mcp`, `sb start` and `sb doctor` look at one profile of each client, the one of the current environment. If you keep more than one Claude Code, Claude Desktop or Codex profile, record the folder of each, the current and the default one included: `sb mcp profile add --client codex <folder>`. The folder is the one that `CLAUDE_CONFIG_DIR`, `CLAUDE_DESKTOP_CONFIG_DIR` or `CODEX_HOME` names for that profile; for the default ones that is `~/.claude`, the folder with `claude_desktop_config.json`, or `~/.codex`. `sb doctor` then also reports recorded profiles that do not start the `sb` you run it with or read other data, and profiles whose global instructions (`CLAUDE.md`, or `AGENTS.md` for Codex) lack the current SecondBrain block. Each finding names the file and the command that corrects it, for PowerShell on Windows and `sh` elsewhere. `sb doctor --fix` never writes in a recorded profile, and nothing is searched on the disk. A new profile is therefore not reported, not even when its clients have no registration: register SecondBrain there and record its folder. In PowerShell a suggested `$env:` setting lasts until you close the window. `sb mcp profile list` shows the list and `sb mcp profile remove` stops checking a profile without changing its folder. The list stays on this computer.
- **Repository:** some clients, such as Claude Code in the Claude desktop app, may start the server outside your checkout. The tools then answer that the folder is not inside a Git repository and list the linked ones: the agent passes the right one as `repo`.
