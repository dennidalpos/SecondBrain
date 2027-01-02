# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is in `VERSION` and `cli/Cargo.toml`.

## [Unreleased]

### Added
- Every write to a dossier now records an author signature (`created_by`/`updated_by` on tasks and findings, `[by: ...]` on decisions, `added_by`/`updated_by` on KB sources, and `context_updated_by`/`rules_updated_by`/`greenfield_updated_by` in `repo.json`), shown in `sb task show`, `sb finding show`, `sb context`, `sb start --details`, `sb kb show`, and `sb export`. CLI write commands accept optional `--by` (including `sb kb move` and `sb kb tag`), and `sb task claim` adds optional `--author` so the lease holder stays separate from `updated_by`. MCP write tools require non-blank `by` (or `author` on `claim_task`, `update_task`, and `release_task`) unless `SB_ACTOR` is set, refusing silent fallback to `clientInfo.name`; AI agents sign as `<provider> -> <model>` (for example `anthropic -> sonnet 5.6`). `sb run` exports `SB_ACTOR` to spawned agent processes so nested CLI/MCP calls keep the run's provider/model label. Opening an older `kb.db` migrates missing `added_by`/`updated_by` columns idempotently, and `.sbkb` pack imports accept legacy packs without them while scanning `updated_by` for sensitive data.
- `sb mcp` (`install`, `align`, `uninstall`, `config`, `clients`) and `sb doctor` now support `antigravity` (`~/.gemini/config/mcp_config.json`, overridable via `ANTIGRAVITY_CONFIG_DIR`). When registered, `sb doctor` checks `~/.gemini/config/GEMINI.md` read-only and suggests `sb rules sync --agent-file` if the managed block is missing or outdated. `sb doctor` now performs the same read-only `GEMINI.md` check for `gemini` (`~/.gemini/GEMINI.md`, or `$GEMINI_CLI_HOME/.gemini/GEMINI.md`).
- The built-in guides (`onboarding`, `tasks`, `prepare`, `chat`, `orchestrate`, `sources`, `mcp`) and bundled `secondbrain-context` skill now instruct agents to sign writes as `<provider> -> <model>` with `--by` (or `--author` on `sb task claim`) / required `by` or `author` on MCP.
- `sb doctor` and `sb mcp profile add` now inspect `permissions.allow` in `settings.json` for recorded Claude Code profiles (read-only), reporting partial gaps or missing rules on unaligned profiles with the profile-specific install command and avoiding duplicate warnings for the active profile.
- `sb greenfield [on|off]` (and `sb add --greenfield`) stores a `greenfield` flag in `repo.json` to pause new database migrations while keeping existing ones intact. Enabled projects show the status in `sb start`, `sb start --details`, `sb repos`, `list_repos`, and a fixed `## Greenfield mode` section in `sb context` / `get_context`. The flag is preserved by `sb sync`, Markdown/JSON exports, and `.sbkb` packs (on new dossiers and `--replace`, while `--merge` keeps the local value). The MCP server adds `set_greenfield`, which Claude Code keeps asking before calling.
- The start screen header names the running build next to the version, as in `SecondBrain 3.4.0 (build 67b7411c, release)`, and `sb start --details` adds a Build line with the UTC build time, the release or debug profile and the full source identity, all read from the embedded build marker.
- `installer/build-installer.ps1` (Windows PowerShell) builds the release executable with `cargo build --release --locked` and saves it in `installer/dist` as `sb-<version>+build.<yyyyMMdd-HHmm>-<source>-windows-<arch>.exe`, named from the executable's own build marker, deleting older artifacts there. `-Install` also runs the installed `bin\sb.exe start` to install the new build through the trusted updater; `-WhatIf` shows the steps without changes.

### Changed
- The general rules block (`cli/src/block.rs`, copied into every linked repository's AGENTS.md by `sb rules sync`), the bundled `secondbrain-context` skill and the `onboarding` guide now tell agents to check that a dependency, framework or runtime is still maintained and to prefer an active LTS release over an end-of-life or unmaintained one before adding or updating it. When a checkout already relies on something obsolete, the agent proposes a modern, supported alternative with its trade-offs even when the request did not ask for it, lets the user decide before changing the stack, and records it with `sb finding add` when it does not block the current task. Onboarding notes end-of-life or unmaintained dependencies found in manifests and lockfiles as an Open question.
- The bundled `database-work` skill notes the greenfield exception: when enabled, agents update the base schema directly without creating or running new migrations and leave existing ones untouched until turned off.
- The bundled skills `code-audit` and `secondbrain-context` tell the agent to store a problem that nobody asked to solve with `sb finding add`. Before, `code-audit` proposed tasks for what it found.
- Dependencies updated: `jsonc-parser` 0.35.0, `anyhow` 1.0.106, `serde_json` 1.0.158 and the crates they and the others bring in. When `sb mcp` edits a VS Code configuration that already uses trailing commas, the lines it adds now have them too; everything else it writes is unchanged.
- `sb relink` takes a dossier directly from one remote to another when the root commit recorded for it, or the one of another recorded checkout, is that of the checkout. When the root commit is not known it still refuses, and the message now names the two steps through the local identity.
- Local checkpoints older than 30 days are deleted when a new one is saved. The latest 100 of each repository, the last one of each checkout and the stash patches stay. Before, checkpoints were kept forever.

### Fixed
- `sb run` refuses more Windows acceptance commands that lose a failure when a variable is empty. They name a batch file right behind a variable after `if` or `for`, as in `if exist x %A%check`, or behind several variables, as in `%A% %B%check`, or they have `@`, `(`, `check/x`, `cmd /k` or `cmd /c check` behind `call` and a variable, as in `call %A% @check`, also with another separator than a space, as in `%A% call;check/x`. The same goes for a loop variable with a written ending, as in `for %i in (a) do %i.cmd`, and for a missing closing quote, as in `%A% "check`. Before, `cmd.exe` ran the batch file and dropped its exit code, or started nothing, so the check could count as passed. Write `call` right before the program and a space before the `/`, as in `if exist x call %A%check`. Put an argument that starts with `@` or `(` in quotes, as in `call %TOOL% "@args.txt"`.
- `sb run` on Windows reads on where a redirection ends at a separator behind a variable that can be empty, as in `%A% >nul;"echo" x && tool`. The agent is no longer allowed to run `tool` there, because `cmd.exe` looks for a file named `echo`, and a batch file in that place, as in `%A% >nul;check` or `call %A% >nul;check/x`, is found and the command refused. This is so as well where a `^` or a lone `%` leaves open where the name of the file ends, as in `%A% >n^ul;check`. Write the name without quotes to have `tool` allowed.
- `sb run` refuses more acceptance commands that report success although a program failed. On every system this is an `exit` that never runs, as in `tool || echo x || exit 1`. On Linux and macOS it is also a command with only `echo` behind its last `;` or `&`, as in `tool; echo done` or `tool & echo done`. On Windows it is also a group in that place, as in `tool || echo x || (other)`; an argument in quotes right behind `echo` or `rem`, as in `tool & echo."x"` or `tool & rem/"x"`; an `exit` that is only an argument, as in `tool & %A% x exit 1 & echo done`; a `:` or `)` at the start of a command, which makes `cmd.exe` ignore the rest of the line, as in `tool & :x` or `tool & ) & other`, or run nothing at all, as in `:x && tool`; a `rem` before the other commands, which makes `cmd.exe` ignore them, as in `rem x & tool`; a `rem` behind the last `||`, as in `tool || rem x` or `tool || rem/x`; and `@` behind an `&&` with nothing before it that can fail, as in `echo x && @tool || echo y`. Before, these were accepted, so a failed check counted as passed. Write `&&` instead of `&` or `;`, as in `tool && echo done`, remove the `:`, `)` or `rem`, and to keep a message put the exit code in the same group, as in `tool || (echo failed & exit /b 1)` on Windows and `tool || { echo failed; exit 1; }` on Linux and macOS.
- `sb run` on Windows no longer puts `call` before a command of `cmd.exe` when a batch file has the same name, such as `time.cmd` for `time /t`, `rem.x.cmd` for `rem.x` or `start.cmd` for `start /b tool`. Before, `call` started that file, so the check ran something else than what was written. Such a command is no longer refused either where `sb` cannot add `call`, as in `if exist x time /t` or `time/t`. A batch file that `cmd.exe` does start, as in `time.cmd`, `"time" /t` or `.\time /t`, still gets its `call`.
- `sb run` on Windows now catches batch files named like internal `cmd.exe` commands in forms that missed `call` before: `title.x.cmd`, `ver.x.cmd`, `dir.x.cmd`, `echo.x.cmd`, `cd.x.cmd` and `dir.cmd+x` (when `dir.cmd` exists) get `call`, `cd\check.cmd`, `chdir\check.cmd`, `pushd\both` (when `pushd\both` also exists) and `popd\check.cmd` are refused like `color\check.cmd`, and `title.x.cmd/1`, `dir.cmd+x/1` and `cd\check.cmd/1` (also behind `call`) are refused for the missing space before `/`. Before, `cmd.exe` ran those files without `call`, so a bare `exit /b` could lose its failure. Commands where `cmd.exe` runs its own command, such as `pushd\onlycmd`, `cd..` and `title.x`, stay as written.
- `sb run` on Windows refuses `@` or `(` behind `call` also where the `call` follows the file of a redirection that holds a `^` or a lone `%`, as in `%A% >n^ul;call;@tool`. With a blank variable `cmd.exe` starts nothing there and reports success, so the check counted as passed without having run. Write `call` right before the program.
- `sb run` on Windows accepts two ends that keep the failure of a check and that it refused before: `tool || >nul @echo x` or `tool || ^@echo x`, where `cmd.exe` looks for a program named `@echo` and fails, and `tool || call rem/?`, where the help of `call` counts as a failure. `call check /?` is still refused, because it never starts `check`.
- Two messages of `sb run` about a refused acceptance command are corrected. On Windows the proposed `call` keeps the quotes around the name of a batch file that needs them, as in `call "my check"` or `call "date"`: without them `cmd.exe` looks for `my`, or runs its own `date` when the file is missing. For `tool || echo x || other` the message now says that only `echo` runs after a failure, no longer that only `echo` stands behind the last `||`.
- `sb run` names the chosen effort also when the agent keeps its default model, as in `claude (high)`, in its output and in the commit message. Before, the effort was left out there.
- On Linux and macOS `sb` passes over a file on PATH that nobody may execute when it looks for a program, as the shell does. Before, such a file hid the real program in a later folder.
- The MCP tools `start_round` and `update_task` count a task number given twice once, as the commands do.
- The help of `sb mcp install --no-allow` names all tools that keep asking, with `promote_finding`, `start_round` and `close_round`, and the help of `sb mcp align` names Antigravity.
- The identity of a repository no longer holds a part of the credentials when the user name or password in its remote URL contains an unescaped `@`. A repository linked with such a URL gets another identity. To keep its dossier, remove the remote, run `sb relink <old identity>` in the checkout, add the remote again and run `sb relink` with the `local/` identity that `sb repos` then shows.
- `sb check` names a new or changed file of the working tree that it cannot read, for example one that another program holds open, as it does for a file over 2 MiB. Before, a small one was left out without a word, and the output said only how many files had no findings. The commits were and are checked in any case.
- `sb check` reports a token once when it is the whole value of an assignment, as in `API_KEY=` with a GitHub token. Before, the same token gave a second finding, `credential-assignment`, with a fingerprint of its own.
- `sb doctor` and `sb start` report Claude Code settings whose allow rules cannot be checked, for example because `settings.json` is not valid JSON. Before, `sb doctor` found no problems there.
- A source database written by a newer `sb` is refused before anything in it is changed.
- The MCP tools `get_source` and `get_context` refuse a `chunk` or `budget` of 0, as their schema says. Before, the value was ignored without a word. Leave `budget` out to read everything; `sb context --budget 0` still does that on the command line.
- `sb run --sandbox` also keeps the credentials of npm, Cargo, Twine, uv, NuGet, AWS, Azure and Google Cloud out of the environment of the acceptance command, sb's Git steps and hooks. Before, only the SSH, Git and GitHub ones were removed. Tokens under other names still reach them, as the guide now says.

## [3.4.0] - 2026-12-27

### Added
- `sb finding` keeps problems seen along the way apart from the tasks: `add`, `list`, `show`, `promote` (makes it a task with the same number) and `drop`. Task lists, `sb orchestrate`, `sb context` and `sb start` show at most how many there are, and `sb search` finds them. `sb finding add --move-task <ID>` turns an open task into a finding. The MCP server has the same as `add_finding`, `list_findings`, `get_finding`, `promote_finding` and `drop_finding`, without the move.
- `sb orchestrate --start "goal"` opens a round with a closed list of tasks (`--tasks`, by default all open ones), and `--close` ends it (MCP `start_round` and `close_round`). While it is open every new task is stored as a finding, so a round cannot end with more tasks than it started with. It stays open when the session ends, and `sb orchestrate` shows its goal and what is left. Claude Code asks before `promote_finding`, `start_round` and `close_round`. Run `sb mcp install` again to add the allow rules of the other new tools.

### Changed
- The `sb orchestrate` guide makes the agent a team leader that works only on the tasks of the round. It asks everything at the start, orders the tasks by your goal, stores findings instead of solving them unless they stop the work, and proposes at most 3 at the end. Each task gets targeted checks and one commit; the full checks, the security review and the push come once, at the end of the round. It runs one heavy job at a time and does not wait for the checks on the server.

### Fixed
- `sb run` starts a batch file in a Windows acceptance command with `call` also when a redirection with its stream follows the closing quote at once, as in `"check"2>&1`. Before, it took the `2` for a part of the name, so a failed check could count as passed. The agent is not allowed to run a program written this way: put a space before the `2`. In `cmd /c "check" >"log.txt"` and `cmd /c "tool && check"2>&1` it now finds the batch file too and refuses the line without `call`.
- `sb run` refuses an acceptance command whose end hides the result of its programs: on Windows one with only `echo`, `rem` or nothing behind a single `&` that stands outside parentheses, `if` and `for`, as in `tool & echo done` (but not `tool && @other & echo done`, where `@` holds the rest of the line and a failure of `tool` still counts), on Linux and macOS one that ends with a single `&`, and on every system one with only `echo` behind its last `||`, as in `tool || echo failed`. This includes `tool || echo x || other`, where `other` never runs; on Linux and macOS also `tool || echo x; echo y`, `echo` behind a variable or `command`, as in `tool || LC_ALL=C echo x`, and a check that is a variable or `[[ … ]]`, as in `$TOOL x || echo x`; and on Windows `tool || echo.)`, though not `tool || echo)`, which fails. On Windows the rule for a single `&` includes `rem` with its comment right behind it, as in `tool & rem/x`, and an end such as `tool & "call" exit 1 & echo done`, where `cmd.exe` takes `"call"` in quotes for a file and `exit` for its argument. Before, a failed check counted as passed. Write `&&` or remove the end; to keep a message, add an exit code, as in `tool || (echo failed & exit /b 1)` on Windows and `tool || { echo failed; exit 1; }` on Linux and macOS.
- `sb run` refuses a Windows acceptance command that starts a batch file named like a command of `cmd.exe` in the form `"date"/x`, or behind a variable without `call`, as in `%A%"date" x`. Before, it ran the first with a `call` that does not help and the second as written, so a failed check could count as passed. Write `call "date" /x`, with a space, or `call %A%"date" x`.
- `sb run` refuses a Windows acceptance command with `@` or `(` right behind `call`, as in `call @check` or `call (check)`. `cmd.exe` then starts nothing and reports success, so the check counted as passed without having run.
- `sb run` recognizes `cmd` in a Windows acceptance command also right behind a variable, as in `%DIR%cmd`, and refuses it with `/k`, or with `/c` and a batch file without `call`. Before, a failed check counted as passed when the variable held the folder of `cmd.exe`.
- `sb run` on Windows no longer allows the agent to run what follows a quoted name of a command of `cmd.exe` in the acceptance command, as `curl` in `"call" curl x` or `tool` in `"echo" x && tool`, because `cmd.exe` looks for a file with that name. This includes an argument in the same quotes, as in `"time/t" && tool`, and a variable behind `call` that can be empty, as in `call %A% "echo" x && tool`. Write the name without quotes. It also starts the batch file in `"cd" sub && check` with `call`: before, it looked for the file only in `sub`, so a failed check could count as passed.
- `sb run --dry-run` on Windows now adds a note for a program that is not on the PATH and stands in a pipe behind a change of folder, as `tool` in `cd sub && cargo test | tool`. Before, it only listed it as left out. The task is not skipped and the agent is not allowed to run the program.
- `sb run --dry-run` shows the notes "is not in the checkout yet" and "is on a network path" once for each program, also when the acceptance command names it several times.

## [3.3.0] - 2026-12-27

### Security
- `sb check` also compares files and messages with the lines of at least 60 characters in the bodies of open, done and archived tasks. Before, text copied from a task body was not reported. Private rules and the text of the sources are still not compared.

### Changed
- `sb check` now tells which new or changed text files of the working tree it skips for being larger than 2 MiB, without changing its exit code. Before, it skipped them silently until they were committed. Files that match the last commit are not listed.
- `sb sync` also names the text files over 2 MiB that are new or changed and that only its scan of the outgoing commits reads; the exit code is the same. Before, it did not mention them.

### Fixed
- `sb run` recognizes a batch file in a Windows acceptance command also in spellings such as `check,1`, `@"check"`, `cd sub & check`, `call rem x & check` or `cmd /c check`, and starts it with `call`. Where it is not certain which word is the program, or where `call` does not help, as in `check/x`, `"check` or `cmd /c "check"`, it refuses the line and says what to write. Before, these lines ran without `call`, so a failed check could count as passed.
- `sb run` refuses a Windows acceptance command with `call check/x` or `cmd /k`, which lose the exit code, and one in which `call` meets a `/?` without quotes, as in `check /?`, because `call` then shows its help and does not start the file. Before, a failed check could count as passed in the first two, and the third never ran the check.
- `sb run` on Windows no longer allows the agent to run `x` when the acceptance command, the **Commands** answer or `--allow-cmd` names `C:\bin\tool.exe/x`, where `x` is an argument. Before, it took the text behind the last `/` for the program.

## [3.2.0] - 2026-12-26

### Security
- `sb check` also compares files with the titles of archived tasks, with archived decisions and with the titles and summaries of earlier revisions of the sources. Before, text copied from these was not reported. Task bodies, private rules and the text of the sources are still not compared.
- The pre-push hook blocks the push when it gets a line from Git that it cannot read, and it reads refs with a space in their name. Before, it skipped such a ref without checking it.
- `sb check` looks at the content of a tag that names a file or a folder instead of a commit, finds every credential in a line and not only the first, reports the address in a `mailto:` link, and reads UTF-16 files with a byte order mark.
- `sb` drops the variables that point Git at another repository, such as `GIT_DIR` and `GIT_WORK_TREE`, before it calls Git. Before, a command started from a Git hook or alias could read or change another repository than the one of its folder.

### Added
- The release archives hold the notices of the Rust standard library and, on Linux, of musl, which are linked into `sb`.

### Changed
- `sb sync` keeps the decisions of both machines when both added some (`merge=union` in the `.gitattributes` of the data folder). Before, the second machine always got a conflict. A line that one machine removed can come back this way.
- `sb run` starts the batch files it recognizes in a Windows acceptance command with `call`, and refuses a line in which `^` or `%` makes that unsafe, or which names a batch file behind `if` or `for` without `call`. Before, a batch file that ends with a bare `exit /b` reported success also when it failed, so a failed check could mark the task done.
- The MCP tools refuse an argument that they do not know and name the ones they take. An unknown tool is an error of the protocol (`-32602`), and a message that is not a request gets `-32600`. Before, a mistyped argument was ignored and such a message got no answer.
- `sb mcp install`, `sb mcp uninstall` and `sb doctor --fix` change only the `secondbrain` entry, or the allow rules, in a JSON configuration. Before, they wrote the whole file again with another layout, and very large numbers lost digits.
- `sb kb search --limit 0` is refused. Before, it showed one source.

### Fixed
- `sb` starts Claude Code with `CLAUDE_CONFIG_DIR` only for a profile with a folder of its own. Before, it also set the variable to the home folder, so Claude Code wrote its backups, copies of `.claude.json`, to `backups` in the home instead of `~/.claude/backups`.
- `sb sync` no longer drops work when one machine archives a task that the other one opens again or that another open task depends on: the task comes back from the archive. A new task of one machine is no longer moved into the archive when the other one archived all of its tasks.
- `sb sync` holds the locks of the dossiers while it works, names the files of a conflict, says whether its attempt was undone, and accepts a remote whose address Git rewrites with `insteadOf`.
- `sb sync` and `sb doctor` find a number that an archived task and one in `tasks/` share, and give the second one a new number. Before, they compared only the tasks in `tasks/`.
- `sb task archive` keeps the lines that continue a decision with it.
- A repository with a very long name gets a shortened folder name in the data folder, and a very long name of an original file is cut. Before, the file system refused them.
- `sb import --pack --merge` does not add archived tasks and decisions a second time, `--replace` backs up the archive too, and the pack export names the sources that an import would refuse.
- A text that was stored before can be stored again after it was replaced by a newer revision.
- `sb search` says when the sources of a repository cannot be searched. Before, it left them out without a word.
- `sb import` reads agent instructions with a byte order mark, and a checkpoint can be restored whatever the owner set for `git diff`.
- `sb run` keeps the changes inside a submodule and holds the task for you, keeps the reason of a blocked task when it may not commit, tells a task that was started by hand from a blocked one, follows a program after a line continuation or a change of folder, and removes an isolated worktree that Git left behind.
- `sb doctor` and `sb start` report a client configuration that cannot be read or is not valid. Before, it counted as not registered. `sb doctor` also reports an entry that reads another data folder because of `--home` or because it names none, and a Codex entry with `enabled = false`.
- `sb doctor` and `sb mcp profile` take a folder or program under another spelling, for example through a link, for the same one, and look for `.claude.json` in `~/.claude` when `CLAUDE_CONFIG_DIR` names that folder.
- `sb rules show` and the MCP tool `get_rules` stop with an error when the dossier of the checkout cannot be read. Before, they showed only the general rules.
- When the dashboard of a new build fails, the previous build comes back also when the new file is gone, for example because an antivirus removed it. When the file cannot be read, the error names the backup.
- A closed standard error no longer ends `sb` with exit code 101.
- The value of a long option can start with `- `, such as an item of a list. The examples for `sb skill add` and `sb skill remove` in the help use a name that the commands accept.

## [3.1.0] - 2026-12-25

### Added
- `sb mcp profile add`, `list` and `remove` record the folders of further Claude Code, Claude Desktop and Codex profiles on this computer. `sb doctor` checks the MCP registration and the global instructions of each and names the command that corrects a problem. It only reports, also with `--fix`. Before, it saw only the profile of the current environment, so a gap in another one stayed unseen.

### Fixed
- `--client` of `sb mcp install`, `align`, `uninstall` and `config` works in any case, such as `--client Codex`. Before, the option accepted it and the command then refused it as an unknown client.

## [3.0.0] - 2026-12-24

### Removed
- The conversion of data written by SecondBrain 2.0.0 or older: dossier folder names, task files without a stable key, dependencies kept only by number, the first format of `kb.db`, packs exported by 1.0.0 and checkout folders in `repo.json`. Such data is refused and stays as it is. To convert it, run `sb doctor --fix` once with [SecondBrain 2.2.0](https://github.com/dennidalpos/SecondBrain/releases/tag/v2.2.0); the message for each case says what to do.
- `sb start` and `sb doctor --fix` no longer update a pre-push hook that 1.0.0 installed. It still works, but scans the whole history of a new branch. To renew it, run `sb check --uninstall-hook` and then `sb check --install-hook`.
- The `v4 id` line of `sb task show`. A `legacy_id` in a task file is kept there as an unknown field.

### Changed
- `sb orchestrate` tells the coordinating agent to create tasks only with your approval. Work found during a round is noted in the task where it came up and proposed in the final report, and a large task is split only after you agree. Before, every finding became a new task, so a round could end with more open tasks than it started with.
- `sb sync` keeps `context.md.bak`, the previous context of a repository, out of Git. A copy that an earlier version already committed stays in the remote and its history until you remove it, for example with `git rm --cached` in the data folder.

### Fixed
- On Windows an updated or restored `sb` has the permissions of its folder again, plus those set on the file itself; an entry that the folder gives anyway is not listed a second time. Before, it kept those of the private staging folder, so only its owner and SYSTEM could read or start it. The next update by this version also repairs such a file.
- `sb run` reads the programs of an acceptance command as the shell does. Before, `2>&1`, `if exist ...`, a script such as `.\check.cmd` or a quoted `|` made it look for programs that do not exist, so it skipped the task on every run; and quoted text could allow a program, as in `git log --grep "fix; curl it"`.
- Files of the repository named by a task, such as `./check.sh`, are left out of the programs that the agent may run without asking: the agent could change them to run anything. `--allow-cmd ./check.sh` allows one.
- `sb run --dry-run` shows the tasks that would be skipped because a program is missing, and tasks that are skipped before their agent starts do not use up `--limit`.
- Commit messages of `sb run` no longer hold the agent's reason, the output of the acceptance command or the full path of a custom agent program. They name the outcome in a fixed word and the program by its file name; the rest stays in the task and the log. Commits made by earlier versions keep their messages, and `sb check` still scans them before a push.
- `sb run` reads the result of an implementation round from standard output only, as it does for a review. Before, a line on error output replaced it, so a task that the agent reported as blocked could count as done and be committed. A custom agent command must write its `SB-RESULT` line to standard output.
- A result such as `SB-RESULT: done except the migration` marks the task as needing you, with that text as the reason. Before, it counted as done.
- `sb run` handles Ctrl+C, Ctrl+Break, a closed terminal and, on Linux and macOS, `SIGTERM`: it stops the agent, check or hook that is running with everything it started, sets the task back to `todo` with a note, keeps the edits in the checkout and ends with exit code 130 (129 or 143 for the other signals). Before, the agent could go on editing without a timeout while the task stayed claimed.
- On Windows the agent also stops when `sb` itself is killed. On Linux and macOS, processes that an agent, check or hook leaves in the background are stopped when the step ends, as on Windows.
- `sb run` goes on when the reader of its output goes away, as in `sb run | head`. Before, it ended halfway and left the claim and the edits behind.
- `sb mcp install` keeps the other settings of an existing `secondbrain` entry in every client, Claude Code included, and refuses an entry for a remote server. Before, it replaced the whole entry in Claude Desktop, Claude Code, Cursor, Copilot, Windsurf, Devin and Gemini CLI: a limit on the tools became all tools, and timeouts and other variables were lost.
- `sb doctor --fix` changes only the broken part of an MCP registration. Before, a repair of the command also dropped or replaced a working `SB_HOME` or `--home`, so the client could read other data.
- `sb mcp install`, `sb mcp uninstall` and `sb doctor --fix` copy a client configuration they edit to a new `<file>.sb-backup.<token>` before each change, and name the copy. Before, only the first change was backed up.
- When `claude mcp add` fails and the previous Claude Code registration cannot be put back, `sb mcp install` keeps it in a private file and names that file. Before, the error showed the whole entry, with any credentials in it.
- `sb export` and `sb kb export` refuse to write a file when Git cannot say whether the target is inside a repository, for example because it cannot read its configuration, and show Git's reason. Before, such an export could put the private dossier into a checkout. Exports into the data folder still work.
- `sb relink` stops when Git cannot read another recorded checkout of the dossier that still exists. Before, it skipped that checkout in the checks that keep a dossier from moving to another history or losing a checkout without the remote.
- When Git cannot read a folder, `sb start` and the commands that need a checkout give Git's reason. Before, they said that the folder is not in a Git repository. `sb context` and task updates name the recorded checkouts that Git cannot read, which they left out without a message.
- `sb run` counts untracked files and submodule changes also when the Git settings hide them (`status.showUntrackedFiles`, the `ignore` setting of a submodule). Before, it started with such files in the checkout and could commit them or send them to the reviewer, and it reported "no file changed" for a task that only created a file.
- An acceptance command with a line break is refused by `sb task add`, `sb task set` and `sb prepare`, and `sb run` skips a stored task that has one before it starts the agent. Before, Windows ran only its first line, and on Linux and macOS only the result of the last line counted, so a failing check could mark the task done. Join the commands with `&&` or put them in a script file.
- On macOS, `sb doctor` and `sb start` ignore the case of a recorded checkout folder, as the rest of `sb` does. Before, the same folder written with another case could be reported as changed or not recorded, and its double record was not found.
- A checkpoint that was killed while it wrote no longer leaves its `.pending-*` folder, with patches of any size, in the dossier: the next capture of that repository removes it.
- Task commands and MCP task tools are refused when Git cannot say which checkout the current folder is in, for example because it cannot read its configuration, also outside a checkout. Before, a command run inside one checkout could then change the tasks of another repository.
- `sb check`, also in the pre-push hook, stops with an error when it cannot read the sources of the repository in `kb.db`. Before, it reported no findings although the titles and summaries of the sources were not checked.
- `sb doctor --fix` keeps a recorded checkout when Git is missing, does not trust the folder or cannot read its configuration, and reports the reason. Before, it forgot such a checkout as no longer a Git repository.
- A `rules.md` that cannot be read, for example because it is not UTF-8, is an error. Before, it counted as empty: `sb rules sync`, `sb add` and `sb doctor --fix` wrote the managed blocks without the general rules.
- `sb rules sync` updates the other repositories when it cannot write one of the files, then ends with an error that names it. Before, it stopped at the first one.
- `sb rules show --repo` refuses an unknown repository. Before, it showed only the general rules.
- `sb import` keeps lines such as `@Override` inside a fenced code block. Before, it dropped them as pointers to a file.
- `sb run` follows `cd..`, `cd /d`, `pushd`, a drive such as `D:` and a folder name with spaces in a Windows acceptance command. Before, it looked for the programs after them in the wrong folder: it could skip the task on every run, or let the agent run a script of the repository without asking.
- Interpreters named with a version or as a Windows launcher, such as `node20`, `php8.3` or `npx.cmd`, and `git.cmd` are left out of the programs that the agent may run without asking. `--allow-cmd` allows one.
- `declare`, `let` and `typeset` in an acceptance command are read as commands of the shell. Before, a task that used one was skipped because of a missing program.
- When a post-checkout hook fails after `sb run` made its branch, the error names that branch and how to go back. Before, the checkout stayed on the new branch without a word about it.
- `sb task prepare` compares the programs it shows with the checkout, as `sb run` does. Before, on Windows it could list a script of the repository that `sb run` leaves out.
- A checkpoint that was killed while it saved a stash no longer leaves the unfinished patch in the dossier: the next capture of that repository removes it.
- `sb mcp install`, `sb mcp align`, `sb mcp uninstall` and `sb doctor --fix` keep the line endings and the byte order mark of a Codex configuration, and do not write a file that is already right. Before, one change turned every CRLF into LF, also inside strings.
- `sb mcp install` and `sb mcp uninstall` name your own Claude Code rules, such as `mcp__secondbrain__*`, that also approve the tools for which Claude Code should ask. Before, the output said that it still asks for them.
- `sb mcp install`, `sb mcp align` and `sb start` say when the Codex entry has `enabled = false`. Before, it looked like a working registration.
- `sb doctor` reports a broken Claude Code entry in the project or local configuration for you to correct. Before, `--fix` added a user entry beside it, which Claude Code does not use there.
- `sb doctor` and `sb start` find a registration in a Gemini CLI settings file with comments.
- When the permission rules of Claude Code cannot be changed, `sb mcp install` and `sb mcp uninstall` still say what they did with the registration, and a settings file that another program changed meanwhile is left alone.
- `sb start` no longer pauses the repairs of managed files because of a build that the trusted updater does not install: one that was rolled back, or one of the trusted checkout that waits for a commit or a new build.
- The trusted updater refuses a build when a source file changed after the build started, and a checkout that Git does not track, such as a folder that an outer repository ignores. Before, code that nobody committed could be installed in these cases.
- The trusted updater rolls a new build back when its dashboard takes more than two minutes, and names the backup before it starts the build. After a rollback it reads the trust setting again before it tries another build. Before, a build that hung blocked `sb start` with no hint of the backup.
- The trusted updater removes the staged files that an interrupted update left beside `sb`, names a release build that it skipped for a debug build, and no longer deletes the only backup of an older build after a rollback on Windows.
- On Linux and macOS, `sb start` works in a home folder that others can write when no update source is trusted. Before, the update check stopped it with an error.
- Task lists that show only some tasks, such as MCP `list_tasks` with a status, `sb prepare` and `sb orchestrate`, name every open blocker of a task. Before, a blocker that was not in the same list was left out.

## [2.2.0] - 2026-12-23

### Changed
- `sb start` and `sb` without a command list every command by area, with a short description, between the tasks and the next step. Before, the commands were only in the menus, such as `sb start work`.
- The `sb orchestrate` guide and the user guide say that subagents run inside the same chat and not as separate sessions, and the guide asks the coordinator to tell the owner when each one starts and what came of it.
- A task that leaves `doing` has no holder any more, whoever changes its status. Before, a task closed or reopened without naming the holder was still listed as held and could not be claimed again until the lease ran out.
- `sb run` refuses options that it ignored before: `--limit 0`, `--timeout 0`, `--task` with `--all` or `--limit`, and `--model` or `--effort` with `--agent-cmd`. `--dry-run` with `--agent` refuses the model and effort that a run refuses, and `--dry-run --sandbox` with `--agent` or `--agent-cmd` refuses where a run would refuse because of the sandbox. `sb check --install-hook` and `--uninstall-hook` refuse `--json` and `--history`. Scripts that pass such combinations now fail.

### Fixed
- A home folder written as a `file:` address, such as `file:///home/<name>`, also with the colon of a Windows drive written as `%3A`, is treated as a path in a home folder, so `sb check` may now report such addresses. Before, they were not found, and an exported pack kept an origin written that way, with the user name.
- `--json` output, `sb export` to standard output, `sb completions`, `sb skill show`, `sb rules show` and `sb mcp config` are never colored. Before, `SB_COLOR=always` or a terminal put color codes into them, which broke JSON readers and completion scripts and could end up in a saved skill, rule or configuration.
- In a terminal, `sb` shows control characters in its output and messages in a visible form such as `\x1b`. Before, a task title or other stored text could recolor, move or rewrite what the terminal shows. Piped output, MCP answers and stored data do not change.
- The examples in COMMANDS.md for `sb kb tag` (also in `sb commands` and the start menus), `sb kb list --tag`, `sb start --update-from`, `sb mcp install --no-allow`, `sb run --allow-cmd` and `sb run --sandbox-allow-domain` are corrected. Before, they failed, found nothing or had no effect.
- `sb mcp install` and `sb mcp uninstall` keep the UTF-8 byte order mark of a Claude Code settings file when they change its allow rules. Before, they wrote the file without it.
- `sb kb list --tag` and MCP `list_sources` refuse more than one tag. Before, `--tag a,b` filtered by the first tag only and said nothing about the others.
- MCP `list_sources` refuses an unknown PARA group in a repository without sources too. Before, it answered that there were none.
- `sb forget` removes the search index, which the next search rebuilds, and says so when it cannot. Before, the text of the deleted dossier stayed in `index.db` until the index was rebuilt.
- `sb forget` keeps other searches out of the index while it works, and deletes nothing when a search does not finish within 10 seconds. It also removes the index when the deletion fails halfway. Before, a search running at the same moment could write the deleted text back into the index. Clients that still run an earlier build do not take part in this, so restart them after the update.
- On Windows, `sb forget` tries the deletion again for about 2 seconds while a file of the dossier is in use, for example because a search has its knowledge base open. Before, such a file stopped the deletion halfway, after the backup was made.
- `sb relink` removes the search index when the dossier takes another identity, and the next search rebuilds it. It changes nothing when a running search does not finish within 10 seconds. Before, the text stayed in `index.db` under the old identity until `sb doctor --fix`.
- `sb relink` names a folder that is in the way of the dossier's new identity and is not a dossier, because it has no `repo.json`, and says to move or delete it by hand. Before, it suggested `sb forget`, which cannot find such a folder.
- `sb relink` says when another program wrote to the old dossier folder while the dossier was renamed, and what to do with that folder. Before, a task, decision or context saved at that moment could end up in the old folder without a word.
- `sb doctor` reports a search index that still holds text of dossiers that no longer exist or have another identity now, for example because an earlier version forgot or relinked them, and `sb doctor --fix` removes it. The next search rebuilds it.
- `sb doctor` also reports `index.db-wal` or `index.db-shm` left without `index.db`, and `sb doctor --fix` removes them. Before, it reported nothing, although they can hold text of a deleted or renamed dossier.
- `sb export` says how many archived tasks and decisions it left out. Before, they were missing from the Markdown, JSON and pack exports without a word.
- `sb export --format sqlite` leaves out an origin that is a path in a home folder and says how many it left out. Before, `sb kb add` accepted such an origin, but the import of the pack refused all of it.
- `sb add`, `sb rules sync` and `sb unlink` leave an `AGENTS.md` alone when its SecondBrain markers are damaged or doubled, and say so. Before, the text a person had written between such markers was deleted.
- Sources added or changed at the same time by several clients no longer overwrite each other's tags or other changes.
- `sb unlink` and `sb doctor --fix` update the recorded checkouts under the dossier lock, so a checkout added meanwhile is kept.
- `sb task archive` keeps decision lines without a date. Some of them counted as older than any date.
- `sb search` also finds archived tasks and decisions when the search index cannot be used.
- `sb search` and MCP `search` say in the first line when the search index could not be used, and still list the hits from the sources. Before, they searched for the whole text of the query and left out the sources without a word.
- `sb search` with a query of punctuation only, such as `->`, leaves the search index alone. Before, it took the index for damaged and removed it, and the next search had to rebuild it.
- On Linux, two checkouts whose folders differ only in upper and lower case are recorded separately.
- Programs are no longer looked up in the current folder when `PATH` has an empty or relative entry.

### Security
- The pre-push hook and `sb check --history` check the messages of annotated tags. Before, a secret, personal data or dossier text in a tag message was published without a finding.
- `sb kb add` and MCP `add_source` check title, summary and origin for secrets and personal data, not only the text, and `update_source` checks a new title or summary. The user can still agree to keep them (`--allow-sensitive`, `allow_sensitive`). A path in the home folder is accepted as an origin.

## [2.1.1] - 2026-12-22

### Added
- `sb run --agent claude` accepts the models `claude-opus-5-6` and `claude-sonnet-5-6` and the alias `fable`, also offered in the terminal question. The names accepted before still work.

### Changed
- The `sb orchestrate` guide lets the coordinator do a task of a few commands itself, without starting a subagent, if the go-ahead named it. The claim, checks and closing are the same as for any other task.

## [2.1.0] - 2026-12-22

### Added
- `sb orchestrate` prints the open tasks of a repository in four groups (ready, to prepare, claimed, waiting) and a guide that makes the agent of the current chat their coordinator: it prepares every task and collects the authorizations first, asks for one go-ahead, then delegates one writing task at a time to subagents, whose model is never above its own, and verifies the results. The command only reads and starts no process; the model ceiling is an instruction to the agent, which `sb` cannot enforce. The guide is also in `sb guide orchestrate` and MCP `get_guide`.

## [2.0.12] - 2026-12-22

### Changed
- `sb decide` and MCP `add_decision` drop a date written at the start of the text (`YYYY-MM-DD:`) when it is the UTC date `sb` adds or one day before or after it, so an entry no longer starts with two dates. Any other date stays, a text with nothing after such a date is refused as empty, and existing entries do not change. The command help and the tool description say that `sb` adds the date.

## [2.0.11] - 2026-12-22

### Fixed
- Documentation: the user guide said that `sb check` skips commit messages and merge results, which it scans, and that any value of `NO_COLOR` turns colors off, while an empty one counts as not set; the README named an old version.
- `sb mcp install --client vscode-local` removes the `env` object when the `SB_HOME` it takes out was its only content, as it already did for Codex. An `env` with other keys or a comment stays.
- `sb mcp uninstall --client claude-code` reports a failed `claude mcp remove` as an error unless the user configuration shows that there is no entry. Before, any failure whose text contained "no ", such as "no permission", passed for a missing entry.

## [2.0.10] - 2026-12-21

### Fixed
- On Windows, `sb start` tries for up to two seconds to replace the installed executable when another process, such as an antivirus scan, still has it open. Before, an update or its rollback could fail at once with os error 32.
- `sb check` reports the same findings for a committed line over 1 MiB as for a short one: the start of a piece no longer counts as the start of the line or of a word, which could report a path or part of an address that is not there, and an inline ignore marker covers the whole line instead of its piece.

## [2.0.9] - 2026-12-20

### Fixed
- `sb start` with a trusted checkout installs the release build when `cli/target/release` and `cli/target/debug` both hold a build of the current source, and a release build replaces an installed debug build of the same source. Before, the newest build won whatever its profile, and once a debug build was installed the release build of that source was ignored. Builds now name their profile in the build marker; earlier versions still read it.
- `sb run` reaps, in the background, a child it stopped because its status could not be read, as it already did after a timeout, so no defunct process stays behind on Unix. A test now covers that path.
- `sb check` holds at most 1 MiB of one line of a committed file in memory. A longer line is scanned in pieces that overlap by 4 KiB, so a secret or dossier text crossing a cut is still reported once, with its line number.

## [2.0.8] - 2026-12-20

### Added
- New bundled skill `community-skills`: points to reviewed third-party skills for test-driven development and debugging (Superpowers), React and web interface guidelines (Vercel), cleanup of AI-generated code (Cursor) and dashboards, forms and tables (No Slop UI). It copies nothing and asks before installing.

### Changed
- The bundled skill `anthropic-skills` is now `official-skills`: Anthropic's skill rules reserve `anthropic` and `claude`, so a client may refuse the old name. `sb start` and `sb skill update` remove the old copy when it is unchanged; a copy you edited stays as your own skill, and `sb skill remove anthropic-skills` deletes it.
- Bundled skills corrected: `rust-checks` covers every package of a workspace, `file-to-markdown` gives the image limits of current Claude models, `billion-context` names the attribution term in its license, `security-review` lists SSRF and CSRF under A01, `web-ui-audit` checks reflow at 320 px, `ui-ux-review` separates the contrast thresholds, `dotnet-wpf-checks` and `repo-map` know `.slnx`, and `github-hardening` dates its sources.
- Dependencies updated: `rusqlite` 0.44.0 and `toml_edit` 0.25.22. No change in behavior.
- `sb guide onboarding` (MCP `get_guide`) includes `sb import`, which copies the rules an existing repository already has into its dossier.
- `CREDITS.md` lists every direct dependency; `clap_complete`, `jsonc-parser`, `sha2` and `toml_edit` were missing.

### Fixed
- `sb relink` renames a local dossier to the GitHub identity when the checkout got its remote after `sb add`. Before, it reported success but the dossier stayed local, `sb doctor` kept reporting it, and a second clone started with an empty dossier. It refuses when a dossier for that remote exists, the Git history differs, or another recorded checkout lacks the remote. `sb doctor` and `sb add` now name the command, and `sb add` reports the identity the dossier really has.

## [2.0.7] - 2026-12-20

### Fixed
- `sb run` keeps only the last 8 MiB of standard output and of standard error from each agent, acceptance command and Git step. Before, everything was held in memory until the process ended or timed out, so a command that kept printing could grow sb's memory for the whole timeout. The result and review lines are at the end and are still read, and the run log says how many earlier bytes were dropped.
- `sb mcp` answers JSON-RPC batches, which protocol 2025-03-26 requires servers to accept: each request in the array gets its reply in one array, and an invalid entry, an empty array or an `initialize` inside a batch gets an "invalid request" error. Before, an array got no reply at all and the client kept waiting.
- `sb run --sandbox` also clears a credential helper set through `git -c` (`GIT_CONFIG_PARAMETERS`) in the environment sb was started from. Git reads that variable last, so such a helper stayed available to the acceptance command and Git hooks.
- `sb sync` no longer publishes the policy files `sb run` writes for Gemini CLI 0.68 and later (`policies/` in a dossier), and a task skipped because a program is missing no longer leaves one behind. Files a data folder already tracks stay tracked until you remove them with `git rm --cached`.
- The commit scan of `sb check`, the pre-push hook and `sb sync` reads blobs line by line instead of holding each one in memory. Every text blob is still scanned, whatever its size.
- On Windows, `sb run` finds a program named with its extension, such as `claude.exe` in `--agent-cmd` or in a task's commands. Before, it looked for `claude.exe.exe`.
- `sb run` stops the process tree it started when checking on the process fails, instead of leaving it running.

## [2.0.6] - 2026-12-19

### Fixed
- `sb export --out` for the text formats (Markdown and JSON) creates the output file itself before writing it, as the SQLite pack export does since 2.0.3. Before, it checked that the file did not exist and then renamed its temporary file over the path, so a file created there in the meantime was replaced. A link at that path is no longer replaced either, and a failed write removes only the file the export created.
- MCP tools reject an optional argument of the wrong type instead of ignoring it. Before, a `repo` that was not a string fell back to the repository the server runs in, so `add_task`, `update_task` or `claim_task` could change another dossier than the one meant; `needs_user`, `body`, `status`, `topic`, `allow_sensitive`, `confirmed` and `allow_commit` were also dropped silently. Arguments that are not a JSON object are refused, and `get_rules` reports a `repo` that does not resolve instead of answering with the general rules only.
- `sb sync` scans a file that is not valid UTF-8 before committing, as `sb check` does, and no longer follows links. Before, such a file was committed unscanned and only the scan of the outgoing commits stopped the push, so a secret in it had to be removed from the data folder's history.
- `sb run` keeps more programs that run other commands out of what a task can allow: `time`, `setsid`, `stdbuf`, `unbuffer`, `ionice`, `chrt`, `taskset`, `flock`, `nsenter`, `unshare`, `chroot`, `su`, `runas`, `parallel`, `strace`, `ltrace`, `systemd-run`, `caffeinate`, `arch`, and the interpreters `pypy`, `tclsh`, `wish`, `expect`, `Rscript` and `julia`. An acceptance command such as `time cargo test` used to pre-approve `time <anything>`. `--allow-cmd` still allows them.
- `sb check --uninstall-hook` reports a pre-push hook it cannot read instead of saying that no hook is installed.

## [2.0.5] - 2026-12-18

### Added
- New bundled skill `file-to-markdown`: agents convert PDF, Office, HTML, EPub and scanned files to Markdown locally (MarkItDown, or Docling for scans and complex layouts) and read only the sections they need, query large spreadsheets instead of loading them, resize and crop images, and filter long logs. It keeps conversion local by default and asks before installing tools or using cloud or model-based options. `sb skill update` installs it.
- New bundled skills `rust-checks`, `docker-checks` and `android-kotlin-checks`: the checks to run before committing Rust, Docker or Android / Kotlin changes. A stored copy with the same name is replaced by the bundled one, and a copy that differs is kept as `SKILL.md.bak`.
- New bundled skill `anthropic-skills`: points to Anthropic's official skills (skill-creator, webapp-testing, mcp-builder and the document skills) with the same rules as the other pointer skills: official sources, ask before installing, nothing copied.

### Changed
- The bundled skills `repo-map`, `review-checklist` and `ci-failure-triage` are now generic. They are installed for every repository but used to describe only SecondBrain's own layout and checks; those rules now live in this repository's `AGENTS.md`.
- `security-review` follows the OWASP Top 10:2025 and ASVS 5.0 chapter numbers (it cited the 2021 list and ASVS 4.0) and has a software supply chain step for the new A03 category. `ui-ux-review` and `web-ui-audit` give the WCAG 2.2 AA minimum touch target (24 by 24 px) and keep 44 px as a recommendation.

## [2.0.4] - 2026-12-16

### Changed
- After a successful self-update, `sb start` deletes older backups of the executable and keeps the last two: the one it just made and the most recent earlier one. Before, every update left a `sb.backup-<token>` copy (about 13 MB on Windows) that was never removed. Only files named like those backups are touched, nothing is pruned if another `sb start` replaced the installation meanwhile, and a backup still in use (for example by a running MCP server) is skipped until a later update. The output says how many were removed.

## [2.0.3] - 2026-12-16

### Fixed
- `sb export --format sqlite` creates the pack file itself before writing it, and a failed export removes only that file. Before, it checked that the file did not exist and later removed whatever was at that path on failure, so a file created there in the meantime could be deleted.
- The message after a self-update shows the backup of the previous build as an ordinary Windows path, without the `\\?\` prefix, as do the restore hints when an update fails.

## [2.0.2] - 2026-12-16

### Security
- `sb kb compact` drops a chunk as an exact duplicate only when its normalized text equals a chunk already kept. Before, an equal FNV-64 hash was enough, so a crafted chunk (for example from an imported pack) with a colliding hash could remove a different local chunk. Nothing stored changes.

## [2.0.1] - 2026-12-16

### Security
- `sb run` no longer lets a task grant the shell builtins `eval`, `exec`, `source`, `.`, `command` and `builtin` or the script hosts `cscript`, `wscript`, `mshta` and `osascript`: like shells and interpreters they run any command, so only `--allow-cmd` allows them.
- `sb check`, the pre-push hook and `sb sync` read `.sbcheck-ignore` from the Git index, as documented, instead of the working tree: an untracked or Git-ignored copy can no longer silence findings. The report warns when the file is untracked or has unstaged edits; stage it with `git add .sbcheck-ignore` to apply it.
- `sb run --agent-cmd` needs `--task`, `--limit N` or `--all` (asked for in a terminal), like the known agents. Before, a custom agent command without them ran every ready task without asking.
- `sb import --pack` no longer trusts the text hash a pack claims for each source: it is derived from the pack's chunks before deduplication and storage, so a damaged or crafted pack cannot skip a different local source as a duplicate or make a later `sb kb add` of unrelated text fail as "already stored". `sb kb add` and later imports compare both hash forms, so the same text is still found once.
- Source deduplication in `sb kb add` and `sb import --pack` uses SHA-256 instead of FNV-64, which is not collision-resistant: crafted pack text can no longer collide with a different local source. Existing sources are rehashed from their stored chunks the first time the database is opened, so the same text is still recognised (new dependency: sha2, from RustCrypto).

### Fixed
- `sb check --json` prints the warning about an untracked or unstaged `.sbcheck-ignore` on stderr. Before, only the text report showed it, so tools reading the JSON never learned that the file was not applied. Stdout is still the same findings array.
- `sb mcp install`, `sb mcp uninstall` and the registration check accept a plain JSON client config saved with a UTF-8 byte order mark (common on Windows) and keep the mark on write. Before, install failed with a misleading "comments or trailing commas?" error and the registration was reported missing.
- `sb mcp install --client claude-code` puts the previous `secondbrain` registration back (through `claude mcp add-json`) when `claude mcp add` fails after removing it. If that fails too, the error says the registration was removed and shows the command to restore it.

## [2.0.0] - 2026-12-16

### Added
- `sb context --set` and MCP `set_context` save the previous context in `context.md.bak` and stop if the backup fails.
- `sb mcp install --client claude-code` pre-approves the SecondBrain tools: it adds one `mcp__secondbrain__<tool>` rule per tool to `permissions.allow` in the Claude Code user `settings.json`, so a fresh install no longer asks before each tool call. Claude Code still asks before `prepare_task`, `prepare_queue`, `claim_task`, `link_repo` and `set_repo_rules`, so a prompt injection cannot confirm a handoff or commit, or rewrite the repository rules, on its own. Other settings are kept and the file is backed up first; `--no-allow` skips it, and `sb mcp uninstall` removes only those rules.

### Changed
- **Breaking:** the default data folder is `repo_data` in the SecondBrain checkout `sb` runs from (ignored by Git), or beside the executable outside a checkout. `sb` no longer uses `%LOCALAPPDATA%\sb`, `~/Library/Application Support/sb` or `~/.local/share/sb`. To keep existing data, move that folder to the new `repo_data` and run `sb doctor --fix`. `SB_HOME` and `--home` still win.

### Security
- The trusted updater no longer installs a newer build while the trusted checkout has uncommitted or untracked changes under `cli/` or `.claude/skills/`, or when Git cannot read it, and on a clean tree it installs only a build whose source identity matches the checkout's files (build.rs and the updater share `source_id`): `sb start` names the reason and keeps the installed build, so code that was never committed cannot repair the managed files of other repositories.
- serde_json 1.0.157 and serde 1.0.230 replace versions with advisories RUSTSEC-2026-0649, RUSTSEC-2026-0650 and RUSTSEC-2026-0659 (one let deeply nested JSON from an MCP client overflow the stack) and a yanked serde.
- Task commands and MCP task tools run inside an added checkout work only on that checkout's tasks: `--repo` (or `repo`) naming another repository is refused, so an agent at work in one repository does not file, claim or close tasks of another by mistake. Outside any added checkout `--repo` chooses as before. This is a guard for agents, not an access boundary: a command started in another folder can still reach every dossier.
- The pre-push hook that runs `sb check` is on by default: `sb add` (and MCP `link_repo`) installs it, and `sb start` and `sb doctor --fix` install it in recorded checkouts that lack it. An existing shell hook gets a managed block at the top, which hands the pushed refs on to the rest of the hook, and a `pre-push.sb-backup` copy; `sb check --uninstall-hook` removes only the block. Hooks in another language, inside the working tree, or in a folder outside the repository such as a global `core.hooksPath` (which other repositories share) are reported, not changed; an explicit `sb check --install-hook` still writes a shared folder.
- `sb run` no longer derives unrestricted shell access from a task: shells, interpreters and wrappers (such as sh, bash, cmd, pwsh, python, perl, node, npx, env, xargs, sudo, nohup, find) named in the acceptance command or Commands handoff are only allowed through `--allow-cmd`, and `git` from a task is limited to `git status`, `git diff`, `git log` and `git show`. `--dry-run` prints each task's final list. The restriction is best effort: build tools a task names can still run code.
- sb runs Git with `core.fsmonitor` disabled, so a monitor an agent writes into `.git/config` is never run by sb. `sb run` checks the claim and the owner's commit authorization again right before the branch moves, after the hooks and the signature.
- The publication scan finds prefixed credential names (`DB_PASSWORD`, `aws_secret_access_key`), unquoted values and URL-encoded passwords, matches placeholders as whole values, and scans `.sbcheck-ignore` itself.
- Atomic writes keep the permission mode of the file they replace on Unix and are synced to disk; client configuration rewrites no longer widen a 0600 file, and `sb mcp install`/`uninstall` refuse a symlinked configuration.
- Export packs are vacuumed after original names are cleared, so no name stays in free pages. Exports refuse targets inside a Git repository (also through `..`) and existing `--out` files.
- The release workflow builds without write or signing permissions (only license files inside each crate are packaged); a separate job attests and uploads the archives. CI checkouts no longer keep the token.

### Fixed
- `sb forget` deletes a dossier whose recorded folder is now a checkout of another repository (its remote moved to a fork, or the path was reused), naming the folder and leaving it and its dossier untouched; it used to refuse and point to `sb unlink`, which would have unlinked the other repository.
- `sb doctor` names `sb forget <repo>` when a recorded folder is now a checkout of another repository whose dossier records it too and the old dossier has no other checkout; it used to ask only to verify the remote. A renamed remote with no dossier of its own still gets that advice, so a dossier is never offered for deletion by mistake.
- The MCP tools `claim_task` and `get_context` reject a `minutes` or `budget` that is not a non-negative integer, which they used to replace in silence with the default; `claim_task` and `sb task claim` report a zero-minute lease as the one minute it lasts.
- A remote in the `host:path` form with an `@` in the path keeps its repository identity instead of falling back to a local one.
- Local checkpoints work when the dossier lives in a Git-ignored folder inside the checkout, such as the default `repo_data` in the SecondBrain checkout: sb records them when Git ignores the dossier and its checkpoint folder and tracks nothing in it, and still refuses a dossier that would show up in the checkout's own status and patches.
- `sb doctor` reports SecondBrain allow rules missing from the Claude Code settings: a partial set (an older install), or none beside a broken registration that `--fix` re-registers. It never writes them, since they are permission settings and `--no-allow` leaves them out on purpose; `sb mcp install --client claude-code` adds them.
- `SB_COLOR=never` and `SB_COLOR=always` also apply to `--help` and argument errors, which followed only `NO_COLOR` before.
- sb no longer panics when a reader closes the pipe early, as in `sb commands | head`.
- `sb start <area>` menus and `sb commands` no longer overflow the stack in a debug build on Windows: sb runs its commands on a thread with a 16 MiB stack.
- `sb import --pack` numbers chunks and counts their tokens itself instead of copying the pack's values, so a damaged pack cannot break `sb kb show --budget` or search results.
- `sb check` no longer follows a symlink in the working tree to scan a file outside the repository; the link itself is still scanned in the commits.
- COMMANDS.md lists the real default of `sb add --files` (agents,claude,gemini).
- Task numbers used by archived tasks and source numbers of removed sources are never reused (kb.db is migrated to `AUTOINCREMENT` on first open); a kept original is never overwritten.
- `sb kb search` applies `--para` and picks one chunk per source before the limit, so no match is missed. A merged pack source with a known origin becomes the next revision of the local one, with normalized tags, and `sb import --pack` (also with `--dry-run`) lists each local source replaced this way. `kb update` is one transaction.
- The `AUTOINCREMENT` migration of kb.db runs `PRAGMA foreign_key_check` before it commits and rolls back if the rebuild broke a reference; orphans an older build left are kept as they were.
- `sb import` reports the file's own line numbers, and `--dry-run` treats duplicate instruction files like a real import.
- `sb task archive` moves nothing when one destination collides.
- `sb run`: a failed commit blocks the task, records the error and releases the claim; commits and hooks run outside the dossier lock with a deadline; a finished agent or acceptance command is no longer reported as timed out because a background process holds its output; Windows acceptance commands keep their inner quotes; the Commands answer accepts none/n/a and separators, and `sb task prepare` shows the parsed list; a resumed run names where its branch started; `gemini --version` has a timeout.
- `sb run` gives `git status` and its `rev-parse` checks the same deadline as the hooks, so a stuck clean filter or lock no longer hangs the runner, and it stops at once with a clear message on a branch that has no commits yet. Staging, tree and ref steps of the reviewed commit, the branch switch and the commit rollback have the same deadline, and a review index left locked by a stopped Git is removed.
- `sb unlink` refuses a symlinked AGENTS.md, and `sb rules sync` skips it instead of replacing the link.
- Update consent on Unix is written with mode 0600, so it works under umask 002.
- `sb mcp` answers malformed or oversized lines with a JSON-RPC error and keeps serving.
- The build identity covers the bundled skills, so a skills-only rebuild is picked up by the updater.
- A build whose dashboard fails after an update is rolled back and remembered, so later starts do not launch it again; the next eligible build is tried in the same start. `sb start --update-from` clears the list.
- The updater reads executables up to 256 MiB, so a Linux debug build with its debug information is still recognized.

### Changed
- The pre-push check of a new branch, or of a destination whose old commit is not known locally, scans only the commits that the destination remote's tracking refs do not hold (`<tip> --not --remotes=<remote>/*`) instead of the whole history; commits only another remote holds are still scanned. The hook passes the remote to `sb check` (`--remote "$1"`); `sb start` and `sb doctor --fix` update hooks written by older builds, which keep the full scan until then. `sb check` reads commit messages with one `git log` and blobs through one `git cat-file --batch` process instead of one Git process per commit message and per blob: a full `--history` scan of this repository went from 337 s to 64 s with the same findings.
- The MCP tools table of COMMANDS.md is generated from the tool schemas too (examples stay in a small map in mcp.rs, checked against each tool's parameters), and every MCP parameter now has a description for clients.
- The command tables of COMMANDS.md are generated from sb's own command definitions and a test fails when they drift; the richer descriptions that only the document had (`doctor --fix`, `run --sandbox`, `run --allow-cmd`, `import --merge`, `export --out` and others) are now in `--help` too.
- Task lines read `#12 todo P2 Title · needs input` (the same words as the start screen), in the CLI and through MCP. `sb task list`, `sb task ready`, `sb run --dry-run`, `sb kb list` and `sb repos` align their columns; `sb task show` puts dates, blockers, holder, interview and acceptance command in an aligned block under the title. JSON output is unchanged.
- `sb start <area>` lists only its commands (`sb start work`: 13 lines instead of 140); a command page shows one example and its parameters in an aligned column; `sb commands` gives one example per command. Menus fit 100 columns (or a narrower terminal) and wrap long descriptions.
- Options with a fixed set of values (`--status`, `--para`, `--kind`, `--format`, `--client`, `--agent`, `--files` and the guide topic) are checked by the parser: an invalid value lists the accepted ones and suggests the closest. Usage lines say `sb` instead of `sb.exe`, and an unknown name in `sb start <area>` menus suggests the closest command.
- `sb doctor --fix` migrates older data: it renames dossier folders that still use the original name (`github.com--owner--name`) to the current one, writes a `task_key` into task files written before stable task keys (the same key older builds derived from the file name, so recorded dependencies keep their meaning) and records the task key of dependencies kept only by number. A second run changes nothing. Until then, sb refuses such a dossier or task and names the command, instead of reading it. Imported packs from older builds get the same keys. `legacy_id` is kept.
- `sb start` and `sb doctor --fix` report a missing CLAUDE.md or GEMINI.md instead of recreating it, and keep a checkout whose drive or share is not available.
- `sb skill add` and `sb skill remove` refuse the names of bundled skills.

### Removed
- `sb migrate`, the import of the open tasks exported from SecondBrain 4. Tasks already imported keep their `legacy_id`; nothing stored changes.
- The move of a SecondBrain 5 alpha folder `~/.secondbrain` to the data folder, and the `sb doctor` note about it. Move such a folder by hand or point `SB_HOME` at it.
- The lookup of a local dossier by its name without the folder fingerprint; such a dossier is still found through its recorded checkout path.

### Added
- `sb completions <SHELL>` prints a completion script for bash, zsh, fish, PowerShell or Elvish (new dependency: clap_complete, from the clap project).
- In a terminal, sb colors headings, task states, examples and errors; output to pipes, files and MCP stays plain. `NO_COLOR` or `SB_COLOR=never` turns colors off, `SB_COLOR=always` keeps them in a pipe. No new dependency.
- `sb run --sandbox` runs Claude Code, Codex or Gemini CLI inside its own OS sandbox (network off unless `--sandbox-allow-domain` allows a domain for Claude Code) and stops when the agent has none on this platform, such as Claude Code on native Windows. The acceptance command and sb's Git steps then run without credential helpers, askpass, SSH agent, GitHub tokens or network Git transports. The run also stops when the environment (`GEMINI_SANDBOX=false`, `SANDBOX`) or the checkout's Claude settings (`sandbox.excludedCommands`) would switch the sandbox off.
- `sb run --isolated-accept` runs each acceptance check in a temporary Git worktree holding exactly the candidate tree, and holds the task if the checkout changed while the check ran.
- A `.sbkb` import that ends abruptly is finished on the next sb command: an `import-journal.json` written before the dossier files change, with a token stored in the same SQLite transaction, tells whether to keep the import or restore the previous files.
- `sb mcp align` updates the executable in existing Codex, Claude Desktop/Code and Gemini CLI registrations while retaining launch settings and saving a backup.
- Repository linking creates Claude and Gemini instruction imports alongside `AGENTS.md`. The MCP server negotiates supported protocol versions.
- Task claims and unattended runs require a complete owner-confirmed interview. Local commits by the runner require a task-specific authorization.
- `sb start` checks the bundled skills on every dashboard run and refreshes missing or changed copies, preserving local edits as backups.
- `sb run` gives reviewers the observed acceptance result and asks the owner to intervene when correction produces identical feedback.
- Review-enabled `sb run` leaves edits uncommitted and pauses the queue when it has no passing review.
- `sb start`, `sb context`, task status changes and `sb run` capture private local Git checkpoints. The CLI and MCP can resume from saved tasks, live Git state and previously observed edits without a written handoff.
- `sb run` now starts a separate reviewer and retries failed acceptance checks or review findings within a configurable number of implementation rounds. Built-in agents default to two rounds. Custom commands can opt in with `--rounds`.
- `sb run --model default` (also offered in the terminal question) leaves the model to the provider: no model flag is added for claude, codex or gemini, so Gemini without a configured model uses its own automatic selection. Listed models are still validated and an unknown one is still refused.
- `sb skill update` now ships 20 skills: the four repository skills, the pointers to ECC and billion-context, and 14 general ones (code audit, database work, security review, GitHub hardening, language checks for .NET, Go, Node, PHP, Python and PowerShell, web audits, site management and human writing). Third-party skills (Anthropic frontend-design, Vercel web-interface-guidelines, the impeccable summary) are not bundled and stay private.
- `sb forget REPO [--dry-run]` deletes a dossier that no checkout uses any more. It refuses while a recorded folder still exists (run `sb unlink` there first) and copies the dossier to `<home>/backups/<dossier>-<time>/` before deleting it.
- `sb relink` accepts a dossier with a GitHub identity when the checkout has no GitHub remote any more: the dossier is renamed to the checkout's local identity with its context, decisions and tasks, and a refusal still applies when the checkout keeps a GitHub remote, another dossier holds that identity, or the Git history differs.
- `sb skill update [--check]` installs and refreshes the skills shipped with `sb`, keeping a changed copy as `SKILL.md.bak`; `sb start` shows a Skills status row and suggests the command when a bundled skill is missing or older than the build. A test keeps `.claude/skills` and `.agents/skills` identical.
- Skill `billion-context`: a support skill that points to billion-context (MIT, by ranxianglei), a context-compression proxy for very long sessions. It copies nothing, warns that the proxy sees every request, requires the user's approval before installing and credits the author.
- Skill `ecc`: a support skill that points to ECC (Everything Claude Code, MIT, by Affaan Mustafa) for specialised workflows. It copies nothing from ECC, names only official sources, requires the user's approval before installing anything and credits the author.
- `sb prepare [ID] [--json]` lists the tasks waiting for input and the interview an agent runs with the client's structured question tool. The MCP tools `prepare_queue` and `prepare_task` (`ready` or `hold`; the acceptance command stays CLI only) save the handoff, and the guide topic `prepare` describes the flow.
- `sb task archive --older-than DAYS`: moves done tasks last updated more than DAYS days ago to `tasks-archive/` (a task a remaining task depends on stays) and decisions older than that to `decisions-archive.md`, leaving one pointer line in `decisions.md`. Archived tasks and decisions stay in `sb search`, and their numbers are not reused.
- Repository packs: `sb export --format sqlite --out FILE.sbkb` writes one repository as a SQLite file (the `kb.db` tables through `VACUUM INTO`, plus `dossier_files` with the context, decisions, rules and tasks; no originals, no checkout paths) and refuses an output inside a Git repository. `sb import --pack FILE [--repo R] [--merge|--replace] [--dry-run]` checks the pack format, schema version and identity, scans everything for secrets and personal data, and then merges what is missing (default) or replaces the dossier after a backup in `<home>/backups/`. `sb kb export --format md --out DIR` writes one Markdown file with front matter per source.
- `sb context --compact` and a state-aware `--budget`: a state larger than half the budget loses whole Markdown sections (current state, next steps, decisions and rules first), and a pointer names the omitted ones. Without a budget the state stays complete. `sb doctor` warns when `context.md` exceeds about 3000 tokens.
- `sb kb compact [--dry-run]`: drops superseded revisions, exact and near-duplicate chunks (simhash), repeated header/footer lines and base64 blobs from the sources, then vacuums `kb.db` and optimizes the search index.
- Sources: `sb kb add|list|show|search|move|tag|rm|stats` keep the extracted text of documents, notes, web pages, chats and media per repository in `kb.db` (SQLite FTS5 with BM25, snippets, revisions by origin, duplicate detection), organized with PARA (project, area, resource, archive). The caller extracts the text, so sb adds no parser or dependency. `--original` copies a file once into `originals/` (or `SB_ORIGINALS`), a folder for the user only: sb never opens it again, and neither it nor `kb.db` is synchronized. Text that looks like a secret or personal data is refused unless `--allow-sensitive` is given.
- MCP tools `add_source`, `list_sources`, `get_source`, `search_sources` and `update_source` (23 tools), the guide topic `sources`, a Sources section in `sb context`, source hits in `sb search`, and a `doctor` check of `kb.db`. MCP messages over 8 MiB are refused.

### Changed
- `sb mcp install --client vscode` now uses the native Copilot configuration, shared with `--client copilot`. Use `--client vscode-local` to manage the editor's existing registration.
- `sb run` gives Gemini CLI 0.68 and later the task's programs through a per-run `--policy` file under the data folder instead of the deprecated `--allowed-tools`; older or unknown builds keep `--allowed-tools`.
- `sb run` pre-approves the shell programs each task names, for Claude Code and Gemini CLI (Codex runs them in its sandbox), (its acceptance command, the new **Commands** question of `sb task prepare`, `--allow-cmd`), skips a task whose programs are not on the PATH, and tells the agent exactly what it may run, what was authorized, and that unverified work is `needs-user`, not `blocked`. Before, every `cargo` command was denied and every task ended unverified. Local repositories (no GitHub remote) keep their dossier when the folder moves or is renamed: `sb relink REPO [PATH]` points the dossier at the new folder, `sb doctor` suggests it when a recorded folder is gone, and a relinked checkout passes the doctor's identity check. Commit subjects of `sb run` no longer carry the task title (`Complete sb task #id`), so `sb check` does not flag them as dossier text.
- The managed directive block asks agents to interview the user with the client's structured question tool when several scenarios exist, never to drift from the stated intent on their own, and to collect authorizations before a task starts so unattended work is not interrupted. `sb task prepare` asks which approvals are needed and saves them as **Authorizations**; `sb run` tells the agent they were collected. The directive version changes, so `sb start` refreshes the recorded checkouts.
- `sb start` is a compact dashboard of bullet lists: status, alignment (findings from several MCP registrations on the same older build are grouped), the open tasks with number, state, priority and title, a quick start for the desktop-app chat batch, the unattended CLI run, handing tasks that need input to unattended work and one task at a time with the next task suggested, up to three tips and a link to `COMMANDS.md`. Command menus with every parameter moved out of the screen; they remain in `sb start <AREA>` and `sb commands`.

## [1.0.0] - 2026-11-26

First stable release of the Rust executable.

### Added
- Chat workflow for claiming and completing one task or a batch via MCP. The onboarding guide and MCP `link_repo` tool help agents inspect a checkout and save a starting dossier without overwriting existing context.
- `sb guide [topic]` and the MCP tool `get_guide`: built-in explanation of every command, for people and agents.
- Skills kept in SecondBrain (`sb skill add|list|show|remove`, MCP `list_skills` and `get_skill`): agents read them on demand; `sb context` lists them. Nothing is written to repositories.
- Repository rules (`sb rules show|set`, `sb rules set --general`, MCP `get_rules` and `set_repo_rules`): kept in the private dossier, shown by `sb context` and added to `sb run` prompts; general rules still go into AGENTS.md with `sb rules sync`.
- Task graph for unattended work: `--blocked-by` (loops refused), `sb task ready`, `sb task claim|release` with an expiring lease, and the MCP tools `ready_tasks`, `claim_task`, `release_task`. Writes take a lock on the task folder, so concurrent agents get distinct ids and a task is claimed once.
- `sb run` recomputes the ready queue after every task (finishing one can unblock the next) and checks a task's `--accept` command before marking it done; a failing check leaves the task blocked. `--accept` is CLI-only.
- `sb search` is ranked with SQLite FTS5 and BM25 (words match as prefixes, all words first, then any word) from a rebuildable `index.db` in the data folder; no model, no network. The Markdown files stay the source of truth; a damaged index is rebuilt on the next search, and `sb doctor` checks it. New dependency: `rusqlite` with the bundled SQLite.
- `sb run` settles the model, the effort and the number of tasks before the queue starts: in a terminal it lists what sb knows for the agent (claude, codex, gemini) and asks; without one, `--model`, `--limit N` or `--all` are required (`--effort` is optional) and an unlisted model is refused. New flags `--model`, `--effort`, `--all`; a custom `--agent-cmd` keeps its own model. The codex flags (`-m`, `-c model_reasoning_effort`) are not verified against an installed codex.
- `sb context --budget N` (and `budget` in the MCP tool `get_context`) keeps the context within about N tokens (four characters each): the state and the repository rules stay complete, then open tasks (best first, at least three), recent decisions (newest first, clipped only when needed) and skills share the rest, and each omission says how to read more. `--budget 0` or no flag keeps the old output.
- `sb sync [--remote URL] [--no-push]`: the data folder is a Git repository; a sync scans what it would publish with the rules of `sb check` (secrets and personal data stop it before anything is committed), commits, rebases onto the remote and pushes. A fresh machine adopts an existing remote. Nothing is encrypted: use a private remote. The search index, the task lock, the run logs and the new `paths.json` stay local.
- This machine's checkout folders moved from `repo.json` to a local `paths.json` (read from `repo.json` for older dossiers), so the dossier can be synced without personal paths.
- `sb import [PATH] [--dry-run]` adds the text of a repository's AGENTS.md, CLAUDE.md, GEMINI.md, `.cursorrules`, `.cursor/rules` and Copilot instructions to its rules in the dossier: it only reads, skips the SecondBrain block and pointer files, refuses text that looks like a secret, and adds each file once. `sb export [--format md|json] [--out FILE] [--all]` writes dossiers in plain formats and refuses to write inside a Git repository.
- `sb start`, also shown by plain `sb`: start screen built from the state: the home, the repository, the age of its context, open and ready tasks, the agent clients that run `sb mcp`, a quick health check for the data folder, current checkout and MCP registrations, then one next step and the everyday commands. `sb doctor` runs the full scan.
- The start screen also lists rules and skills, maintenance (`add`, `repos`, `doctor`, `mcp`) and more publish commands (`sync`, `export`).
- `sb commands`: every command grouped by area with its description.
- `sb init` writes `.gitattributes` (LF) in the data folder; `sb add` prints paths with one separator.

### Changed
- The start screen, command menus and command reference show a short description and a usage example beside each command and parameter.
- `sb start` and the managed `AGENTS.md` block ask chat clients to show the status, findings, next steps and all commands in the first reply.
- `sb start` repairs managed agent files across recorded checkouts and gives next steps for findings that need attention. It reports the running executable, the first native `sb` on `PATH` and newer local builds, including builds that share a package version.
- The default data folder is now the user data folder `sb` (`%LOCALAPPDATA%\sb` on Windows, `~/Library/Application Support/sb` on macOS, `$XDG_DATA_HOME/sb` or `~/.local/share/sb` on Linux). An existing `~/.secondbrain` is moved there on first use, leaving `MOVED.txt`. `SB_HOME` and `--home` still win.

### Fixed
- `sb context --set` and the MCP `set_context` tool reject empty or whitespace-only replacements and preserve the existing context.
- MCP registration preserves comments and other settings in Codex TOML and in the editor-managed VS Code JSONC file.
- `sb relink` validates the destination before detaching its existing dossier. `sb run` records an agent startup failure and clears the task's claim.
- Respect `DEVIN_CONFIG_HOME` when finding or installing the Devin MCP registration.
- Preserve customized local data when a new sync home meets an existing remote. Keep task dependencies attached to stable identities when sync reassigns duplicate task numbers.
- Serialize decision appends and v4 task migration, distinguish same-name local repositories and use independent temporary files for atomic writes.
- Give `sb run` exclusive ownership of a Git worktree and verify the task claim before committing or changing task status.
- Share Git object scanning between publication checks and sync. Check commit messages, merge results and the push destination's ref range.
- Discover Microsoft Store Claude Desktop configuration and support Copilot Global and Devin Local MCP registrations.
- `sb guide commands` and the MCP guide return the same command list as `sb commands`.
- Repository lookups verify dossier identity. New dossiers use unambiguous directory names, and existing dossiers stay accessible in place.
- `sb add` reports instruction-file read failures and preserves the existing files.
- `sb sync` scans outgoing commit messages and changed files before pushing, including the first push.
- CLI and MCP task edits validate dependencies before writing under the task lock.
- `sb run` drains stdout and stderr concurrently and applies timeouts to the command and its child processes.
- Repository-scoped search applies its filter before limiting results.
- Updated bundled SQLite to address RUSTSEC-2026-0459. The minimum Rust version is now 1.89.

### Added (release)
- Release workflow (`.github/workflows/release.yml`): prebuilt `sb` archives for Windows (x64, ARM64), macOS (Apple Silicon, Intel) and Linux (x64, ARM64, static musl), each with `LICENSE`, `README.md`, `CHANGELOG.md` and the third-party license texts, plus `SHA256SUMS`. It runs when a release is published, or by hand for an existing tag; 5.0.0-alpha.1 got its binaries this way.
- Each release archive gets a signed build provenance attestation (`actions/attest-build-provenance`); verify with `gh attestation verify <archive> --repo dennidalpos/SecondBrain`. The binaries themselves are still unsigned.

## Before 1.0.0

SecondBrain was a set of PowerShell scripts, with version numbers of its own, before the Rust program. Their entries are in [the changelog of 2.2.0](https://github.com/dennidalpos/SecondBrain/blob/v2.2.0/CHANGELOG.md#500-alpha1---2026-11-25).
