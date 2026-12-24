# Changelog

Format: [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). The version is in `VERSION` and `cli/Cargo.toml`.

## [Unreleased]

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

First stable release of the Rust executable. The 1.0.0 entry from 2026-11-01 refers to the earlier PowerShell implementation.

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

## [5.0.0-alpha.1] - 2026-11-25

### Added
- `sb`, a single Rust binary for Windows, macOS and Linux (`cli/`): `init`, `add`, `unlink`, `repos`, `context`, `decide`, `task`, `search`, `rules sync` and `migrate` (imports the open tasks exported from 4.x).
- Data in `~/.secondbrain` (or `SB_HOME`): one dossier per repository, identified by its `origin` remote, with `context.md`, `decisions.md` and one Markdown file per task.
- `sb mcp`: MCP server over stdio with 9 tools; `sb mcp install|uninstall|config|clients` registers it with Claude Desktop, Claude Code, Codex, Cursor, VS Code, Windsurf and Gemini CLI.
- `sb run`: unattended task runs, one agent process per task (Claude Code, Codex or Gemini CLI, edits only), local commits on an `sb/run-*` branch, never pushed.
- `sb check`: publication scan of the working tree and unpushed commits for secrets, personal data and dossier text, with an opt-in pre-push hook.
- CI for `cli/` on Ubuntu, macOS and Windows.

### Removed
- All of SecondBrain 4: the PowerShell scripts and modules, the prompt catalog and directives, the desktop orchestrator (`app/`), the source registry (`shared/`), the documentation site (`docs/`), the configuration (`config/`), `start.ps1`, the task-queue agent and the v4 CI. They stay in the Git history before this release.

## [4.0.1] - 2026-11-24

### Changed
- Documentation consolidated and English-only (#584, task run 2026-11-24): `CREDITS.md` rewritten in English and the README "Italiano" section removed. The Italian anchors of `docs/reference/customizing-prompts-and-directives.md` are now `edit-prompts` and `edit-directives`.
- CI: Dependabot also watches the npm and Cargo manifests of `app/orchestrator` (#813); the PowerShell MSI installed by the CI fallback is checked against the official SHA256 before `msiexec` runs (#814).

### Removed
- `docs/guida.md`: its content now lives in `docs/getting-started.md` (install, agent connection) and `docs/reference/operations.md` (environment variables, coordination and backups, lifecycle and limits).
- `docs/product-flow.md`: its content now lives in `docs/daily-use.md#per-repository-workflow`.

## [4.0.0] - 2026-11-22

### Changed
- Prompt library 4.0: every card code is rewritten without aliases (an old code is unknown). Cards are atomic: one mode, one target and one outcome each; multi-outcome cards were split (for example DEV03 became BLD04 and the preset `refactor`). Immutable IDs of kept cards did not change. Catalog schema 2 is now the live schema and carries `kind` and `scope`.
- The base catalog follows the tasks shared by public prompt libraries (Claude Code common workflows, GitHub Copilot prompt files and cookbook, OpenAI Codex cookbook, awesome-copilot community skills, read on 2026-11-22). 22 cards were added to close gaps against them (onboarding plan, plan from an issue, design-pattern and data-access refactors, test doubles, retrospective, repository activity summary, conventional commit message and others).
- The `sb` commands run on a separate system layer of cards (kind `system`: SES, TRK, KNW, WKS, DIR, UPK). Roles are unchanged. The `sb prompt` home lists every command with its purpose, mode, script and prompt card, plus the presets.
- Presets: 16 workflows (`improve-tests` added with #570; new in 4.0: `refactor`, `feature-from-issue`, `fix-defect`, `security-review`); `repo-audit` and `publish` follow the new cards.
- Site and company-AI cards live in the optional packs `site` (SIT) and `llm` (LLM). They are hidden by default and enabled per workstation with `prompts.ps1 -Packs -Pack <name> -Enable`; each pack has a preset (`wf-site-plan`, `wf-llm-adoption`).
- Contract (`docs/reference/asset-contracts.md`): codes are renamed without alias; `aliases.json` keeps only retired-code tombstones.

### Removed
- Cards that delete files, branches or history, change platform settings, open issues for the user or decommission a repository: SEC09, REP12, REP11, SYS10; REP04 and REP13 survive only as read-only cards (REV09, RSK06).
- Cards with no match in any public list and a write mode: DEV06, TST03, TST07, DOC03, DOC04, DAT02, OPS01, OPS03, OPS06, INT02, INT05; also MEM02, COM08.
- `scripts/migrate-prompts.ps1`, `SecondBrain.PromptMigration.psm1` and `migration-map.json` (the 3.0 renumbering with aliases was never applied). The serializer moved to `SecondBrain.PromptJson.psm1`.

### Old to new codes
AUD01→preset wf-repo-audit; AUD02→REV06; AUD03→REV03; AUD04→REV04; AUD07→REV05; COM01→UND01; COM02→UND02; COM03→UND04; COM04→UND06; COM05→UND05; COM06→UND03; DAT01→DTA01; DAT03→DTA02; DAT04→DTA03; DEV01→BLD01; DEV02→BLD03+UND11+BLD02; DEV03→BLD04; DEV04→BLD11; DEV05→BLD10; DEV12→QUA08; DOC01→DCM01; DOC02→DCM02; DOC05→DCM03; DOC06→DCM04; GOV02→RSK08; INT01→UIX01; INT03→UIX02; INT04→UIX03; MEM01→TRK10; MEM03→SES02; MEM05→KNW03; MEM06→TRK01; MEM07→SES04; MEM08→SES01; MEM09→SES03; OPS02→REL02; OPS04→REL01; OPS05→GIT02; OPS07→REL03; PRG01→PLN01; PRG02→PLN03; PRG03→PLN04; PRG04→PLN05+PLN06; PRG05→BLD12; PRG07→PLN07; REP01→TRK02; REP04→REV09; REP08→TRK03; REP13→RSK06; REP14→GIT03; REP15→TRK04; REP16→TRK05; REP17→TRK06; REP18→TRK07; REP19→TRK08; SEC01→REV01+REV02; SEC02→RSK01; SEC03→RSK03; SEC04→RSK04; SEC05→RSK05; SEC06→RSK06; SEC07→RSK07; SYS01→WKS05+WKS06; SYS02→KNW04+KNW05; SYS03→WKS02; SYS04→WKS03+WKS04; SYS05→KNW02; SYS09→WKS09; SYS11→DIR01; SYS13→TRK11; SYS15→WKS07; SYS16→DIR03; SYS17→WKS01; SYS18→WKS08; TST01→QUA01; TST02→QUA02; TST04→QUA05; TST05→QUA06; TST06→QUA07+BLD13; TST08→QUA03; WEB01→SIT01; WEB02→SIT02; WEB03→SIT03; WEB04→SIT04; WEB05→SIT05; WEB06→SIT06; AIS01→LLM01; AIS02→LLM02; AIS03→LLM03; AIS04→LLM04; AIS05→LLM05; AIS06→LLM06; AIS07→LLM07; AIS08→LLM08; AIS09→LLM09; COM07→WKS08; WEB07→SIT07; WEB08→SIT08; WEB09→SIT09; MNT01→preset wf-maintenance-round; MNT02→UPK01; MNT03→preset wf-dossier-tidy; MNT04→UPK02; MNT05→UPK03; MNT06→UPK04; MNT07→UPK05; SYS19→TRK09.
Removed without successor: DAT02, DEV06, DOC03, DOC04, INT02, INT05, MEM02, OPS01, OPS03, OPS06, REP11, REP12, SEC09, SYS10, TST03, TST07, COM08.

## [3.3.1] - 2026-11-22

### Changed
- MCP write flow: clearer refusal when a grant exists but `plan` is missing, shorter MCP write tool descriptions within the size budget, and a managed-block bullet describing the preview/submit workflow.
- Lint baseline refreshed after 3 resolved findings (98 deferred).

## [3.3.0] - 2026-11-20

### Added
- Common directives revision 1.6: every task created or updated in SecondBrain must be self-sufficient for the unattended runner; the agent asks the user for what is missing unless the user says otherwise.
- `Get-SBTaskInfoNeeds`: creation and update of an autonomous task return `needsInfo` (blocking readiness gaps plus `files` and `checks`), and `knowledge.ps1 -NewTask` and `-UpdateTaskId` print it on stderr. Tasks marked `user_required` or `unspecified` are exempt.

## [3.2.0] - 2026-11-19

### Changed
- Prompt cards (catalog version 2): all 123 cards use the RCTFE layout (role, context, task with numbered steps, format with constraints and exit criteria, optional examples) instead of the eight-section layout. Inputs and the choices to ask the user moved into the context. The size budget is 4,500 characters.
- Composed prompts follow the same order (role, context, task with the objective and the steps, format) and carry `kind` on the `prompt` element.
- The catalog entry gains `kind` (`system` for the SYS group, `user` for the rest); `catalogVersion` is any integer from 1 in the catalog schema.
- Private dossier cards keep their own layout.

### Removed
- The CO-STAR mapping comment of the composer.

## [3.1.1] - 2026-11-19

Directive revision 1.5.

### Changed
- Common directives (revision 1.5): the portable core comes first and the SecondBrain section applies only when SecondBrain is installed; tools are named by role, so a script rename no longer needs a revision; the product language defaults to English unless the user or the project specifies another; `para.ps1` is now the entity tool.
- Contestable rules relaxed or scoped: commits and pushes accept a standing permission given for the project; delegation is allowed when asked; Plan-Do-Check-Act is proportional; the changelog is updated only when the project keeps one; the 1,500-character context rule and the prompt-card ID rule leave the common text.
- Repository `AGENTS.md`: the pull-request and push-policy sections are removed; the language rule defaults to English.
- Repository template: revision label, maintainer/contributor split, language line.

### Added
- User files stay the user's: the common text and the workstation block state that instruction files change only inside managed blocks, a hand-edited block or a tracked file with uncommitted changes is a conflict left untouched, and `sb check` runs before `sb sync`.
- Managed repository block: states that it is generated and that project rules go outside it (task #733).

## [3.1.0] - 2026-11-19

One `sb` entry point and repository lifecycle commands.

### Added
- `scripts/sb.ps1`: single entry point; `sb help` lists every command and every registry command resolves through the dispatcher.
- `sb onboard`, `sb offboard` (open tasks to `TASKS.md`, dossier saved first), `sb resync` (plan with safe items and conflicts, nothing written without `-Apply`) and `sb uninstall` (preview, reversible steps, scan for remaining markers).
- `cleanup.ps1 -Leftovers`: retention rule for `.runtime` test leftovers (`pub*.out`, `t<number>-*.out`, `smoke-<hex>`), preview by default.
- Task readiness reports `files` and `checks` as advisory items; `-Strict` makes them blocking.

### Changed
- `para.ps1` and `SecondBrain.Para.psm1` are now `entity.ps1` and `SecondBrain.Entity.psm1`. The common directive text still names the old script until revision 1.5 (proposal prepared, not approved).
- English-only docs: the `docs/**/*.it.md` pages are removed and the guides describe the flat layout.

### Fixed
- Test debt: tracker-audit merge check, runner timeout bound (no longer load dependent), ide-observation, customer, next-steps, sources and resources fixtures.

## [3.0.0] - 2026-11-18

The PARA folders are replaced by a flat layout, and the orchestrator keeps running in the system tray.

### Changed
- **Breaking:** `01-projects`, `02-areas`, `03-resources` and `04-archives` become `repos/`, `workstation/` and `shared/`. There are no archive folders: an entity is inactive when its status is not `active`. `para.json` is now `entity.json`; `PARA.md` and `para-index.json` are gone. `para.ps1 -Archive` and `-Restore` only change the status; `-MigrateToProjects` is removed.
- Directive revision 1.4 (approved 2026-11-18): subagent questions go back to the parent, PDCA also covers recurring defects, tasks end with next steps, and the dossier paths follow the new layout.
- Orchestrator: closing the window hides it to the system tray; the tray shows the run status and offers Show, Stop after the current task, Abort and Quit. Quit with a live run asks what to do with it.

### Removed
- The `Para` case of the tracker audit (dossier moves to and from the archive no longer exist).

### Migration
- Existing data was rewritten once: repository dossiers keep only open tasks and a short `history.md`. The previous folders were saved as a zip before removal.

## [2.20.0] - 2026-11-18

Capture and test work folders can be torn down when the work ends; the IDE guide cites vendor documentation; small fixes.

### Added
- `work.ps1 -Remove -Path <folder> [-Apply]`: removes a closed work folder created by `-Init`. It previews by default and refuses a path outside the repository's work folders, a folder without `MANIFEST.json` and a folder still open (#702).

### Changed
- `ide-map -Guide` names the instruction location of the Claude account, VS Code, Android Studio, Continue and JetBrains AI with the vendor source and check date, or says why it stays generic (#679).
- Orchestrator: the run counts of Runner runs read "N of M tasks (X succeeded, Y failed)", and the Tracker "Branch" label no longer wraps (#685).

### Fixed
- `orchestrate-tasks.ps1` stops with a clear message when `work.ps1 -Init` fails, instead of a missing-property error.
- `scripts/SecondBrain.PromptLifecycle.psm1` carries the UTF-8 BOM, so the lint baseline is green again (#712).

## [2.19.0] - 2026-11-18

Writes are separated per repository: locks, transactions, recovery, the write queue and exclusive sessions no longer couple one repository to another.

### Added
- `scripts/migrate-pending-queue.ps1`: moves the write queue to one folder per repository (preview, `-Apply` under the global lock with SHA-256 verification and a manifest, `-Rollback <manifest>`).
- `Get-SBDossierScope`: the scope of the repository dossier that holds a set of paths.
- `access.ps1 -Status` lists active owners with their scope and `-Queue` lists the global queue and every repository queue.

### Changed
- Write queue layout: requests, receipts and retired requests live in `pending-writes/<scope>/`, `pending-receipts/<scope>/` and `pending-discarded/<scope>/`. A request left in the old flat folders stops the scan with `pending.layout.legacy`; a list, flush or discard of one repository never reads another's folder. Agents running older code do not see the new layout, so update every agent and workstation before relying on it.
- PARA transactions take the marker of the repository dossier that holds all their paths; `recover.ps1` recovers such a transaction under that dossier's lock; `Read-SBConfiguration -Scope` ignores another dossier's interrupted transaction.
- `knowledge.ps1 -Apply|-SetLifecycle|-DiscardPending` take the lock of the repository they act on; `-DiscardPending` acts on the repository that owns the request.
- `access.ps1 -Start -Mode Write -Exclusive -Repository <managed identity>` holds only that repository's lock.
- A queued `task.status`/`task.update` whose task already shows the requested status, reason, priority or execution is an applied no-op instead of a conflict.

## [2.18.0] - 2026-11-17

A manual account surface is never registered anonymously: Setup asks for, or reuses, the account id or pseudonym it belongs to.

### Added
- `-Check` reports `account-alias-missing` for a manual IDE entry registered without an account alias.
- Account alias validation: the Claude account id or a pseudonym of 2-64 characters (letters, digits, `.`, `_`, `-`); an email address is rejected. It applies to `-IdeAccount` and to the interactive prompt.

### Changed
- `-Setup` with a manual surface selected by name (`-Ides`, `-AllIdes`) no longer creates an integration with an empty alias: it reuses the single alias already registered for that surface and stops with an error when there is none or when several exist. `-Interactive` asks for the alias, offering the registered one as default.

## [2.17.0] - 2026-11-16

Onboarding creates the repository instruction files by default, a repository tracker can be merged into an existing dossier, and `ide-map.ps1 -Guide` turns the IDE directive check into a step-by-step guide.

### Added
- `ide-map.ps1 -Guide`: checks automatically the managed block of each file-based IDE and the account text of each manual one (revisions and hash) and the observation receipts; for every integration that still needs a person it prints the steps for that client and, once, the exact text to copy, with the `-Setup -IdeAccount` declaration command carrying revision and hash.
- `import-tracker.ps1 -Merge`: merges a checkout tracker into an existing dossier tracker with a preview, a plan hash required by `-Apply`, a verified backup and `-RollbackMerge`; conflicts are reported and never overwritten, and `sb check` reports unmerged tasks as `tracker-merge`.

### Changed
- A repository activated for the first time gets `AGENTS.md` (managed block) and the `CLAUDE.md` and `GEMINI.md` pointers by default, created when absent, with text outside the managed blocks kept; `-RepositoryFiles none` opts out and a repeated activation keeps the earlier choice. This supersedes the empty default of #484 for new bindings; bindings created earlier are unchanged.
## [2.16.0] - 2026-11-14

A run closes in a fixed order and removes only its own registered temporary files, and accepted tasks are counted apart from process successes.

### Added
- Runner: `status.json` counts carry `accepted` (tasks with verified acceptance) next to `succeeded` and `failed` (process outcomes); the Run card and the Registry run list show both (#641).
- Runner: each run has a `tmp/` folder and a `temp-manifest.json` where its temporary outputs are registered as they are created (today the prompt copy of each task). At closure only registered files of that run, still inside `tmp/`, unchanged, regenerable, not referenced by a resume point or report, not locked and not behind a junction are removed; every other file stays and `status.json` `cleanup` lists it with its reason (#605).

### Changed
- Runner closure runs in a fixed order recorded in `status.json` `finalization.steps`: run state, pending tracker writes, task outcomes, then cleanup. A cleanup failure is reported in `cleanup` and never changes the task outcomes or the exit code (#606).

## [2.15.0] - 2026-11-14

A successful agent exit no longer counts as a completed task, and every quota reading says where it comes from and why it is unknown.

### Added
- Runner: each task record and `status.json` result keeps `process` (succeeded or failed) apart from the task status and `acceptance` (`verified` when the agent closed the task as done with passed evidence recorded during the attempt, `unverified` without it, `open` otherwise). An unverified closure is reopened as in progress with the reason (event `reopened`); the agent prompt asks for `-Evidence` when closing, and the Run view shows an Acceptance column (#613).
- Quota readings carry `provider`, `state`, `source`, `observedAt` and `reason` (`missing`, `stale`, `malformed`, `unsupported`); unknown is never shown as available, and the Run card shows the five fields (#602).

### Fixed
- A runner quota observation without `resetAt` no longer fails under StrictMode; it is read as a normal observation.

## [2.14.0] - 2026-11-14

A run without sleep protection starts only on an explicit choice, and follow-ups created during a run wait for a later one.

### Added
- `run-ready-tasks.ps1 -AllowNoPowerRequest`: when Windows refuses the power request the run no longer starts by default (event `powerrefused`, `stopReason` `power`, exit 2, no task run); the option runs without the protection. The orchestrator asks **Run anyway** or **Cancel**, and Run anyway restarts the same queue with the option (#604).

### Changed
- Runner suite: a follow-up an agent creates during a run, even ready and of higher priority, is not executed in that run and is selected by a later one; documented in docs/orchestratore.md (#612).

### Fixed
- Orchestrator queue: only the newest tracker read applies, so a late reload (such as the one after a run ends) no longer clears a selection made meanwhile.

## [2.13.0] - 2026-11-14

A root launcher for the desktop app, a power request that keeps the computer awake during a run, and end-to-end coverage of interrupted run labels.

### Added
- `start.ps1` in the repository root opens the desktop app without an IDE through `scripts/runner-gui.ps1`, keeps its exit code and JSON, and after a failure prints the next step: install Node.js and Rust (exit 2), fix the build (3), use a graphical session (4) or install the WebView2 runtime (5). Opening the app never starts a task (#629).
- Runner: on Windows `run-ready-tasks.ps1 -Run` holds a system-required power request (`PowerSetRequest`) from before the first task until the run closes (end, stop, quota stop, failure); the display and the power plan are untouched. `status.json` (`powerRequest`) and the `power`, `powerfailed` or `powerunsupported` event report the result and the limits (explicit sleep, lid, battery, policies); other platforms report it as unsupported and the run goes on (#603).

### Changed
- Orchestrator end-to-end registry scenario: a run recorded as running without a live process is labelled "interrupted · finish time unknown" (verdict `orphaned`) and a finished run shows its end time (#600).

## [2.12.0] - 2026-11-14

Tracker updates in one batch, resuming a quota-stopped run from the orchestrator, and truthful labels for interrupted runs.

### Added
- `knowledge.ps1 -UpdateTasksFile <json>` applies up to 200 task updates in one process, one writer lock and one transaction (tracker, archive, ledger, one request and receipt per update); a refused item names `Update <n> (<task>)` and leaves tracker and queue unchanged; a busy writer exits 3 without queuing (#595).
- Orchestrator: the Run card shows the newest unused resume point of a run stopped by a plan limit (`runner-status.ps1` now reports `resume`) and "Resume the stopped run" starts `run-ready-tasks.ps1 -Resume <run>` (#554).

### Changed
- REP16 step 6 and REP17 step 5 cite `scripts/runner.ps1 -Mode cli`; REP17 step 1 names `knowledge.ps1 -ArchiveTasks` (preview) and `-Apply` (#596).
- Directive revision 1.3 proposal (awaiting approval, #572): the Italian `sb` verbs are no longer named; their aliases are removed in 3.0.0 (#619).

### Fixed
- A runner record closed as `orphaned` (dead runner found by the next run) now has the `orphaned` verdict instead of `finished`, and the Registry run list labels an open run by its verdict (running, waiting, possibly stalled, interrupted) and shows an unknown finish time instead of "in corso" (#600, #601).
## [2.11.1] - 2026-11-13

Tracker updates by task number.

### Changed
- `knowledge.ps1 -UpdateTaskId` accepts `#<seq>` (padded or not) for an active or archived task, like `-Task` and `-DependsOn`; a deferred write stores the resolved task ID, and an unknown number is refused naming the ID form (#593).

## [2.11.0] - 2026-11-13

Source-card corrections by command, the Gemini light role on a supported model, and workstation cleanups.

### Added
- `sources.ps1 -AddEffectiveDate ... -Correct` replaces only the reference text of an existing provision, which must keep its date and status (`sources.effective.correct` otherwise) (#558).
- `sources.ps1 -SetPublicationDate -SourceId <id> -Date yyyy-MM-dd -Reference <primary source>` records a card's publication date, cites the reference in its notes and drops a note that declared the date unqualified (#558).

### Changed
- `config/agent-models.json`: Gemini models checked against the official model list; `gemini-2.5-flash` and `gemini-2.5-pro` are labelled deprecated (requests routed to newer models on 2026-12-01), and the light role for Gemini is now `gemini-3.1-flash-lite` (#513).

### Fixed
- ARERA 135/2022 source card: reference typo, arts. 7 and 9 applying from 2023-01-01 (art. 12.2) and publication date 2022-04-01 (#558).

## [2.10.1] - 2026-11-13

Tracker dependencies by task number on archived tasks, and a faster Full test profile.

### Fixed
- `-DependsOn '#<seq>'` in `knowledge.ps1 -NewTask`, `-UpdateTaskId` and queued `task.new`/`task.update` now resolves the task with that number in the tracker or its archive and stores it by ID; an unknown number is refused with `tracker.dependency.missing`, naming the ID form (#591).
- `test-secondbrain.ps1 -Full` runs the runner suite as two parallel halves (`test-secondbrain-runner.ps1 -Part core|tools`, each on its own fixture) and finishes in about 550 s instead of 626 s, within its 600 s budget; `-Only runner` still runs the whole suite (#592).

## [2.10.0] - 2026-11-13

User decision records and private repository assets from the asset contracts, agent definition schema 2, and fixes to the write queue, the runner and the orchestrator.

### Added
- `scripts/decisions.ps1` (`-List`, `-Open`, `-Answer`, `-Withdraw`, `-WhatIf`) keeps the questions only the user can settle in the dossier's `decisions.json`, with the contract in `config/decision.schema.json`. Every write is one queued `file.save` with the expected hash, validated again when applied. Only the user answers: no default, no recommendation taken as an answer, no expiry. A durable answer appends one `Decision: … — Reason: …` line with its ID to `memory.md`. `knowledge.ps1 -UpdateTaskId <id> -Awaiting owner-consent -Decision dec-…` links a waiting task to its open decision (#588).
- MCP tool `get_decisions` (read-only, 13 tools in all).
- Private cards and workflows in a repository dossier (`prompts/catalog.json`, `prompts/<name>.md`, `workflows/<name>.json`) with `<repo-slug>/<name>` keys. `list_prompts` and `get_prompt` with `repositoryPath`, and `prompts.ps1 -List -RepositoryPath`, show them only for their repository. `build-prompts.ps1 -Check` refuses collisions with public or other-dossier assets, cross-dossier references, unsafe or too deep workflows and public files that cite a private asset; the publication scan reports `private-asset-reference`. Private workflows are validated, not run yet (#589).
- Agent definition schema 2 in `subagents.ps1`: `agt-` ID, revision, status, cards checked against the effective mode, output contract and delegation bounds (depth 1, budget); schema 1 is still read (#587).

### Fixed
- A queued `task.new` whose dependency can never resolve now gets an `invalid` receipt that `knowledge.ps1 -DiscardPending` accepts, instead of failing at every flush (#563).
- While the runner waits for a plan reset, the interrupted attempt is no longer counted as failed, and the orchestrator shows the resume time under its own label (#564).
- The orchestrator no longer lists a run result twice after reattaching to a running queue.
- The runner suite's timeout case uses a test-only override and takes about 16 s instead of 70 s (#561); interactive setup tests answer the repository-files prompt added in 2.8.0.
## [2.9.0] - 2026-11-13

Il runner riprende da solo la coda quando i limiti del piano si ripristinano, per Claude Code, Codex e Gemini CLI; i pulsanti dell'orchestratore mostrano quando stanno lavorando.

### Aggiunto
- `run-ready-tasks.ps1 -WaitForReset [-MaxWaitHours 24] [-RecheckMinutes 30] [-ResetMarginSeconds 60]`: a un arresto per quota il run resta attivo nella fase `waiting-quota`, attende il ripristino e prosegue, prima il task interrotto con la nota di ripresa. Il tentativo interrotto resta nei risultati con `retried: true` e non conta come fallimento; `resume.json` si scrive comunque e si segna come usato quando il run riprende da solo. Un ripristino oltre l'attesa massima ferma il run come prima; il file di arresto chiude subito l'attesa.
- Orario di ripristino (`Get-SBAgentLimitReset`, `Get-SBRunnerResumeTime` in `SecondBrain.AgentAdapters.psm1`): dalla lettura della quota (`rate_limit_event` di Claude Code, file di sessione di Codex), altrimenti dal testo del limite (Claude `resets 3pm (zona)` e `…|<epoch>`, Codex `try again in …`/`at …`, quota giornaliera di Gemini a mezzanotte, ora del Pacifico), altrimenti un nuovo controllo dopo `-RecheckMinutes`. Un ripristino già passato all'inizio dell'attesa fa ripartire subito. Il limite riconosciuto riporta `resetAt`, che entra anche in `quotaObserved`.
- Verdetto `waiting` in `runner-status.ps1` e nello strumento MCP `get_runner_status`, con `status.quotaWait` (orario di ripresa, fonte, tentativo, scadenza).
- Orchestratore: casella «Riprendi automaticamente al ripristino dei limiti» (attiva per impostazione predefinita) con l'attesa massima in ore; la scheda Esecuzione mostra «In attesa del ripristino» con orario di ripresa e conto alla rovescia.
- Orchestratore: ogni pulsante che avvia un lavoro mostra una rotella e ignora altri clic finché il lavoro non finisce (`busy`/`onBusyClick` in `common.ts`); lo stato attivo o disattivato resta quello deciso dalle viste.

## [2.8.0] - 2026-11-13

Raccoglie il lavoro dei task autonomi eseguiti dal runner nella notte del 13 novembre, rivisto prima del commit, e la correzione del runner desktop.

### Aggiunto
- Repository senza impronta (#484): un repository attivato da ora non riceve file nel checkout. Le istruzioni arrivano dal testo di ambito utente degli IDE e da MCP. `secondbrain.ps1 -Setup -RepositoryFiles AGENTS.md[,CLAUDE.md,GEMINI.md]` (`none` azzera) abilita i file gestiti; `-Interactive` lo chiede e un nuovo Setup mantiene la scelta. I binding creati prima della 2.8.0, senza il campo `repositoryFiles`, continuano a gestire `AGENTS.md`, `CLAUDE.md` e `GEMINI.md` come prima: l'aggiornamento non cambia nessun checkout.
- `secondbrain.ps1 -ResolveBlock <repo|percorso> [-File x]`: anteprima con differenze di un blocco gestito modificato a mano; `-Resolution Generated|Preserve -ApplyResolve` ripristina il blocco generato con backup, e `Preserve` tiene le righe aggiunte a mano dopo il blocco.
- Profili di Setup (#486): `-SetupProfile Solo` (checkout locale, nessuna radice condivisa né ACL; rifiuta `-TeamRoot` e un checkout su share) e `-SetupProfile Studio -TeamRoot <UNC>` (radice condivisa, stato della postazione locale). Il JSON riporta `profile`, `sharedRoot`, `acl` e `state`.
- Raggruppamento per cliente (#485), sul campo `customer` di `repository.json`: `knowledge.ps1 -Customer` e argomento `customer` dello strumento MCP `search_knowledge` (da solo è una lettura globale, soggetta all'isolamento come `-AllDossiers`); `backup.ps1 -Customer` archivia solo i dossier del cliente; `para.ps1 -SetCustomer (-Customer <nome> | -Clear) -Only <id|identità>[,…] [-Apply]` in anteprima per impostazione predefinita, con verifica che id PARA, identità e task restino invariati.
- Riferimenti normativi (#438): `Get-SBTextReferences` riconosce ELI, CELEX, Gazzetta Ufficiale e Gazzetta ufficiale UE oltre ai numeri ufficiali, e li risolve sulle schede registrate. `sources.ps1 -Propose [-Reference …] [-SourceId …]` propone in sola lettura, senza rete, il `metadata.json` di un riferimento in coda, sempre `reference-only`. La forma normalizzata di «n. N del <data> <anno>» diventa `anno/N`.
- Fonti applicabili nello startup (#492): l'indice del dossier elenca solo le fonti `applicable` e `conditional` di `authoritative-sources.json`, dopo averne validato schema e identità.
- Scadenza configurabile delle sessioni (#497): `sessionTimeoutSeconds` in `config/shared.json` (10-86400, predefinito 1800).
- Orologio e identificatori unici (#498): `Get-SBNow` e `New-SBId` in `SecondBrain.Core.psm1`, con `Set-SBClockSource` e `Set-SBIdSource` per i test; un controllo del gruppo `quick` impedisce nuovi usi diretti fuori da Core e dai test.
- `config/agent-models.json`: verifica dei modelli Gemini (Gemini CLI 0.68.0, 2026-11-13) e i modelli `gemini-3.5-flash` e `gemini-3.1-flash-lite`.
- `config/publication-policy.json`: `ignoredReviews` registra la revisione di cartelle ignorate da Git (`app/orchestrator/dist/`, `app/orchestrator/node_modules/`), che la scansione di pubblicazione riporta come riviste.

### Modificato
- Cartelle di lavoro (#414): `work.ps1` esporta solo `SECONDBRAIN_WORK_ROOT`; TEMP, TMP, cache degli strumenti e output di build restano nelle cartelle native del sistema e del prodotto. `evidence` e `report` hanno una scadenza di revisione di 90 giorni, senza rimozione automatica.
- `SecondBrain.Mcp.psm1` diviso (#464): il server resta in `Mcp`; configurazione dei client e funzioni native in `SecondBrain.McpConfig.psm1`, pacchetto in `SecondBrain.McpPackage.psm1`. Gli export complessivi sono invariati e `Portable` non dipende più dal server.
- `Invoke-SBPendingWrites` scomposto in funzioni di supporto con test di caratterizzazione (#466, primo passo).
- Il budget di tempo dei profili di test è un avviso: il superamento è scritto in `run.json` (`budgetExceeded`, `warnings`) e non fa fallire la suite (#498).

### Corretto
- `sb runner` su Windows (`scripts/runner-gui.ps1`): lanciato da un agente dentro un'app pacchettizzata come Claude desktop, il runner desktop restava nel pacchetto MSIX o nel job object del chiamante, e Windows lo chiudeva insieme all'app quando questa si chiudeva, andava in crash o si aggiornava. La coda si fermava al task in corso e la corsa restava `orphaned`. Ora lo script riconosce pacchetto e job e in quel caso avvia l'app tramite WMI (`Win32_Process.Create`), fuori da entrambi, con l'ambiente del chiamante e `SECONDBRAIN_HOME`. Altrimenti resta ShellExecute. Il JSON riporta `launchMethod`, `packageFullName`, `inJob` e `pid`; `-LaunchMethod auto|shell|wmi` forza il metodo. Guida in `docs/orchestratore.it.md`.

- `recover.ps1`: il ripristino di una transazione PARA rimuove le cartelle rimaste vuote dai file che aveva creato (#419).
- `resources.ps1 -Restore` usciva con codice 2 dopo aver scaricato, perché una variabile coincideva con il parametro `-Restore` (#526).
- `sources.ps1 -AddEffectiveDate` risolve sul posto una disposizione ancora `requires-verification` quando la nuova data è verificata (TASK-533). Date di efficacia verificate per L. 132/2025 (2025-10-10) e per la delibera ARERA 135/2022/R/com (2022-07-01), con `CONTROL.json` e `INDEX.md` rigenerati.

### Test
- Gruppo `runner`, fase `runner-gui` (solo Windows): un file non eseguibile è rifiutato da `Win32_Process.Create`; un programma vero avviato via WMI riceve un PID diverso da quello del chiamante; un'uscita con errore immediata viene letta anche via WMI; `-LaunchMethod shell` mantiene ShellExecute e riporta `inJob`.
- Nuovo gruppo `shared` (#487, `test-secondbrain-shared.ps1`): due identità simulate sullo stesso dossier, creazioni concorrenti senza perdite, conflitti visibili e registro delle postazioni. In `-Full` gira dopo le suite parallele, come `concurrency`.
- Nuova suite `test-secondbrain-customer.ps1` nel gruppo `trace`; controlli nuovi in `portable` (profili, file del repository, `-ResolveBlock`), `quick` (orologio, identificatori, compatibilità dei binding), `pending` (sessioni scadute, ricevute), `sources` e `resources` (riferimenti e proposte).
- `tracker-audit` importa direttamente `SecondBrain.Host.psm1`; il controllo del profilo Solo su share usa lo script della fixture tramite loopback.
- `test-secondbrain-mcp-handshake.ps1`: le annotazioni attese seguono le letture pure (#474) e `get_ready_tasks` è chiamato nell'ambito del repository, perché la lettura globale `all=true` è rifiutata dall'isolamento dei progetti.

## [2.7.2] - 2026-11-12

### Modificato
- Direttive comuni, revisione 1.2 (proposta `direttive/proposals/2026-11-12-sb-stop`, approvata e distribuita con `-Sync`): il testo di postazione elenca `sb stop` (MEM09: ferma, salva la sessione nel dossier, riprendi altrove con MEM07) tra i comandi `sb`; il testo comune cita MEM09 tra le procedure caricate da `sb prompt`. Blocco repository invariato; +100 caratteri al contesto iniziale.

### Test
- Gruppo `prompts`: `sb stop` descritto nel testo di postazione.

## [2.7.1] - 2026-11-12

### Corretto
- Analisi con modello leggero su Claude Code (`agents.ps1 -Analyze`, per esempio **Proponi struttura** delle direttive): lo schema passato in linea a `--json-schema` non contiene più la dichiarazione `$schema` della bozza 2020-12, che il validatore della CLI non carica e che faceva fallire l'analisi con «--json-schema is not a valid JSON Schema». Gli schemi di `config/analysis/` restano invariati e la verifica locale della risposta usa ancora il file intero.

### Test
- Gruppo `agents`: lo schema in linea per Claude di ogni schema di `config/analysis/` è privo di `$schema`.

## [2.7.0] - 2026-11-12

### Aggiunto
- Prompt MEM09 e comando `sb stop` (alias `sb ferma`): ferma l'agente prima di un limite d'uso orario, giornaliero o settimanale, ferma un eventuale giro del runner, chiede cosa fare del lavoro non committato (lasciarlo nel checkout, commit WIP su branch dedicato con push solo se autorizzato, nessuna azione), salva il rapporto di passaggio nel dossier in `history/<data>-stop-<slug>/report.md`, lascia il task `in_progress` con `stateReason` che lo cita e aggiorna «Prossimo passo» in `context.md`. Il dossier è condiviso tra postazioni e account, quindi la ripresa con MEM07 funziona anche da un altro IDE, account o postazione; catalogo di 121 prompt.
- Attivazione (`Invoke-SBHostActivation`): un repository con un proprio `tracker.json`, `tasks.json` o `legacy-tasks.json` (oltre a `tracker.md`) passa a `tracker-import-required` invece di ricevere un tracker vuoto; il piano indica la fonte e se è già compatibile con lo schema 1.

### Modificato
- SYS03, passo 6: per ogni repository attivato importa il tracker con `import-tracker.ps1` (anteprima, poi `-Activate -Apply` su conferma); senza tracker esegue una ricognizione (COM01, controlli REP08: TODO/FIXME, test saltati o in errore, stub, CI, dipendenze, documentazione), la salva in `history/<data>-ricognizione/report.md` e crea con `knowledge.ps1 -NewTask -Provenance` solo i task approvati.
- MEM02 cita `import-tracker.ps1` (`-ResumeManifest`, `-RollbackManifest`) e il ramo di ricognizione; MEM07 legge per primo il rapporto MEM09 e il branch WIP; MEM08 propone MEM07 quando un task in corso rimanda a un rapporto MEM09; schermata `sb prompt` con `sb stop`.
- Documentazione: conteggio a 121 schede, tabella delle aree completata (COM08, DOC05, DOC06, MEM09, REP18), `sb stop` nelle tabelle dei comandi.

### Test
- Gruppo `prompts`: `sb stop` nel registro dei comandi e composizione di MEM09.

## [2.6.1] - 2026-11-12

### Corretto
- Il lanciatore per repository `.secondbrain/run-tasks.ps1` inoltra al runner `-Provider`, `-Model`, `-Effort`, `-UseCliDefault` e `-AllowCustomModel`: prima il suo `-Run` usciva sempre con 2 quando la CLI accetta modello o impegno.
- `install-task-launcher.ps1` riconosce per hash un lanciatore installato da un modello precedente e mai modificato (stato `outdated`) e con `-Apply` lo sostituisce con backup verificato; un lanciatore modificato resta `different` e non viene toccato.
- Documentazione (DOC01, inglese e italiano): letture, Check, prompt e MCP non integrano mai le scritture accodate, lo fa solo `knowledge.ps1 -FlushPending` (#474); attesa del lock di una scrittura da CLI fino a `SECONDBRAIN_PENDING_WAIT_SECONDS` (predefinito 8 s) invece di «nessuna attesa»; esempi di `run-ready-tasks.ps1 -Run` con `-UseCliDefault` o `-Model`/`-Effort`; opzioni di `-UpdateTaskId` (`-Evidence`, `-Acceptance`, `-Description`, `-DecisionsFile`, `-Awaiting`, `-Requires`), registro `history/task-runs.jsonl`, `-Registry` e `-BackfillTaskRuns` nei tracker; `sb runner` nelle tabelle dei comandi; quota letta da ogni lanciatore nel ciclo su più repository; rimosso l'alias ritirato REP02. Nella voce 2.6.0 l'opzione indicata come `-Decisions` è `-DecisionsFile`.

### Test
- Gruppo `runner`: sostituzione di un lanciatore `outdated` e inoltro delle opzioni di modello tramite un runner sostitutivo.

## [2.6.0] - 2026-11-12

### Aggiunto
- Analisi in sola lettura con un modello leggero (`agents.ps1 -Analyze -Kind directives|task|task-resolve`, `Invoke-SBAgentOneShot`): profilo `ReadOnly` (Claude Code `plan` con Read, Grep e Glob, Codex `read-only`, Gemini `--approval-mode plan`), schema JSON nativo se la CLI lo offre (`--json-schema`, `--output-schema`) o nel prompt, quota letta prima, una nuova richiesta se la risposta non rispetta lo schema. `roles.light` in `config/agent-models.json`, sostituibile in `agent-models.local.json`; schemi in `config/analysis/`.
- Prompt DOC06 (direttive di repository proposte dal modello leggero, solo ciò che i blocchi caricati non coprono) e REP18 (analisi che rende autonomo un task, con chiamate `ask_user`, `propose_task_update`, `mark_not_automatable`); catalogo di 120 prompt.
- Registro delle esecuzioni del dossier `history/task-runs.jsonl` (schema `config/task-runs.schema.json`): un record per cambio di stato, esecuzione o evidenze nella stessa transazione del tracker, con l'esecutore (`Resolve-SBExecutor`: esplicito, `SECONDBRAIN_EXECUTOR`, ambiente della CLI, client MCP, `unknown`). `knowledge.ps1 -Registry` unisce tracker, archivio, registro e rapporti del runner; `-BackfillTaskRuns` copia i rapporti precedenti una volta sola.
- `knowledge.ps1 -UpdateTaskId` accetta `-Evidence`, `-Description`, `-Acceptance` e `-Decisions` (in `extensions.decisions[]`); MCP `task.update` accetta `evidence` (stringhe `riferimento|esito` o oggetti `{reference, outcome}`). Il prompt del runner passa all'agente il blocco «Decisioni della persona».
- Orchestratore: **Proponi struttura (modello leggero)** nelle Direttive con motivazioni, fonti e anteprima dei blocchi già caricati rispetto al budget di 25.000 caratteri; in Coda l'elenco completo dei task non avviabili con **Analizza**, domande a scelta multipla e conferma del confronto prima/dopo; passo **5 Registro** con badge per strumento, task archiviati e storico dei run (`runner-status.ps1 -List`); **Modello leggero per le analisi** nelle Impostazioni; note della finestra come eventi `ui` in `events.jsonl`.

### Modificato
- Un solo ciclo di processo per runner e analisi (`Invoke-SBAgentProcess`); cartelle per task uniche `<data>-runner-<seq>-<HHmmss>`; il runner passa `work.ps1 -Client <provider>`; chiusura dei task unificata in `Set-SBTaskClosure`.
- `orchestrator-e2e`: sei scenari, con proposta delle direttive, registro e analisi di un task.

### Corretto
- Il runner legge l'uscita 5 (scrittura accettata ma rinviata) come `deferred`, non come errore.
- `Get-SBRoadmap` conta i task completati anche nell'archivio; `archivedTasksCount` si ricalcola al salvataggio.
- L'orchestratore passa `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` alle finestre dopo gli argomenti di wry: il runtime WebView2 ignorava la variabile e la porta DevTools dei test restava chiusa.
- Registro: una pagina con un solo task restava un oggetto JSON invece di un elenco; una risposta lenta a un filtro precedente non sovrascrive più le righe.

## [2.5.0] - 2026-11-12

### Aggiunto
- Quota letta prima del run e prima di ogni task, mai riusata (`Get-SBAgentQuota`): Codex dai file di sessione (`rate_limits`, finestre di 5 ore e settimanale), Claude Code e Gemini CLI dall'ultimo limite segnalato da un agente sulla postazione (`rate_limit_event` o arresto per quota). `exhausted` con ripristino futuro non avvia agenti; `unknown` procede finché l'agente segnala il limite. Riga `quota` negli eventi e `quota`/`quotaObserved` in `status.json`.
- Ripresa dopo un limite: l'arresto per quota scrive `resume.json` (task interrotto, coda residua, riga del limite, ripristino, stato Git) e rimette in `todo` il task lasciato in corso; `run-ready-tasks.ps1 -Resume latest|<run>` riparte da lì con una nota di ripresa per l'agente.
- Prompt MEM07 (riprendi il lavoro fermato da un limite d'uso, importandolo da un altro account, branch o worktree) e MEM08 (avvio di sessione: posizione, stato del repository, allineamento e prossimi task); catalogo di 118 prompt.
- `sb prompt` legge la cartella corrente e ne indica la posizione (repository gestito, senza onboarding, checkout di SecondBrain, nessun progetto), separa i comandi per il repository da quelli di attivazione e manutenzione di SecondBrain e propone la catena iniziale standard.
- Modalità ridotta: in un repository senza dossier i prompt di repository si compongono senza dossier con un blocco `<degraded>` che elenca le funzioni non disponibili.
- MCP `get_prompt` accetta `repositoryPath` facoltativo: contesto e task pronti del repository nei prossimi passi.
- `sb runner` da riga di comando riporta `choices` (modelli, impegni, predefiniti e quota di ogni agente pronto, letti al momento).

### Modificato
- `run-ready-tasks.ps1 -Run` richiede `-Model` ed `-Effort` (se la CLI li accetta) oppure `-UseCliDefault`; senza scelta esce con 2 ed elenca le opzioni appena lette. REP15 chiede agente, modello e impegno in chat con una domanda a scelta multipla prima di ogni avvio.
- Orchestratore: alla pressione di Avvia rileva di nuovo gli agenti, la conferma mostra modello e impegno effettivi e passa `-UseCliDefault` per il predefinito; lo stato mostra la quota letta e la data di chiusura di un run concluso.

### Corretto
- Falsi arresti per quota: il limite si riconosce solo nell'involucro d'errore finale dell'agente con i testi di ciascun provider, mai nel testo dell'agente, nell'output degli strumenti o nello stderr di un agente interrotto; un limite di frequenza temporaneo (429, `rate_limit_error`, quota al minuto di Gemini) è `throttled` e non ferma il giro; timeout e crash conservano il proprio stato.
- `Get-SBAgentCapabilitiesAll` senza `-Provider` passava l'elenco dei provider come un solo valore.
- Fixture `orchestrator-e2e`: titoli dei task con il separatore `—` richiesto dal tracker.

## [2.4.0] - 2026-11-12

### Aggiunto
- Monitoraggio del runner: l'agente scrive a eventi (Claude Code `stream-json`, Codex `exec --json`, Gemini `stream-json` se offerto) letti riga per riga in `agent-output.jsonl`; eventi `agent` compatti (`start`, `tool`, `text`, `result`, `error`). Con `-Run` ogni giro ha una cartella `report/<data>-runner-run-<ora>-<pid>` con `status.json` (fase, PID, task, ultimo segnale, conteggi, file di arresto) aggiornato a ogni evento e almeno ogni 15 secondi, ed `events.jsonl`. `-StallMinutes` (predefinito 5) emette `stalled` senza fermare nulla; un secondo `-Run` sullo stesso repository esce con 2 finché il primo è vivo.
- `scripts/runner-status.ps1` (verdetto `working`, `stalled`, `finished`, `orphaned`, `none`; `-Follow`, `-Stop`) e lo strumento MCP in sola lettura `get_runner_status` (12 strumenti).
- `scripts/runner.ps1`: `sb runner` apre l'orchestratore desktop sul repository corrente (`-Mode auto|gui|cli`) e ripiega sull'anteprima della CLI con il motivo (`prerequisites-missing`, `build-failed`, `no-display`, `launch-failed`); REP15 chiede prima la scelta fra app desktop e riga di comando.
- Orchestratore: precaricamento del repository da `--repo`, flusso a passi con testata di riepilogo, rimozione dei repository recenti persistente, pannello di esecuzione con verdetto, passi dell'agente ed età dell'ultimo segnale, dialogo alla chiusura con coda attiva e riaggancio del run alla riapertura.
- Suite `orchestrator-e2e` (Playwright via DevTools di WebView2 sul binario di rilascio, SecondBrain sintetico di `test-orchestrator-fixture.ps1`), inclusa in `-Full`.
- Prompt DOC05 (diagrammi, locandine, infografiche e flussi per social, siti e marketing dal codice reale) e COM08 (intento del progetto, limiti, applicabilità in produzione e confronto con alternative note); catalogo a 116 prompt.

### Modificato
- Rilevamento degli agenti: oltre al `PATH` ereditato, `PATH` utente e di sistema dal registro, WinGet Links, WindowsApps, npm, pnpm, Volta, scoop, bun, Homebrew, snap, nvm, fnm e `~/.local/bin`, e Codex del Microsoft Store; probe in parallelo con `status` e `origin`; `agents.ps1 -Probe -Clients` elenca anche gli IDE non pilotabili con il motivo.
- Modelli: gli elenchi contengono solo ciò che la CLI installata e la sua configurazione espongono; la tabella di riserva serve solo a convalidare un modello scritto a mano e un agente non installato non espone modelli.
- Orchestratore: la coda parte come processo staccato con log su file; le impostazioni si leggono e si scrivono a ogni modifica invece di riscrivere una lista in memoria; «Importa testo da file» copia il testo nell'editor; il bersaglio delle direttive è sempre il blocco gestito del dossier.
- `Get-SBHostId` funziona anche fuori da Windows.

### Corretto
- I repository rimossi dall'orchestratore non ricompaiono più dopo la riapertura o il salvataggio delle impostazioni.
- Codex installato solo come pacchetto del Microsoft Store risultava non installato; Gemini non installato mostrava i modelli della tabella di riserva.
- Processo agente con codifica UTF-8 esplicita su standard input, output ed errore.
- Documentazione: il runner scrive il tracker solo per parcheggiare come `user_required` un task rimasto `todo`.

## [2.3.0] - 2026-11-12

### Aggiunto
- `sources.ps1 -Decide` (`accept`, `reject`, `known-variant`): chiude una versione di fonte senza modifiche a mano; ogni decisione si aggiunge a `entries/<id>/decisions.json` (`config/source-decisions.schema.json`) con motivo, autore, data e impronta, fuori dall'hash della scheda. Una candidata rifiutata (`reviewStatus` `rejected`) non è più pendente e lo stesso contenuto non viene ricollezionato; una variante nota di una versione verificata non è segnalata come `changed` (#490).
- `sources.ps1 -AddEffectiveDate`: aggiunge una data di efficacia a una scheda validata; Check segnala `effective-date-unverified` per normativa e legale con date `requires-verification` (#489).
- Categoria dichiarata derivata da `kind` (`Get-SBSourceCategory`: normativa, legale, prodotto, riferimento), con i nuovi tipi `dependency`, `license` e `runbook` e la colonna nel catalogo (#489).
- Test end-to-end di `mapping-outdated` sulle schede dei dossier (#439).

### Modificato
- `source.schema.json`: per `regulation` e `decision` sono obbligatori giurisdizione diversa da `Global`, identificativo ufficiale e almeno una data di efficacia (#489).
- Registro: date di efficacia per D.Lgs. 151/2015, D.Lgs. 185/2016 (verificate), L. 132/2025 e ARERA 135/2022 (da verificare); candidata nist-ssdf 20261110 rifiutata e variante nota EDPB 20261027 registrata (#448).
## [2.2.0] - 2026-11-12

### Modificato
- Direttive revisione 1.1 «contesto snello» (proposta `2026-11-12-contesto-snello`): testo comune, postazione e blocco gestito di `AGENTS.md` ridotti; la chiusura aggiunge una voce di memoria solo per una nuova decisione durevole e sostituisce lo stato di `context.md` invece di estenderlo.
- Tetto di avvio Slim da 50.000 a 25.000 caratteri (`Get-SBSlimStartupBudget`, configurazione portabile, `knowledge.ps1 -Budget`). La vista memoria per agenti ha un tetto di 5.000 caratteri, voci abbreviate senza motivi e priorità vincoli > gotcha > decisioni; le voci omesse restano in `memory.md`. Il profilo Full elenca i task in una riga ciascuno. `-Startup -Report` conta anche le definizioni degli strumenti MCP.

### Aggiunto
- `cleanup.ps1 -CheckRuntime`: motivo `foreign-content` per una cartella conforme che contiene un layout `.runtime/hosts/<id>/repos/<altro>` annidato di un altro repository (reparse point non seguiti, cartelle `fixture` escluse) (#530).
- `test-secondbrain-pending.ps1` (60 verifiche CLI della coda pendente) eseguito da `-Only pending` e da `-Full` (#521).

### Corretto
- Conteggio dei turni della traccia: `ts` letto con `-DateKind String` e cultura invariante; con cultura it-IT giorno e mese si scambiavano quando entrambi ≤ 12 (dal 12 novembre), non per la mezzanotte (#528). Stessa lettura per le righe native del ciclo memorie.
- PARA: dopo `Archive`/`Restore` l'albero vuoto rimosso viene atteso finché sparisce (cancellazione pendente su Windows con handle aperti); il test tracker-audit riporta l'output del CLI in caso di errore (#525).
## [2.1.0] - 2026-11-12

### Aggiunto
- Comando `sb runner` (`scripts/runner-gui.ps1`): apre il runner desktop `app/orchestrator` su Windows, macOS e Linux e lo compila prima con `npm run tauri build -- --no-bundle` quando il binario manca o è più vecchio dei sorgenti; `-Rebuild` forza la compilazione, `-NoLaunch` e `-WhatIf` non avviano l'app. Fase `runner-gui` in `-Only runner`.

## [2.0.0] - 2026-11-12

### Rimosso (incompatibile)
- Letture tra progetti: `crossProjectReads` in `config/shared.json`, `extensions.readRepositories` dei task e `SECONDBRAIN_RUNNER_READS` non esistono più; ogni repository legge e scrive solo il proprio dossier (#475).

### Modificato (incompatibile)
- Letture pure: `knowledge.ps1`, `prompts.ps1`, `secondbrain.ps1 -Check` e il server MCP non integrano più le scritture accodate; il recupero avviene solo con `knowledge.ps1 -FlushPending`, limitato al dossier in lavoro. Tutti gli strumenti MCP tranne `submit_dossier_write` dichiarano `readOnlyHint=true` (#474).
- `03-resources` è tracciato in Git (metadati, trascrizioni, evidenze delle fonti riusabili), esclusi gli originali scaricabili e gli screenshot QA; `resources.ps1 -Restore` e `-Sync` ripristinano gli originali con verifica SHA-256. `check-distribution` controlla originali e licenze (#478).

### Aggiunto
- Gruppo di test `cleanclone` (Full e CI): attivazione da un clone pulito (#479).
- Gruppo di test `lint` (`-Only lint`, incluso in `-Full`); rilievi ammessi documentati in `PSScriptAnalyzerSettings.psd1`.
- `cleanup.ps1 -CheckRuntime` (sola lettura): ogni cartella `hosts/<id>/repos/<repo>/<categoria>/<yyyyMMdd>-<slug>` deve avere un `MANIFEST.json` coerente con postazione, repository, categoria e nome; elenca le cartelle fuori schema con il motivo ed esce 1 se ne trova. `-RuntimeReport` aggiunge la sezione «Cartelle fuori schema» (`Get-SBRuntimeOwnership`, #477).

### Corretto
- `Invoke-SBPendingWrites -Repository` integra solo le richieste del dossier indicato; le voci differite riportano il proprio repository (#473).
- Lint: catch vuoti registrati con `Write-Verbose`, assegnazioni inutilizzate e confronti con null corretti (rilievi da 160 a 107).
- `app/orchestrator`: la coda non preseleziona alcun task (#517); vite 6.4.6 azzera il rilievo di npm audit (#518).

## [1.23.1] - 2026-11-11

### Corretto
- `app/orchestrator`: su Windows la radice di SecondBrain risolta con `canonicalize` aveva il prefisso `\\?\` e gli script segnalavano «Postazione non attivata»; il prefisso viene rimosso (`plain_path`, con test). I messaggi di errore mostrano il codice di uscita come numero invece di `Some(2)`.

### Modificato
- `app/orchestrator/src-tauri/Cargo.lock` tracciato in Git per build riproducibili.
- `docs/orchestratore.md` e `docs/orchestratore.it.md`: limiti aggiornati con le prove locali (build Rust, finestra fino all'anteprima della coda) e con GitHub Actions disabilitato sul repository.

## [1.23.0] - 2026-11-11

### Aggiunto
- `app/orchestrator`: app desktop Tauri 2 (Windows, macOS, Linux) che sceglie un checkout gestito, prepara e approva le direttive specifiche del repository, compone la coda dei task pronti con provider, modello e impegno e la esegue in sequenza con avanzamento in tempo reale. Guida in `docs/orchestratore.md`.
- `scripts/SecondBrain.AgentAdapters.psm1` e `scripts/agents.ps1`: probe delle CLI Claude Code, Codex e Gemini (`--version`, `--help`, configurazione locale, tabella di riserva `config/agent-models.json` con override per postazione), argomenti headless con profilo di permessi fisso; `-Directives` legge le direttive e prepara o applica una proposta tramite `approve-revision.ps1` e `secondbrain.ps1 -Sync`.
- `run-ready-tasks.ps1`: `-Provider claude|codex|gemini`, `-Model`, `-Effort` validati sul probe (`-AllowCustomModel`), `-TaskIds` per una coda esplicita ordinata, `-Events` (righe JSON su standard error), `-StopFile`; schema di quota esteso a Codex e Gemini.
- Gruppo di test `agents` (36 verifiche) e nuove verifiche nel gruppo `runner`; job CI `orchestrator` su Ubuntu, macOS e Windows.

### Modificato
- `check-distribution.ps1` ammette `app/` nel perimetro pubblico.

## [1.22.3] - 2026-11-11

### Aggiunto
- Test Quick: nessun ciclo nel grafo dei moduli (compresi gli `Import-Module` tardivi), con prova su un ciclo sintetico.

### Modificato
- Refactoring interno senza cambi ai contratti: `Get-SBParaRuntimePaths` passa da `SecondBrain.Para.psm1` a `SecondBrain.TrackerImport.psm1` (spezza il ciclo Tracker/Para/TrackerImport; `para.ps1` e `recover.ps1` importano TrackerImport).
- Il vocabolario dei valori di `extensions.requires` e il nome `computer-use` stanno in `SecondBrain.ComputerUse.psm1`; Tracker (`Get-SBTaskRequiresValues`, wrapper omonimo) e TaskRunner li leggono da lì.

## [1.22.2] - 2026-11-11

### Aggiunto
- Workflow GitHub Actions su `windows-latest` (Quick, indici dei prompt, distribuzione, lint, scansione di pubblicazione) e badge di stato nel README.
- Test Quick: i numeri di strumenti MCP e prompt citati nei documenti derivano dal codice; ancore e file dei link interni esistono; nessun titolo legato a una versione.
- README: destinatari (singolo utente, studio), isolamento per repository, registro delle fonti e quando non usare SecondBrain.

### Modificato
- `build-prompts.ps1 -Check` gira anche senza postazione attivata (clone pulito).
- Suite predefinita: i gruppi essential girano in tre processi paralleli con fixture proprie (circa 58 s, budget 120 s); `-Only` e `-Sequential` li eseguono in un solo processo. `test-secondbrain-essential.ps1` accetta `-Groups` separati da virgola.
- 81 messaggi di errore (`prompts.*`, `promptscli.*`, `trackerimport.*`) indicano il prossimo passo, senza punto finale per frase singola.
- `knowledge.ps1`: le scritture accettate ma non ancora applicate (differite o in conflitto) escono con 5; 0 significa applicata. Tabella dei codici 0-5 documentata e verificata da Quick.
- `secondbrain.ps1 -Check`: `aligned` dipende solo dai file (`issues`); i rilievi ambientali (caricamento IDE, account, consenso MCP, ambito di scrittura, fonti, compattazione) sono nel nuovo campo `environment` e non cambiano il codice di uscita.
- Test: `-Setup -All` è rifiutato con il prossimo passo (`-AllIdes`).
- Documenti corretti: undici strumenti MCP, 114 prompt, ancore senza versione, link italiani verso le pagine italiane.
- Baseline di lint aggiornata (161 riscontri: due nuovi file con accenti, uno risolto).

## [1.22.1] - 2026-11-11

### Aggiunto
- `knowledge.ps1 -PendingWrites`: `-PendingSummary` (totali per stato) e `-PendingState` (filtro); output predefinito invariato.
- `setup-status.ps1`: funzionalità raccomandate in testa, `summary` per funzionalità e oggetto `exit` che spiega il codice di uscita.
- Test Quick: una chiave di messaggio ha una sola definizione.

### Modificato
- `-NewTask` e `task.new` validano priorità, ID e titolo.
- `computer-use.ps1`: ID app senza spazi, hash mancante distinto, comando di applicazione in anteprima, usi senza argomenti, tabella non annidata.
- `run-ready-tasks.ps1`: agente mancante con errore pulito e uscita 2.
- Circa 70 messaggi di errore (`portable.*`, `tracker.*`, `backup.*`, `recover.*`) indicano il prossimo passo.

### Corretto
- Sei definizioni duplicate di messaggi tra script e moduli.

## [1.22.0] - 2026-11-11

### Aggiunto
- `computer-use.ps1`: `-Table` stampa la tabella delle capacità per IDE (computer use pre-approvabile o no); `-CodexApps -AppId` mostra in anteprima l'aggiunta di app a `[computer_use.windows] always_allowed_app_ids` di Codex e `-Apply -PreviewSha256` la scrive con backup verificato (solo aggiunte).
- Preflight del runner dalla tabella: i task con `requires:computer-use` girano solo se l'agente ha una pre-approvazione documentata e presente; l'anteprima riporta `computerUse`.
- `-Requires` in `knowledge.ps1` (`-UpdateTaskId`, `-NewTask`) e campo `requires` nei tool MCP di scrittura, con valori validati.
- Avviso soft di budget all'avvio: il totale conta anche `AGENTS.md` e la direttiva globale più grande (#458).

### Modificato
- 17 messaggi di errore (it/en) indicano ora il prossimo passo (sessioni di accesso, task non trovato, scritture differite, agente del runner, parametri MCP).
- La policy di pubblicazione non ha più il ripiego su `.runtime/publication/policy.json` (#435); `publication.ps1 -MigratePolicy` la copia una volta nel file tracciato.
## [1.21.0] - 2026-11-11

### Aggiunto
- Runner (`run-ready-tasks.ps1`): i task con `extensions.requires` = `computer-use` sono esclusi con motivo `requires:computer-use`, perché `claude -p` non può approvare le app.
- `Invoke-SBPendingWrites -WaitMs`: le scritture differite attendono il lock in modo limitato (`SECONDBRAIN_PENDING_WAIT_SECONDS`, predefinito 8 s); `knowledge.ps1 -FlushPending` attende la durata standard del lock e il runner integra i pendenti dopo ogni task.

### Modificato
- Tetto del primo caricamento Slim da 30.000 a 50.000 caratteri, con fonte unica `Get-SBSlimStartupBudget` (rimossi i default duplicati); direttiva globale aggiornata con la proposta `2026-11-11-startup-cap-50k`.
- `test-secondbrain.ps1 -Full`: il gruppo `concurrency` gira da solo dopo i gruppi paralleli.
- Documentato il codice di uscita di `secondbrain.ps1 -Check` e `ide-map.ps1 -Verify`.

## [1.20.0] - 2026-11-10

### Aggiunto
- `resources.ps1 -Check|-BuildIndex|-Sync [-IfStale]`: alberatura standard di `03-resources`, file di controllo `CONTROL.json` e indice `INDEX.md` per ogni risorsa, sincronizzazione del registro delle fonti con nuove versioni solo candidate, chiusura dei riferimenti normativi con limiti e coda di revisione `normative-queue.json`.
- Controllo `mapping-outdated`: una mappatura di prodotto che punta a una versione precedente a quella accettata di un regolamento o decisione.
- `resources-hook.ps1`: ponte non bloccante di avvio sessione per `-Sync -IfStale`; `-ShowConfiguration` stampa la voce senza modificare impostazioni.
- `setup-status.ps1` e prompt SYS17 (`sb setup`): prima configurazione guidata con funzioni facoltative proposte dallo stato della postazione.
- `lint.ps1` con `config/PSScriptAnalyzerSettings.psd1` e baseline `config/lint-baseline.json`.
- Gruppi di test `resources` e `setup-status`.

## [1.19.0] - 2026-11-10

### Aggiunto
- `secondbrain.ps1 -AddRepo <percorso> [-Customer] [-ApplyAdd]`: arruola un solo repository con anteprima, in `config/local/allowlist.json`; con l allowlist presente la discovery non legge né elenca i repository esterni.
- `secondbrain.ps1 -NewProject <percorso> [-Remote] [-Customer] [-ApplyNew]`: progetto da zero (cartella, git init, allowlist, dossier, tracker, greenfield, cliente).
- `knowledge.ps1 -Roadmap [-Format Markdown|Json] [-Since]`: roadmap degli interventi del solo repository in lavoro.
- `publication.ps1 -MigratePolicy -ApplyMigration` e policy tracciata `config/publication-policy.json`, letta da CLI e MCP: il reset di `.runtime` non cambia l esito.
- Test di perimetro (knowledge, MCP, work.ps1), di allowlist, new-project, roadmap e policy tracciata.

### Modificato
- `work.ps1` rifiuta in una sessione runner i repository diversi da quello del task.
- Budget di `test-secondbrain.ps1 -Full` da 300 a 600 s (run parallelo misurato 300-450 s; concurrency passa da sola).

### Rimosso
- `-All` dal Setup.
## [1.18.0] - 2026-11-10

### Aggiunto
- `para.ps1 -NewArea`: crea una PARA area in `02-areas/<id>` (responsabilità continua senza data di fine). Create le aree `governance`, `postazione` e `direttive`. Un'area senza `repository.json` non è più trattata come dossier di repository.
- Un `README.md` per ogni cartella PARA (`01-projects`, `02-areas`, `03-resources`, `04-archives`) e per `config/`, con ruolo, chi scrive e cosa non va messo; guida `docs/riferimento/struttura-cartelle.it.md` con la mappa dei permessi di scrittura.
- Test: `access.ps1 -Start` con `-SessionId` proprio e rifiuto di un identificatore già usato.

### Modificato
- `access.ps1 -Start` accetta un `-SessionId` nuovo (prima lo ignorava e ne generava uno proprio) e rimuove ad ogni avvio le sessioni chiuse, scadute o abbandonate.
- Direttive (revisione 1.0, proposta `2026-11-10-write-map`): le globali dichiarano che SecondBrain si scrive solo tramite script o tool MCP e mai a mano in PARA e `.runtime`; il blocco dei repository limita la scrittura al dossier `01-projects/<repo>/` e chiarisce l'uso del SessionId restituito da `-Start`.
- `.gitignore`: `02-areas/` ignorata, con `README.md` e `.gitkeep` tracciati nelle cartelle PARA.
## [1.17.1] - 2026-11-10

### Modificato
- `para.ps1 -NewProject`: `-Areas` è facoltativo e accetta anche gli id dei dossier dei repository; un progetto a termine può non avere collegamenti (prima richiedeva almeno un'area). Messaggi e descrizioni MCP parlano di dossier repository invece di aree; MEM05 e `tree` descrivono archiviazione e collegamenti dei dossier come progetti.

### Aggiunto
- Documentazione dell'uso stabile di `.runtime` su una postazione di prova (contenuto ammesso, nessun backup, procedura di reset e nuovo Setup) in `runtime-maintenance`.

## [1.17.0] - 2026-11-10

### Modificato
- Allowlist prima di tutto: la discovery richiede `-Roots` esplicite (nessuna scansione di tutti i volumi, anche nel Setup interattivo) e il rapporto `discovery.json` salvato contiene solo i repository scelti, con il conteggio degli altri.
- Isolamento per progetto: `-All`, `-AllDossiers`, `all=true` e le ricerche senza repository risolto sono rifiutati. `config/shared.json` ha `crossProjectReads` (predefinito `false`) per riabilitare le viste tra repository.
- I dossier dei repository sono PARA di tipo progetto in `01-projects/<nome>--<hash>/` con `repository.json`, `specs/`, `material/` e `data/`; il predicato `Test-SBRepoDossier` accetta anche le vecchie aree di `02-areas/products/`. `Setup` crea i nuovi dossier in `01-projects`.

### Aggiunto
- `para.ps1 -MigrateToProjects` (anteprima, poi `-Apply`, `-Only`): sposta i dossier da `02-areas/products/` a `01-projects/` con una transazione PARA per dossier, aggiornando binding e stato.
- Controlli nei gruppi `quick` e `runner` per radici obbligatorie, isolamento predefinito e dossier come progetto.

## [1.16.0] - 2026-11-10

### Modificato
- Catalogo prompt riorganizzato: 113 schede (erano 120) in 17 aree e due gruppi, repository corrente e SecondBrain centrale. Le aree raggruppano per attività o necessità e non più per prefisso del codice; `catalog.json` ha il campo `group` per area e `related` accetta fino a 10 voci.
- Accorpati i prompt duplicati: MEM04 in MEM06, PRG06 in PRG04, DEV08 in SEC01, DEV07 in DEV02, AUD05 in TST06, GOV01 in GOV02, REP10 in REP04. I codici eliminati non si riusano.
- MEM01, MEM06 e AUD04 non escono più dal repository corrente (niente PARA, altri dossier, `.runtime`, licenze); AUD01 è in modalità scrittura perché esporta.

### Aggiunto
- Controlli del catalogo: ogni codice citato in una scheda esiste ed è elencato tra i `related` (`build-prompts.ps1`, suite `prompts`); test su gruppi e perimetro delle schede di repository.

### Corretto
- Il server MCP (`mcp-server.ps1`) legge e scrive lo stdio in UTF-8 senza BOM con flussi espliciti, invece di `[Console]::In/Out` che seguono la code page OEM: trattino lungo e lettere accentate non arrivano più alterati (`Compatibilit├á`) né in ingresso né in uscita. Il gruppo `mcp-writes` forza la code page 850 e verifica l'andata e ritorno.

## [1.15.0] - 2026-11-09

### Aggiunto
- `ide-detect.ps1`: ogni voce della selezione (`-Ides` con `-Scope`, oppure `-Interactive`) include `pairCommand`, il comando `mcp-server.ps1 -Pair -Target <id> -Scope <user|project>` in sola anteprima, senza `-Apply`. Il rilevamento resta in sola lettura.

### Modificato
- `backup.ps1` esclude i dati rigenerabili di `.runtime/hosts`: cartelle `fixture`, `tmp`/`temp` e `fixture-*`, `tmp-*`, `tests-*` dei repository, `sources/python`, ogni `cache` e le cartelle `work` con MANIFEST `closed`. Evidenze, rapporti, work aperti, configurazione e dossier restano. Sulla postazione di sviluppo l'archivio passa da circa 64 GB a 3,18 GB.

### Corretto
- `backup.ps1` e `Get-SBFileHash` calcolano hash e copia in streaming: i file oltre 2 GB (compreso lo zip del backup) non falliscono più con il limite di `ReadAllBytes`.
- Il caso `write-denied` del gruppo `concurrency` sonda l'ACL di rifiuto e, se il processo non la applica (per esempio il tool Bash di un agente), si salta con un avviso esplicito invece di fallire.

## [1.14.0] - 2026-11-09

### Aggiunto
- Prompt WEB07 (hardening di un sito), WEB08 (verifica e aggiornamento dell'indicizzazione e degli strumenti dei motori di ricerca) e WEB09 (governo di crawler e bot IA), in inglese e italiano.
- Nuova categoria «Manutenzione SecondBrain» (prefisso MNT) con MNT01-MNT07: pianificazione del giro, controllo di salute, riordino del dossier, prova di ripristino dei backup, revisione del runtime, aggiornamento di fonti e skill, revisione delle direttive; ogni scheda rimanda ai prompt SYS, MEM e REP correlati.
- Il catalogo conta 120 prompt.
- `.github/CODEOWNERS` con il titolare del repository.

### Corretto
- Il test di handshake MCP (`test-secondbrain-mcp-handshake.ps1`) pretendeva annotazioni uguali per tutti i tool, mentre `preview_dossier_write` è di sola lettura e `submit_dossier_write` è idempotente dalla 1.3.0: l'asserzione ora segue le annotazioni reali (126 controlli su 7 client).
- Conteggi del catalogo (120 prompt in 17 aree) e tabelle delle categorie WEB, AIS e MNT allineati in README e guide.

## [1.13.0] - 2026-11-09

### Aggiunto

- Rilevamento IDE più robusto (Windows): percorsi di installazione noti, affidabilità e prove per ogni IDE, ambiti supportati (utente, progetto, sistema).
- scripts/ide-detect.ps1: elenco in sola lettura con selezione multipla e domanda sull ambito per ogni IDE, anche non interattivo (-Ides, -Scope, -Json).
- Strumento MCP `list_ides` (undici strumenti): la chat propone scelta multipla e ambito; SYS03 lo richiama.
- Prompt WEB01-WEB06 (siti e app web, dalla progettazione al rilascio), AIS01-AIS09 (AI aziendale: inferenza locale, integrazione con applicativi e produzione, chatbot per siti esistenti, RAG, operazioni, conformità, costi, agenti) e COM07 (analisi del repository e skill autorevoli proposte per progetto).
- Gruppo di test `ide` con profilo sintetico.

### Modificato

- REP16 rende i task avviabili da REP15: regole di selezione del runner e anteprima senza `-Run` che deve selezionarli.

## [1.12.1] - 2026-11-09

### Corretto

- Anteprima del runner (`run-ready-tasks.ps1`): `skipped` riporta ogni task pronto escluso con il codice del motivo (`stream:`, `execution:`, `awaiting:`, `status:`, `max-tasks`), così operatore e agente vedono perché un task non parte.
- Schede REP15-REP17 (EN e IT): lo strumento a scelta multipla è opzionale e l archiviazione è automatica.

### Modificato

- Test del runner: copre i motivi di esclusione e il ramo del lanciatore con `SECONDBRAIN_HOME` assente (uscita 2, messaggi it/en).

## [1.12.0] - 2026-11-08

### Aggiunto

- Guardiano delle letture del runner: `run-ready-tasks.ps1` passa all agente `SECONDBRAIN_RUNNER_REPOSITORY` e `SECONDBRAIN_RUNNER_READS`; `Assert-SBRunnerReadScope` (in `knowledge.ps1` e nei tool MCP) rifiuta `-All`, `-AllDossiers`, `all=true`, `allDossiers=true`, letture fuori dall allowlist e scritture fuori dal repository del task. Non è una sandbox: azzerare le variabili toglie il limite.
- Operazione MCP `task.update`: i tool di scrittura accettano `awaiting` e `readRepositories` con la validazione di `Update-SBTrackerTask`, coda con replay idempotente.
- Test del parcheggio del runner (fase `parking`, agente finto) e del guardiano (fase `guard`, CLI e MCP).

### Modificato

- Commento di intestazione di `run-ready-tasks.ps1`: il parcheggio come `user_required` è l unica scrittura del tracker.

## [1.11.0] - 2026-11-08

### Aggiunto

- Allowlist di lettura per task: `extensions.readRepositories` (identità validate), `knowledge.ps1 -ReadRepositories` e `-Awaiting`, anche dalla coda pending. Il prompt del runner elenca le sole letture consentite in sola lettura.
- Regola di perimetro nei prompt operativi (`perimeter`) e nel prompt del runner: solo il repository del checkout, nessun task di altri repository, nessun `-All`, `-AllDossiers`, `all=true`.
- Parcheggio nel runner: un task rilasciato che termina ancora `todo` passa a `user_required`, così un limite ripetuto non viene ritentato.

### Modificato

- REP16: le regole del task (allowlist, permessi, esito atteso, comportamento del runner) si definiscono prima del rilascio, in modo che il task sia autosufficiente. REP15: il runner scrive il tracker solo per parcheggiare.

## [1.10.1] - 2026-11-08

### Modificato

- 
un-ready-tasks.ps1: l agente del runner può usare anche Grep, Glob e Skill (--allowedTools), strumenti di sola lettura o consultazione; i divieti su commit, push, tag, reset, clean e rimozioni restano invariati. Documentato in operations.

## [1.10.0] - 2026-11-08

### Aggiunto

- Tre prompt per la gestione autonoma dei task: REP15 (esegui i task autonomi pronti con il runner, monitora e registra l esito), REP16 (sblocca i task bloccati verificando il motivo reale) e REP17 (riordina il tracker, archivia i completati e metti le qualifiche dopo lo sviluppo). Schede EN e IT, voci di catalogo e indici rigenerati: 94 prompt.
- `test-secondbrain-runner.ps1`: misura per fase del gruppo `runner` (riga PHASES RUNNER).

### Corretto

- `run-ready-tasks.ps1` leggeva il tracker come tabella hash, quindi la selezione passava ogni task da `knowledge.ps1 -Task` (circa 1,3 s l uno). Ora lo legge come oggetti: anteprima da 16 a 2,2 s, gruppo `runner` da 211 a 109 s da solo, Full da 329 a 253 s (budget 300 s).

## [1.9.0] - 2026-11-08

### Aggiunto

- Un lanciatore per ogni repository: `scripts/templates/run-tasks.launcher.ps1` e `scripts/install-task-launcher.ps1`. Il generatore mostra l anteprima per impostazione predefinita; con `-Apply` scrive `.secondbrain/run-tasks.ps1` solo dove manca (mai sovrascrive un file diverso, salta SecondBrain, nessun percorso personale, nulla in stage né committato). Il lanciatore trova SecondBrain con `SECONDBRAIN_HOME` ed esegue il runner solo per il proprio checkout.

### Modificato

- `run-ready-tasks.ps1` gestisce un solo repository: rimosse le opzioni `-Repository` e `-AllRepositories` della 1.8.0; per un altro repository si usa `-CheckoutPath` o il lanciatore. Con un checkout diverso da SecondBrain il prompt indica i percorsi assoluti degli strumenti. Test e documentazione aggiornati (gruppo `runner`, 63 verifiche).

## [1.8.0] - 2026-11-08

### Aggiunto

- `run-ready-tasks.ps1`: avanzamento in console su standard error (selezione, `[n/totale]`, segnale ogni minuto, riepilogo), esecuzione su uno o tutti i repository gestiti con `-Repository` e `-AllRepositories` (ogni agente parte nel checkout del repository; repository senza checkout o dossier saltati e riportati), lettura del tracker una sola volta per la selezione, classificazione `crashed` e `no-output`. Gruppo di test `runner` con agente finto (73 verifiche), incluso in Full. Documentato in `operations`.
- `activity.ps1 -Operation RetentionBackups`: anteprima e applicazione vincolata all hash per i backup del registro attività con record nominativi scaduti.
- Lock Python delle fonti con hash per ogni pacchetto, installabile con `pip --require-hashes`.

### Modificato

- Le scritture del registro attività non conservano più copie binarie nominative in `.runtime/backups`; la scadenza rigenera anche indice e mappa. Il precedente contenuto resta recuperabile dal registro.

## [1.7.0] - 2026-11-08

### Aggiunto

- `scripts/run-ready-tasks.ps1` e `SecondBrain.TaskRunner.psm1`: esecuzione dei task autonomi del tracker, uno per sessione agente nuova. Anteprima per impostazione predefinita, `-Run` su richiesta, timeout, report per esecuzione, arresto per quota o dopo tre fallimenti e divieti di commit, push e cancellazione. Verificato solo nella selezione (Quick 29); l esecuzione con agente reale non è qualificata.

## [1.6.0] - 2026-11-07

### Modificato

- Budget della suite predefinita da 90 a 120 s (misurata a ~91-93 s, nessun errore di test); misura opzionale per controllo di Essential con `SECONDBRAIN_TEST_TIMING=<file>`.

### Aggiunto

- Convenzione `topics/normative|policy/` per le categorie di ricerca, documentata in portable-brain EN/IT.
- Scadenza del registro attività (`activity.ps1 -Operation Retention`): record nominativi oltre 12 mesi sostituiti da aggregati senza utente in `retention.json`, anteprima con hash obbligatorio per `-Apply`, ripresa senza doppio conteggio.
- Definizioni dei subagenti (F8): formato JSON versionato come asset del dossier (`subagents/`), permessi risolti come intersezione con il padre (mai oltre, nessuna scrittura senza il percorso MCP rivisto), export per client in anteprima sotto `.runtime` (`scripts/subagents.ps1`) e campi `parent`/`agent` nel registro attività con verifica della sessione padre.

## [1.5.0] - 2026-11-07

### Aggiunto

- Registro attività del team (F6): schema versionato, registro append-only in `history/activity/`, indici per repository, utente e periodo, mappa Mermaid generata e importazione dei turni Trace (`scripts/activity.ps1`). L'attivazione reale resta separata e disabilitata.
- Verifica delegata di IDE e account (`scripts/ide-observation.ps1`): pacchetto di istruzioni per un agent installato, registrazione della ricevuta con anteprima e hash, potatura dopo `-Unbind`; scheda SYS01 estesa.
- Ricerca nella conoscenza per categoria (`-Category` / `category`: memoria, informazioni, normative, policy, prompt) e incrementale (`-PreviousRevision` / `previousRevision`, risposta `unchanged` senza riscontri ripetuti).
- `-IdeAccount` accetta `observation=<ricevuta>` sotto `.runtime` per leggere revisione e hash invece di digitarli; refusi, alias o id diversi e percorsi fuori perimetro sono rifiutati.

### Modificato

- Il bridge della memoria accetta solo payload nativi con evento Stop; eventi anticipati, altri nomi o payload senza tipo sono soppressi prima di cattura, promozione e sessione writer.
- Permit -Apply richiede `-PreviewSha256` e rifiuta hash mancante, alterato o diverso prima di configurazione, sessioni e ricevute.
- Guide EN/IT e README allineati; fixture positive e negative aggiunte.

## [1.4.0] - 2026-11-07

### Aggiunto

- Operazione CLI Permit con anteprima e autorizzazione esplicita del singolo turno, vincolata a repository, sessione, richiesta e revisioni del collector.
- Fixture del percorso ricevuta → Stop → cattura → promozione, con casi di riuso, divieto, privati e confini nativi dei tre client.

### Modificato

- Il bridge richiede percorso e hash della ricevuta CLI; permessi manuali precedenti e ricevute alterate o obsolete restano soppressi senza bloccare il turno.
- Guide EN/IT con fallback guidato e distinzione tra contratto su fixture e qualifiche live rinviate.

## [1.3.0] - 2026-11-07

### Aggiunto

- Anteprima e invio MCP delle operazioni dossier: stato task, nuovo task, memoria, registro attività e history.
- Ricevuta CLI locale vincolata a contenuto, destinazione, precondizioni hash e ID idempotente; scadenza e rifiuto di piani alterati o obsoleti.
- Guida e matrice dei client per le scritture approvate, con registro attività reale disabilitato fino alla procedura di attivazione.

### Modificato

- Il server espone dieci strumenti; i due nuovi strumenti sono esclusi dalle preautorizzazioni esistenti.
- Gli invii MCP integrano solo la richiesta approvata e preservano conflitti, backup, ricevute e richieste estranee in coda.

## [1.2.0] - 2026-11-07

### Aggiunto

- Export opzionale delle radici scrivibili per Codex CLI e Claude Code, con anteprima, hash del piano, applicazione esplicita e backup verificati.
- Configurazione limitata al dossier, al coordinamento, ai backup e al runtime del repository; esposizione dei dati condivisi e limiti dei client documentati.

### Modificato

- Nuovi marker di transazione in .runtime/access, mantenendo rilevamento e recupero dei precedenti marker nella radice .runtime.
- Esportazione rifiutata per radici troppo ampie, destinazioni di altre sessioni, anteprime obsolete e directory UNC non supportate da Claude Code.

## [1.1.0] - 2026-11-07

### Aggiunto

- Setup team da un checkout locale con radice UNC, anteprima delle destinazioni e attivazione nello stesso flusso interattivo.
- Segnalazione dei dossier personale e team per la stessa identità, con confronto richiesto prima del consolidamento.

### Modificato

- Configurazione, ricevute, inventario e stato IDE del Setup team conservati sul disco locale della postazione.
- Journal di recupero delle transazioni team nel coordinamento condiviso.
- Guida iniziale e SYS03 aggiornati per il flusso locale e team.

## [1.0.1] - 2026-11-06

## [1.2.0] - 2026-11-02

### Aggiunto

- `MEM05`: regola unica per creare, aggiornare, archiviare e ripristinare progetti, aree e risorse del PARA; `para.ps1 -NewResource` e `-SetStatus`.
- `cleanup.ps1 -RuntimeReport`: indice leggibile di `.runtime` (opzionale `.runtime/INDEX.md`) e convenzione `<categoria>-<yyyyMMdd>-<slug>` per le nuove cartelle degli agent.
- `trace.ps1`: traccia di fine turno (hook Stop di Claude Code, solo metadati) e avviso `compaction-advised` in `secondbrain.ps1 -Check`.

### Modificato

- Direttive comuni 1.2: rimando a MEM05, nomi in `.runtime`, proposta di SYS05 alla chiusura del task; il contesto iniziale si carica con `knowledge.ps1 -Startup`, non con `prompts.ps1 -Context`.
- Il tetto di 30.000 caratteri del primo caricamento ha una fonte unica (`Get-SBSlimStartupBudget`).

## [1.1.0] - 2026-11-01

### Modificato

- Direttive comuni 1.1: ogni decisione durevole è una riga «Decisione: … — Motivo: …» in `memory.md` (nessun file ADR separato) e il cambio di versione accettato si registra nel `CHANGELOG.md`.
- `SYS11`: il ritiro predefinito di un prompt non usa `deprecations`, riservate a eliminazione e rinomina.
- Il modello di postazione rimanda a REP02 per la preparazione del README (REP06 è fuso in REP02).

## [1.0.0] - 2026-11-01

### Aggiunto

- Memoria, contesto e task per ogni progetto, con caricamento a strati entro 30.000 caratteri al primo avvio.
- Catalogo di 80 prompt in 13 aree, composti secondo CO-STAR.
- Server MCP in sola lettura per Claude, Codex e Antigravity.
- Controllo di pubblicabilità (REP05) su file, indice e storia.
- Backup e ripristino di ogni file sostituito.
- README e guide in `docs/`, con riferimento tecnico in `docs/riferimento/`.
