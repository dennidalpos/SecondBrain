# SecondBrain command reference

Each row shows a command or parameter, a short description and an example. Indented rows belong to the command above. Replace sample paths, repository names, URLs and task IDs before running an example. See the [user guide](cli/README.md) for workflows. Options shared by every subcommand, such as `--repo` of `sb task` and `sb kb`, are listed once under the parent command. The tables between `sb:commands` markers are generated from sb's own command definitions; edit the help text in `cli/src/cli.rs` and run `SB_BLESS=1 cargo test --test flow commands_md` in `cli/`.

## Help and navigation

<!-- sb:commands start commands guide completions -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb start` | Apply an available trusted local update, refresh managed files and show status, or browse command menus | `sb start` |
| ↳ `--details` | Show full local diagnostics and executable information | `sb start --details` |
| ↳ `--update-from <CHECKOUT>` | Trust this local source checkout for automatic updates of this PATH installation; builds wait while its source has uncommitted changes | `sb start --update-from .` |
| ↳ `--forget-update-source` | Revoke this user's automatic update consent for the PATH installation | `sb start --forget-update-source` |
| ↳ `<AREA>` | Command area to browse | `sb start work` |
| ↳ `<COMMAND...>` | Command and optional subcommands within the area | `sb start work task add` |
| `sb commands` | List every command with its parameters and descriptions | `sb commands` |
| `sb guide` | Explain the commands and workflows | `sb guide onboarding` |
| ↳ `<TOPIC>` | overview, commands, onboarding, tasks, prepare, chat, orchestrate, sources, rules, skills, run, check or mcp (default: overview) | `sb guide chat` |
| `sb completions` | Print a shell completion script for bash, zsh, fish, powershell or elvish | `sb completions powershell` |
| ↳ `<SHELL>` | The shell to complete in (required) | `sb completions powershell` |

<!-- sb:end -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb` | Open the start screen | `sb` |
| `sb help` | Show help for a command path | `sb help task add` |
| ↳ `[COMMAND...]` | Command and optional subcommand | `sb help task add` |

Start areas are `setup`, `work`, `rules`, `publish` and `help`. Menus are read-only and work before the data folder is initialized.

### Common options

| Command or parameter | Description | Example |
|---|---|---|
| ↳ `--home <PATH>` | Use a different data folder (default: SB_HOME, then repo_data next to sb) | `sb --home ./scratch-data init` |
| ↳ `-h, --help` | Show command help | `sb task add --help` |
| ↳ `-V, --version` | Show the installed version | `sb --version` |

## Setup

<!-- sb:commands init add unlink relink forget repos greenfield doctor -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb init` | Create the SecondBrain folder | `sb init` |
| `sb add` | Add the current (or given) repository, link its agent files and install the pre-push hook that runs `sb check` | `sb add` |
| ↳ `<PATH>` | Repository folder (default: the current folder) | `sb add ./sample-project` |
| ↳ `--files <FILES>` | Files to link: agents, claude, gemini (default: agents,claude,gemini) | `sb add --files agents,gemini` |
| ↳ `--no-files` | Do not write any file in the working tree (the pre-push hook in the Git folder is still installed) | `sb add --no-files` |
| ↳ `--greenfield` | Enable greenfield mode for this repository (pause new database migrations; existing migrations stay untouched) | `sb add --greenfield` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb add --by "anthropic -> sonnet 5.6"` |
| `sb unlink` | Remove the SecondBrain block and pointer files from a repository (the dossier stays) | `sb unlink` |
| ↳ `<PATH>` | Repository folder (default: the current folder) | `sb unlink ./sample-project` |
| `sb relink` | Point a dossier at the folder it moved to, or rename it after its GitHub remote was added, removed or replaced | `sb relink sample-project` |
| ↳ `<REPO>` | Identity or name of the dossier, as listed by `sb repos` (required) | `sb relink sample-project` |
| ↳ `<PATH>` | The checkout's new folder (default: the current folder) | `sb relink sample-project ./sample-project` |
| `sb forget` | Delete a dossier that no checkout uses any more, after a backup in <home>/backups | `sb forget sample-project` |
| ↳ `<REPO>` | Identity or name of the dossier, as listed by `sb repos` (required) | `sb forget sample-project` |
| ↳ `--dry-run` | Show what would be deleted and change nothing | `sb forget sample-project --dry-run` |
| `sb repos` | List the repositories | `sb repos` |
| `sb greenfield` | Enable, disable or show greenfield mode for a repository (pauses new database migrations while leaving existing ones untouched) | `sb greenfield` |
| ↳ `<STATE>` | on or off (omit to show the current state) | `sb greenfield on` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb greenfield --repo sample-project` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb greenfield --by "anthropic -> sonnet 5.6"` |
| `sb doctor` | Find what drifted (folders, links, blocks, MCP registrations, recorded client profiles); --fix repairs the safe ones (exit 2 if problems remain) | `sb doctor` |
| ↳ `--fix` | Repair what can be repaired without a decision. Installs the pre-push hook that runs `sb check` where it is missing, or adds it to an existing shell hook with a backup. Missing CLAUDE.md or GEMINI.md files are reported, not recreated (`sb add <path> --files claude`); a checkout on a drive or share that is not available is kept and reported | `sb doctor --fix` |

<!-- sb:end -->

Run `sb init` once per machine. After linking a checkout, use `sb guide onboarding` to inspect it and save initial context. `sb doctor` exits with code 2 when findings remain.

## Context and work

<!-- sb:commands context decide search run -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb context` | Show repository notes, tasks and Git recovery, or replace notes with --set (reads stdin) | `sb context` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb context --repo sample-project` |
| ↳ `--set` | Replace the context with non-blank text read from standard input | `echo "The API starts in src/main.rs" \| sb context --set` |
| ↳ `--if-empty` | Save initial context only if the dossier still has none (requires --set) | `echo "The API starts in src/main.rs" \| sb context --set --if-empty` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `echo "The API starts in src/main.rs" \| sb context --set --by "anthropic -> sonnet 5.6"` |
| ↳ `--budget <TOKENS>` | Keep the output within about this many tokens (a large state loses whole sections) | `sb context --budget 500` |
| ↳ `--compact` | Shorthand for a small budget (1500 tokens unless --budget is given) | `sb context --compact` |
| `sb decide` | Record a durable decision | `sb decide "Use SQLite for search because it works offline"` |
| ↳ `<TEXT>` | Decision and its reason, on one line and without a date: sb adds the current UTC date (required) | `sb decide "Use SQLite for search because it works offline"` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb decide "Use SQLite for search because it works offline" --repo sample-project` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb decide "Use SQLite for search because it works offline" --by "anthropic -> sonnet 5.6"` |
| `sb search` | Search context, decisions, tasks and sources | `sb search "login redirect"` |
| ↳ `<QUERY>` | Words to search for in the dossiers (required) | `sb search "login redirect"` |
| ↳ `--repo <REPO>` | Limit the search to one repository (default: all) | `sb search "login redirect" --repo sample-project` |
| `sb run` | Work through open tasks unattended on an sb/run-* branch, with automatic review and correction rounds | `sb run --dry-run` |
| ↳ `--agent <AGENT>` | claude, codex or gemini (asked when omitted) | `sb run --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--agent-cmd <AGENT_CMD>` | Any other agent: a command that reads the prompt on standard input. Like a known agent it needs --task, --limit or --all (asked for in a terminal). It chooses its own model, so --model and --effort are refused | `sb run --agent-cmd ./my-agent --limit 1` |
| ↳ `--task <TASK>` | Run only this task | `sb run --task 7 --agent codex --model gpt-6.2-sol` |
| ↳ `--limit <LIMIT>` | Run at most this many tasks (1 or more); tasks skipped before their agent starts do not count | `sb run --limit 3 --agent codex --model gpt-6.2-sol` |
| ↳ `--all` | Run every ready task | `sb run --all --agent codex --model gpt-6.2-sol` |
| ↳ `--model <MODEL>` | Model for a known agent, or "default" for the provider's own (asked for in a terminal, required otherwise) | `sb run --model gpt-6.2-sol --agent codex --limit 1` |
| ↳ `--effort <EFFORT>` | Effort level for Claude or Codex: low, medium, high, xhigh or max | `sb run --effort high --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--timeout <TIMEOUT>` | Timeout in minutes (1 or more) for each agent invocation or acceptance check (default: 30) | `sb run --timeout 45 --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--rounds <ROUNDS>` | Maximum implementation rounds from 1 to 10 (default 2 for built-in agents). Use 0 for a single pass without review (default for custom commands) | `sb run --rounds 3 --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--allow-cmd <ALLOW_CMD>` | Program Claude Code or Gemini CLI may run without asking (Gemini 0.68+ through a per-run policy file in the data folder, older builds through --allowed-tools), such as cargo (repeatable). The programs in each task's acceptance command and Commands handoff are added, except shells, interpreters, wrappers and script hosts (such as sh, bash, cmd, pwsh, python, perl, ruby, node, npx, bun, env, xargs, sudo, nohup, timeout, find, awk, eval, exec, source, cscript, mshta, osascript), also named with a version (such as node20) or as a Windows launcher (such as npx.cmd or git.cmd), and files of the repository (such as ./check.sh), which only this flag allows; git from a task is limited to git status, git diff, git log and git show, and `--allow-cmd git` allows all of git. The list limits only the agent's own shell, not the acceptance command or Git hooks that sb runs itself, and it is best effort: a build tool such as cargo or npm can still run code | `sb run --allow-cmd cargo --agent claude --model opus --limit 1` |
| ↳ `--isolated-accept` | Run each acceptance check in a temporary Git worktree that holds exactly the candidate tree, so edits made in the checkout while it runs cannot affect the result. Ignored files (dependencies, build output, .env) are not there, so the check starts from a clean tree | `sb run --isolated-accept --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--sandbox` | Run the agent inside its own OS sandbox: Claude Code with Seatbelt (macOS) or bubblewrap (Linux, WSL2) and no network unless allowed, Codex in workspace-write with network access off, Gemini CLI with sandbox-exec, Docker or Podman. The run stops if the agent has no sandbox here (Claude Code on native Windows, a custom --agent-cmd). The acceptance command and sb's own Git steps then run without credential helpers, askpass, SSH agent, GitHub tokens or network Git transports; Git hooks still run, and credentials stored in files stay readable. It also stops when GEMINI_SANDBOX=false or SANDBOX would switch off the Gemini sandbox, or the checkout's Claude settings list sandbox.excludedCommands | `sb run --sandbox --agent codex --model gpt-6.2-sol --limit 1` |
| ↳ `--sandbox-allow-domain <DOMAIN>` | Domain the Claude Code sandbox may reach, such as crates.io (repeatable, requires --sandbox); without it the sandbox has no network. Codex and Gemini CLI keep their own network profile | `sb run --sandbox --sandbox-allow-domain crates.io --agent claude --model opus --limit 1` |
| ↳ `--dry-run` | List the tasks that would run and the programs each may run (and any left out), then stop | `sb run --dry-run` |

<!-- sb:end -->

Without a terminal, a built-in agent needs a model and one of `--task`, `--limit` or `--all`. Custom agent commands manage their own model. [Unattended runs](cli/README.md#unattended-runs)

### Sources

<!-- sb:commands kb -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb kb` | Sources: extracted text of documents, notes and media kept per repository (PARA) | `sb kb list` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb kb --repo sample-project list` |
| `sb kb add` | Store extracted text as a source (reads standard input unless --text-file is given) | `echo "# Extracted text" \| sb kb add "Supplier contract 2026"` |
| ↳ `<TITLE>` | Short source title (required) | `echo "# Extracted text" \| sb kb add "Supplier contract 2026"` |
| ↳ `--text-file <FILE>` | Read the extracted text from this file instead of standard input | `sb kb add "Supplier contract 2026" --text-file ./extract.md` |
| ↳ `--kind <KIND>` | file, web, note, chat, connector or media (default: file with --original, else note) | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --kind file` |
| ↳ `--origin <ORIGIN>` | Where the text came from (URL, connector item or path); the same origin makes a new revision | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --origin https://example.invalid/contract` |
| ↳ `--original <FILE>` | Copy this original file into the folder that only you read; sb never opens it afterwards | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --original ./contract.pdf` |
| ↳ `--para <PARA>` | project, area, resource or archive (default: project with --task, else resource) | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --para archive` |
| ↳ `--tag <TAG>` | Tags, comma separated | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --tag contract,2026` |
| ↳ `--task <TASK>` | Task this source belongs to | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --task 7` |
| ↳ `--summary <SUMMARY>` | Three to five lines that say what the source holds | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --summary "Signed supplier contract; renewal due in March"` |
| ↳ `--allow-sensitive` | Keep the source although its text, title, summary or origin looks like it holds secrets or personal data | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --allow-sensitive` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `echo "# Extracted text" \| sb kb add "Supplier contract 2026" --by "anthropic -> sonnet 5.6"` |
| `sb kb list` | List the current sources | `sb kb list` |
| ↳ `--para <PARA>` | Only this PARA group: project, area, resource or archive | `sb kb list --para archive` |
| ↳ `--tag <TAG>` | Only sources with this one tag | `sb kb list --tag contract` |
| ↳ `--task <TASK>` | Only sources of this task | `sb kb list --task 7` |
| ↳ `--json` | Print sources as machine-readable JSON | `sb kb list --json` |
| `sb kb show` | Show one source with its summary and chunks | `sb kb show 7` |
| ↳ `<ID>` | Source number (required) | `sb kb show 7` |
| ↳ `--chunk <CHUNK>` | Show only this chunk (1-based) | `sb kb show 7 --chunk 2` |
| ↳ `--budget <TOKENS>` | Keep the output within about this many tokens | `sb kb show 7 --budget 500` |
| `sb kb search` | Search the sources (ranked, with a snippet); archived sources rank lower | `sb kb search "login redirect"` |
| ↳ `<QUERY>` | Words to search for (required) | `sb kb search "login redirect"` |
| ↳ `--para <PARA>` | Only this PARA group: project, area, resource or archive | `sb kb search "login redirect" --para archive` |
| ↳ `--limit <LIMIT>` | Show at most this many sources (default: 20) | `sb kb search "login redirect" --limit 3` |
| `sb kb move` | Move a source to another PARA group | `sb kb move 7 archive` |
| ↳ `<ID>` | Source number (required) | `sb kb move 7 archive` |
| ↳ `<PARA>` | project, area, resource or archive (required) | `sb kb move 7 archive` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb kb move 7 archive --by "anthropic -> sonnet 5.6"` |
| `sb kb tag` | Add or remove tags on a source | `sb kb tag 7 --add contract,2026` |
| ↳ `<ID>` | Source number (required) | `sb kb tag 7 --add contract,2026` |
| ↳ `--add <ADD>` | Tags to add, comma separated | `sb kb tag 7 --add contract,2026` |
| ↳ `--remove <REMOVE>` | Tags to remove, comma separated | `sb kb tag 7 --remove contract,2026` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb kb tag 7 --by "anthropic -> sonnet 5.6" --add contract,2026` |
| `sb kb rm` | Delete a source and its chunks (the original file is never deleted) | `sb kb rm 7` |
| ↳ `<ID>` | Source number (required) | `sb kb rm 7` |
| `sb kb stats` | Counts per PARA group, size, and originals without a source | `sb kb stats` |
| `sb kb compact` | Drop superseded revisions and duplicate chunks, strip repeated headers and blobs, then vacuum | `sb kb compact --dry-run` |
| ↳ `--dry-run` | Show what would be removed without changing anything | `sb kb compact --dry-run` |
| `sb kb export` | Write one Markdown file per source (with front matter) into an empty folder outside Git | `sb kb export --out ../sample-sources` |
| ↳ `--format <FORMAT>` | Only md is supported (default: md) | `sb kb export --format md --out ../sample-sources` |
| ↳ `--out <DIR>` | The folder to write (empty and outside Git) (required) | `sb kb export --out ../sample-sources` |

<!-- sb:end -->

The caller extracts the text (an agent in a desktop app, a plugin or connector, or a person); sb stores it as chunks in `kb.db` inside the repository's dossier, searchable with SQLite FTS5. `--original` copies the file once into `originals/<dossier>/` in the data folder (or `SB_ORIGINALS`, which must be outside any Git repository); it is stored as `<id>-<name>` (or `<id>-<n>-<name>` when that name is taken), an existing original is never overwritten, source numbers are never reused, sb never opens it again, and neither `kb.db` nor `originals/` is synchronized by `sb sync`. A text, title, summary or origin that looks like a secret or personal data is refused unless `--allow-sensitive` is given; a path in the home folder is accepted as an origin. Read `sb guide sources` for the workflow.

### Tasks

<!-- sb:commands task finding prepare orchestrate -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb task` | Manage tasks, claims and unattended handoffs | `sb task list` |
| ↳ `--repo <REPO>` | Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one) | `sb task --repo sample-project list` |
| `sb task add` | Create a task | `sb task add "Fix the login redirect"` |
| ↳ `<TITLE>` | Short task title (required) | `sb task add "Fix the login redirect"` |
| ↳ `--body <BODY>` | Task scope, inputs and acceptance criteria | `sb task add "Fix the login redirect" --body "Preserve the requested return URL"` |
| ↳ `-p, --priority <PRIORITY>` | 1 (highest) to 4 | `sb task add "Fix the login redirect" --priority 2` |
| ↳ `--needs-user` | A person must act or decide | `sb task add "Fix the login redirect" --needs-user` |
| ↳ `--blocked-by <IDS>` | Ids of tasks that must be done first (comma separated) | `sb task add "Fix the login redirect" --blocked-by 3,5` |
| ↳ `--accept <COMMAND>` | A one-line command that must exit 0 before an unattended run marks the task done | `sb task add "Fix the login redirect" --accept "cargo test"` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task add "Fix the login redirect" --by "anthropic -> sonnet 5.6"` |
| `sb task list` | List open tasks (--all includes done ones) | `sb task list` |
| ↳ `--all` | Include completed tasks | `sb task list --all` |
| ↳ `--json` | Print tasks as machine-readable JSON | `sb task list --json` |
| `sb task ready` | List the tasks that can start now: todo, unblocked, free, not waiting on a person | `sb task ready` |
| ↳ `--json` | Print ready tasks as machine-readable JSON | `sb task ready --json` |
| `sb task claim` | Take a ready task for a while (the lease runs out after --minutes) | `sb task claim 7 --by docs-agent` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task claim 7 --by docs-agent` |
| ↳ `--by <BY>` | Who takes it (an agent or a person) (required) | `sb task claim 7 --by docs-agent` |
| ↳ `--author <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task claim 7 --by docs-agent --author "anthropic -> sonnet 5.6"` |
| ↳ `--minutes <MINUTES>` | Minutes before the task claim expires (default: 30) | `sb task claim 7 --by docs-agent --minutes 15` |
| `sb task release` | Give a claimed task back | `sb task release 7` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task release 7` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task release 7 --by "anthropic -> sonnet 5.6"` |
| `sb task show` | Show one task | `sb task show 7` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task show 7` |
| `sb task done` | Mark a task done | `sb task done 7` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task done 7` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task done 7 --by "anthropic -> sonnet 5.6"` |
| `sb task archive` | Move old done tasks and old decisions to the archive (still searchable) | `sb task archive --older-than 90` |
| ↳ `--older-than <DAYS>` | Archive done tasks and decisions last touched more than this many days ago (required) | `sb task archive --older-than 90` |
| `sb task prepare` | Interview the owner and prepare a task for unattended work | `sb task prepare 7` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task prepare 7` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task prepare 7 --by "anthropic -> sonnet 5.6"` |
| `sb task set` | Change a task | `sb task set 7 --status blocked` |
| ↳ `<ID>` | Task number in the repository (required) | `sb task set 7 --status blocked` |
| ↳ `--status <STATUS>` | todo, doing, blocked or done | `sb task set 7 --status blocked` |
| ↳ `--title <TITLE>` | Replace the task title | `sb task set 7 --title "Fix the login redirect"` |
| ↳ `-p, --priority <PRIORITY>` | New priority from 1 (highest) to 4 | `sb task set 7 --priority 2` |
| ↳ `--needs-user <NEEDS_USER>` | Whether a person must act or decide (true or false) | `sb task set 7 --needs-user true` |
| ↳ `--body <BODY>` | Replace the task description and acceptance criteria | `sb task set 7 --body "Preserve the requested return URL"` |
| ↳ `--blocked-by <IDS>` | Ids of tasks that must be done first (comma separated; empty clears) | `sb task set 7 --blocked-by 3,5` |
| ↳ `--accept <COMMAND>` | The acceptance command (empty clears) | `sb task set 7 --accept "cargo test"` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb task set 7 --by "anthropic -> sonnet 5.6"` |
| `sb finding` | Findings: problems seen along the way that nobody asked to solve now, kept apart from the tasks | `sb finding list` |
| ↳ `--repo <REPO>` | Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one) | `sb finding --repo sample-project list` |
| `sb finding add` | Store a finding, or turn a task into one with --move-task | `sb finding add "The login page logs a warning"` |
| ↳ `<TITLE>` | Short title | `sb finding add "The login page logs a warning"` |
| ↳ `--body <BODY>` | What was seen and the evidence | `sb finding add "The login page logs a warning" --body "Seen in the console after a redirect"` |
| ↳ `--found-in <ID>` | Task it was seen in | `sb finding add "The login page logs a warning" --found-in 7` |
| ↳ `--stops <REASON>` | Why the work cannot go on without it: task (cannot be completed), build (is broken), data (is lost) or security (a hole this round introduced) | `sb finding add "The login page logs a warning" --stops build` |
| ↳ `--move-task <ID>` | Turn this open task into a finding; it keeps its number and text | `sb finding add --move-task 7` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb finding add "The login page logs a warning" --by "anthropic -> sonnet 5.6"` |
| `sb finding list` | List the stored findings (--all includes dropped ones) | `sb finding list` |
| ↳ `--all` | Include dropped findings | `sb finding list --all` |
| ↳ `--json` | Print findings as machine-readable JSON | `sb finding list --json` |
| `sb finding show` | Show one finding | `sb finding show 7` |
| ↳ `<ID>` | Finding number in the repository (required) | `sb finding show 7` |
| `sb finding promote` | Make a finding a task with the same number; in an open round only one that stops the work joins it | `sb finding promote 7` |
| ↳ `<ID>` | Finding number in the repository (required) | `sb finding promote 7` |
| ↳ `--stops <REASON>` | Why the work cannot go on without it: task, build, data or security | `sb finding promote 7 --stops build` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb finding promote 7 --by "anthropic -> sonnet 5.6"` |
| `sb finding drop` | Discard a finding; it stays readable with sb finding list --all | `sb finding drop 7` |
| ↳ `<ID>` | Finding number in the repository (required) | `sb finding drop 7` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `sb finding drop 7 --by "anthropic -> sonnet 5.6"` |
| `sb prepare` | List the tasks waiting for input and how an agent interviews the owner to prepare them | `sb prepare` |
| ↳ `<ID>` | Show one task instead of the whole queue | `sb prepare 7` |
| ↳ `--json` | Print the queue as JSON | `sb prepare --json` |
| ↳ `--repo <REPO>` | Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one) | `sb prepare --repo sample-project` |
| `sb orchestrate` | Print the open tasks and the guide for the chat agent to coordinate them with subagents | `sb orchestrate` |
| ↳ `--start <GOAL>` | Open a round with this goal, one sentence: its list of tasks is closed, and new tasks become findings until --close | `sb orchestrate --start "Publish the release"` |
| ↳ `--tasks <IDS>` | Ids of the tasks in the round (comma separated; default: all open tasks) | `sb orchestrate --tasks 3,5 --start "Publish the release"` |
| ↳ `--close` | Close the open round; its tasks stay as they are | `sb orchestrate --close` |
| ↳ `--repo <REPO>` | Repository (identity, its last part, or a folder; default: the current one; inside an added checkout only that one) | `sb orchestrate --repo sample-project` |

<!-- sb:end -->

Use `sb prepare` to list tasks with incomplete interviews or open questions. An agent uses its structured question tool and saves the owner's answers with MCP `prepare_task`. Use `sb task prepare 7` to interview in a terminal. Confirm `ready` when every answer and authorization is settled, `hold` when anything is outstanding, or `cancel` to discard the interview. Use the `chat` guide to work through confirmed tasks.

Use `sb orchestrate` in a chat to let its agent coordinate all open tasks: it prepares them with you first, then works through them with subagents. What it finds along the way is stored as a finding, and at the end it proposes at most 3 of them. [How it works](cli/README.md#coordinate-all-open-tasks-from-a-chat)

A finding is a problem seen along the way that nobody asked to solve now. `sb orchestrate --start` closes the list of tasks, and until `sb orchestrate --close` every new task is stored as a finding. [Findings and rounds](cli/README.md#findings-and-rounds)

## Rules and skills

<!-- sb:commands rules skill -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb rules` | General and repository rules: show, set, sync | `sb rules show` |
| `sb rules show` | Print the general rules and the repository's rules | `sb rules show` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb rules show --repo sample-project` |
| `sb rules set` | Replace the repository's rules (or the general ones with --general) from standard input | `echo "Run cargo test before committing." \| sb rules set` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `echo "Run cargo test before committing." \| sb rules set --repo sample-project` |
| ↳ `--general` | Replace the general rules (rules.md) instead | `echo "Run cargo test before committing." \| sb rules set --general` |
| ↳ `--by <ACTOR>` | Author signature for this write (AI agents: '<provider> -> <model>', e.g. 'anthropic -> sonnet 5.6') | `echo "Run cargo test before committing." \| sb rules set --by "anthropic -> sonnet 5.6"` |
| `sb rules sync` | Refresh managed instructions in linked repositories or explicit agent files | `sb rules sync` |
| ↳ `--agent-file <FILE>` | Global agent instructions file (repeat to select more files) | `sb rules sync --agent-file ./agent-profile/AGENTS.md` |
| ↳ `--check` | Check the selected files without writing (exit 2 if any differ) | `sb rules sync --check --agent-file ./agent-profile/AGENTS.md` |
| `sb skill` | Skills kept in SecondBrain, read by agents on demand: list, show, add, update, remove | `sb skill list` |
| `sb skill list` | List the skills | `sb skill list` |
| `sb skill show` | Print a skill | `sb skill show review-checklist` |
| ↳ `<NAME>` | Skill name (required) | `sb skill show review-checklist` |
| `sb skill add` | Store or replace a skill (text from --file or standard input); the skills shipped with sb are refreshed by `sb skill update` and cannot be replaced | `sb skill add my-checklist --file ./SKILL.md` |
| ↳ `<NAME>` | Skill name (required) | `sb skill add my-checklist --file ./SKILL.md` |
| ↳ `--file <FILE>` | Source Markdown file (default: read standard input) | `sb skill add my-checklist --file ./SKILL.md` |
| `sb skill update` | Install or refresh the skills shipped with sb | `sb skill update` |
| ↳ `--check` | Only report outdated skills, change nothing | `sb skill update --check` |
| `sb skill remove` | Remove a skill you added; the skills shipped with sb are kept and cannot be removed | `sb skill remove my-checklist` |
| ↳ `<NAME>` | Skill name (required) | `sb skill remove my-checklist` |

<!-- sb:end -->

## Publication and data transfer

<!-- sb:commands check import export sync -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb check` | Scan what a push would publish for secrets, personal data and dossier text (exit 2 on findings) | `sb check` |
| ↳ `<PATH>` | Repository folder (default: the current folder) | `sb check ./sample-project` |
| ↳ `--history` | Scan every commit of every branch, not only the unpushed ones | `sb check --history` |
| ↳ `--json` | Print findings as machine-readable JSON | `sb check --json` |
| ↳ `--install-hook` | Install a Git pre-push hook that runs `sb check` (`sb add`, `sb start` and `sb doctor --fix` do it by default; an existing shell hook gets a managed block and a `.sb-backup` copy) | `sb check --install-hook` |
| ↳ `--uninstall-hook` | Remove the pre-push hook installed by sb, or its block from an existing hook | `sb check --uninstall-hook` |
| `sb import` | Add what a repository's AGENTS.md, CLAUDE.md, GEMINI.md, Cursor and Copilot files say to its rules (reads only) | `sb import` |
| ↳ `<PATH>` | Repository folder (default: the current folder) | `sb import ./sample-project` |
| ↳ `--pack <FILE>` | Import a repository pack (.sbkb) written by `sb export --format sqlite` | `sb import --pack ./team.sbkb` |
| ↳ `--repo <REPO>` | With --pack: the repository to import into (must match the pack's identity) | `sb import --repo sample-project --pack ./team.sbkb` |
| ↳ `--merge` | With --pack: add what is missing and keep the local text (default); a pack source whose origin is already here becomes its newest revision, and the report lists each local source it replaces | `sb import --merge --pack ./team.sbkb` |
| ↳ `--replace` | With --pack: make the dossier equal to the pack, after a backup in <home>/backups | `sb import --replace --pack ./team.sbkb` |
| ↳ `--dry-run` | Show what would be imported | `sb import --dry-run` |
| `sb export` | Write a dossier (or every dossier) as Markdown or JSON, or one repository as a pack (sqlite) | `sb export` |
| ↳ `--repo <REPO>` | Repository identity, name or folder (default: current checkout) | `sb export --repo sample-project` |
| ↳ `--all` | Export every repository | `sb export --all` |
| ↳ `--format <FORMAT>` | md, json or sqlite (a .sbkb pack with the sources, context, decisions, tasks and rules; needs --out) (default: md) | `sb export --format json` |
| ↳ `--out <FILE>` | Write to a new file instead of standard output (not inside a Git repository; an existing file is refused) | `sb export --out ../sample-dossier.md` |
| `sb sync` | Keep the data folder in a private Git remote and in step between machines (scans for secrets first) | `sb sync` |
| ↳ `--remote <URL>` | The private remote to use the first time (origin) | `sb sync --remote https://example.invalid/my-private-dossier.git` |
| ↳ `--no-push` | Commit and merge, but do not push | `sb sync --no-push` |

<!-- sb:end -->

The publication scan includes unpublished commit messages, changed Git blobs and the messages of pushed annotated tags. A finding yields exit code 2. `sb import` requires a linked repository. `sb sync --no-push` can still fetch, commit and update the local data folder. [Publication check](cli/README.md#publication-check)

## MCP

<!-- sb:commands mcp -->

| Command or parameter | Description | Example |
|---|---|---|
| `sb mcp` | Run the MCP server on standard input and output, or register it with a client | `sb mcp` |
| `sb mcp install` | Add `sb mcp` to a client's configuration (asked when --client is omitted) | `sb mcp install --client codex` |
| ↳ `--client <CLIENT>` | claude-desktop, claude-code, codex, cursor, vscode (alias for copilot), vscode-local (editor-managed VS Code), copilot, windsurf, devin, gemini or antigravity | `sb mcp install --client codex` |
| ↳ `--no-allow` | For claude-code: do not add the SecondBrain rules (one mcp__secondbrain__<tool> per tool, except prepare_task, prepare_queue, claim_task, promote_finding, start_round, close_round, link_repo, set_repo_rules and set_greenfield) to permissions.allow in the Claude Code user settings.json, so Claude Code keeps asking before each SecondBrain tool | `sb mcp install --no-allow --client claude-code` |
| `sb mcp align` | Repoint an existing Codex, Claude, Gemini or Antigravity registration to the running executable | `sb mcp align --client codex` |
| ↳ `--client <CLIENT>` | codex, claude-desktop, claude-code, gemini or antigravity (required) | `sb mcp align --client codex` |
| ↳ `--check` | Check the existing registration without writing | `sb mcp align --client codex --check` |
| `sb mcp uninstall` | Remove `sb mcp` from a client's configuration | `sb mcp uninstall --client codex` |
| ↳ `--client <CLIENT>` | Client ID (see sb mcp clients) | `sb mcp uninstall --client codex` |
| `sb mcp config` | Print the entry to add by hand, and the file it goes in | `sb mcp config --client codex` |
| ↳ `--client <CLIENT>` | Client ID (see sb mcp clients) | `sb mcp config --client codex` |
| `sb mcp clients` | List the supported clients and their configuration files | `sb mcp clients` |
| `sb mcp profile` | Keep the client profiles of this computer that `sb doctor` checks besides the current one | `sb mcp profile list` |
| `sb mcp profile add` | Record a profile folder and check its registration and global instructions (reads only) | `sb mcp profile add --client codex ./work-profile/codex` |
| ↳ `--client <CLIENT>` | claude-code, claude-desktop or codex (required) | `sb mcp profile add --client codex ./work-profile/codex` |
| ↳ `<FOLDER>` | The folder that CLAUDE_CONFIG_DIR, CLAUDE_DESKTOP_CONFIG_DIR or CODEX_HOME names for this profile (required) | `sb mcp profile add --client codex ./work-profile/codex` |
| `sb mcp profile list` | List the recorded profiles | `sb mcp profile list` |
| `sb mcp profile remove` | Stop checking a profile; its folder stays as it is | `sb mcp profile remove --client codex ./work-profile/codex` |
| ↳ `--client <CLIENT>` | claude-code, claude-desktop or codex (required) | `sb mcp profile remove --client codex ./work-profile/codex` |
| ↳ `<FOLDER>` | The recorded folder (see sb mcp profile list) (required) | `sb mcp profile remove --client codex ./work-profile/codex` |

<!-- sb:end -->

Supply `--client` when running without a terminal. Use `sb mcp clients` for supported IDs and configuration paths. [Client setup](cli/README.md#mcp)

### MCP tools

The tool column identifies the tool. The example column supplies its JSON arguments. Use `list_repos` to find repository identities.

<!-- sb:mcp-tools -->

| Tool or parameter | Description | Example |
|---|---|---|
| `list_repos` | List the repositories SecondBrain knows, with their open task counts | `{}` |
| `link_repo` | Link a local Git checkout and create its private dossier if needed. Use when the user wants to onboard a repository. Existing dossier data is preserved. The onboarding guide explains how to inspect the checkout and save an initial context | `{"path": "/work/sample-project"}` |
| ↳ `path` | Absolute path to the Git checkout on the machine running sb mcp (required) | `{"path": "/work/sample-project"}` |
| ↳ `link_agent_files` | Write the managed AGENTS.md block and Claude and Gemini pointers if requested; defaults to false | `{"path": "/work/sample-project", "link_agent_files": true}` |
| `get_context` | Repository notes, recent decisions, tasks and Git recovery. Records a private local checkpoint of the observed checkout. Call it before working on the repository. Pass budget (tokens) to keep the answer small | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| ↳ `budget` | Approximate token limit; rules are complete; a large state loses whole sections, tasks and decisions are trimmed to fit | `{"repo": "sample-project", "budget": 500}` |
| `list_tasks` | List a repository's tasks; open ones unless status is given | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| ↳ `status` | Which tasks; open by default (open, all, todo, doing, blocked, done) | `{"repo": "sample-project", "status": "open"}` |
| `get_task` | Show one task with its full description | `{"id": 7, "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "repo": "sample-project"}` |
| ↳ `id` | Task number (required) | `{"id": 7, "repo": "sample-project"}` |
| `add_task` | Create a task | `{"title": "Fix the login redirect", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"title": "Fix the login redirect", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `title` | Task title (required) | `{"title": "Fix the login redirect", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `body` | Markdown description and acceptance criteria | `{"title": "Fix the login redirect", "body": "Preserve the requested return URL", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `priority` | Priority from 1 (highest) to 4 | `{"title": "Fix the login redirect", "priority": 2, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `needs_user` | True when a person must act or decide | `{"title": "Fix the login redirect", "needs_user": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"title": "Fix the login redirect", "by": "anthropic -> sonnet 5.6"}` |
| `add_finding` | Store a problem seen along the way that nobody asked to solve now. It is not a task and does not show in task lists | `{"title": "The login page logs a warning", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"title": "The login page logs a warning", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `title` | Short title (required) | `{"title": "The login page logs a warning", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `body` | What was seen and the evidence | `{"title": "The login page logs a warning", "body": "Seen in the console after a redirect", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `found_in` | Task it was seen in | `{"title": "The login page logs a warning", "found_in": 7, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `stops` | Only when the work cannot go on without it: the task cannot be completed, the build is broken, data is lost, or this round introduced a security hole (task, build, data, security) | `{"title": "The build fails on Linux", "stops": "build", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"title": "The login page logs a warning", "by": "anthropic -> sonnet 5.6"}` |
| `list_findings` | List the stored findings. Consult them when a problem comes up; do not work on them unless the owner asks | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| ↳ `all` | Include dropped findings | `{"all": true}` |
| `get_finding` | Show one finding with its evidence | `{"id": 9, "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 9, "repo": "sample-project"}` |
| ↳ `id` | Finding number (required) | `{"id": 9, "repo": "sample-project"}` |
| `promote_finding` | Make a finding a task, when the owner decided it or it stops the work. In an open round only one that stops the work joins the round | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Finding number (required) | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `stops` | Why the work cannot go on without it (task, build, data, security) | `{"id": 9, "stops": "build", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 9, "by": "anthropic -> sonnet 5.6"}` |
| `drop_finding` | Discard a finding: it leaves the default list and stays readable with all | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Finding number (required) | `{"id": 9, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 9, "by": "anthropic -> sonnet 5.6"}` |
| `start_round` | Open a round of orchestrate after the owner's go-ahead: its list of tasks is closed, and until close_round every new task is stored as a finding | `{"goal": "Publish the release", "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"goal": "Publish the release", "repo": "sample-project"}` |
| ↳ `goal` | Goal of the round in the owner's words, one sentence (required) | `{"goal": "Publish the release", "repo": "sample-project"}` |
| ↳ `tasks` | Numbers of the open tasks in the round; all open tasks by default | `{"goal": "Publish the release", "tasks": [3, 5]}` |
| `close_round` | Close the open round. Its tasks stay as they are and new tasks are tasks again | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| `ready_tasks` | List the tasks that can start now: todo, unblocked by other tasks, not claimed, not waiting on a person | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| `claim_task` | Take a ready task so no other agent works on it; the claim expires after `minutes`. Fails if the task is not ready | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "repo": "sample-project"}` |
| ↳ `id` | Task number (required) | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "repo": "sample-project"}` |
| ↳ `by` | Who claims it, for example the agent name (required) | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "repo": "sample-project"}` |
| ↳ `author` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `minutes` | Lease length; 30 by default | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6", "minutes": 15}` |
| `release_task` | Give a claimed task back (it becomes todo again) | `{"id": 7, "repo": "sample-project", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "repo": "sample-project", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Task number (required) | `{"id": 7, "repo": "sample-project", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | If set, release only if this holder still owns the active claim | `{"id": 7, "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `author` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 7, "author": "anthropic -> sonnet 5.6"}` |
| `update_task` | Change a task's status, title, priority, needs_user flag, body or blockers | `{"id": 7, "repo": "sample-project", "status": "done", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "repo": "sample-project", "status": "done", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Task number (required) | `{"id": 7, "repo": "sample-project", "status": "done", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | If set, update only if this holder still owns the active claim | `{"id": 7, "status": "done", "by": "docs-agent", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `author` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 7, "status": "done", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `status` | New status (todo, doing, blocked, done) | `{"id": 7, "repo": "sample-project", "status": "done", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `title` | New title | `{"id": 7, "title": "Fix the login redirect", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `priority` | New priority from 1 (highest) to 4 | `{"id": 7, "priority": 2, "author": "anthropic -> sonnet 5.6"}` |
| ↳ `needs_user` | True when a person must act or decide | `{"id": 7, "needs_user": true, "author": "anthropic -> sonnet 5.6"}` |
| ↳ `body` | New Markdown description and acceptance criteria | `{"id": 7, "body": "Preserve the requested return URL", "author": "anthropic -> sonnet 5.6"}` |
| ↳ `blocked_by` | Ids of tasks that must be done first; an empty list clears | `{"id": 7, "blocked_by": [3, 5], "author": "anthropic -> sonnet 5.6"}` |
| `prepare_queue` | List tasks waiting for an interview or owner input. Use the client's structured question tool and wait for every required answer before saving as ready | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| `prepare_task` | Save a task handoff. Ready requires explicit answers for every category, owner confirmation, and the interview revision from get_task. Use hold for unresolved questions. The acceptance command cannot be set here | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Task number (required) | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `scope` | Files or areas in scope (required) | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `acceptance` | Result and acceptance criteria (required) | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `checks` | Checks to run before the task counts as done | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "checks": "cargo test", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `commands` | Programs the agent may run without asking, comma separated | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "commands": "cargo, git", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `inputs` | Inputs or access needed; note what is missing | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "inputs": "staging token missing", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `decisions` | Decisions or constraints; note open ones | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "decisions": "keep the public API", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `authorizations` | Approvals given before the run (push, installs, network, deletions, accounts); note missing ones | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "authorizations": "push approved", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `confirmed` | Required for ready. True only after the owner has confirmed the scope, all answers and required authorizations | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": false, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `allow_commit` | Required for ready. True only if the owner expressly authorizes sb run to create local commits for this task on its runner branch | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": true, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `revision` | Interview revision from get_task before asking the owner. Required for ready | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "checks": "cargo test", "commands": "cargo", "inputs": "none missing", "decisions": "keep the public API", "authorizations": "none needed", "decision": "ready", "confirmed": true, "allow_commit": false, "revision": "v1-0123456789abcdef", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `decision` | ready if the agent has everything, hold if a person must still act (ready, hold) (required) | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 7, "scope": "cli/src", "acceptance": "tests pass", "decision": "hold", "by": "anthropic -> sonnet 5.6"}` |
| `add_decision` | Record a durable decision as one dated line. sb adds the current UTC date, so do not start the text with one | `{"text": "Use SQLite for a local index.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"text": "Use SQLite for a local index.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `text` | The decision and its reason on one line (required) | `{"text": "Use SQLite for a local index.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"text": "Use SQLite for a local index.", "by": "anthropic -> sonnet 5.6"}` |
| `set_context` | Replace the repository's current-state notes (keep them short) | `{"text": "The API starts in src/main.rs.", "repo": "sample-project", "if_empty": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"text": "The API starts in src/main.rs.", "repo": "sample-project", "if_empty": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `text` | Non-blank current-state notes in Markdown (required) | `{"text": "The API starts in src/main.rs.", "repo": "sample-project", "if_empty": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `if_empty` | Save initial context only if the dossier still has no context | `{"text": "The API starts in src/main.rs.", "repo": "sample-project", "if_empty": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"text": "The API starts in src/main.rs.", "by": "anthropic -> sonnet 5.6"}` |
| `get_guide` | Explain SecondBrain workflows and commands | `{"topic": "chat"}` |
| ↳ `topic` | overview, commands, onboarding, tasks, prepare, chat, orchestrate, sources, rules, skills, run, check or mcp. Defaults to overview | `{"topic": "chat"}` |
| `get_rules` | The general rules and the repository's own rules | `{"repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"repo": "sample-project"}` |
| `set_repo_rules` | Replace the repository's own rules (kept in the private dossier, not in the repository) | `{"text": "Run cargo test before committing.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"text": "Run cargo test before committing.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `text` | Markdown rules that replace the repository's own rules (required) | `{"text": "Run cargo test before committing.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"text": "Run cargo test before committing.", "by": "anthropic -> sonnet 5.6"}` |
| `set_greenfield` | Enable or disable greenfield mode for a repository (pauses new database migrations while leaving existing ones untouched) | `{"enabled": true, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"enabled": true, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `enabled` | True to enable greenfield mode (pause new migrations), false to disable it (required) | `{"enabled": true, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"enabled": true, "by": "anthropic -> sonnet 5.6"}` |
| `list_skills` | List the skills kept in SecondBrain with their descriptions | `{}` |
| `get_skill` | Read a skill before doing the kind of work it covers | `{"name": "review-checklist"}` |
| ↳ `name` | Skill name, as list_skills shows it (required) | `{"name": "review-checklist"}` |
| `search` | Search context, decisions, tasks and sources; all repositories unless repo is given | `{"query": "login redirect", "repo": "sample-project"}` |
| ↳ `query` | Search terms (required) | `{"query": "login redirect", "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"query": "login redirect", "repo": "sample-project"}` |
| `add_source` | Store a document, note, web page, chat or connector item as a source of the repository. Extract the text yourself (read the file, OCR, transcribe, fetch through a connector) and pass structured Markdown plus a short summary; sb never parses documents. Read get_guide(topic: sources) first. Ask the user for the PARA group and tags when unclear. Pass original_path to copy the original file into the folder that only the user reads | `{"title": "Supplier contract 2026", "text": "# Contract\n\nRenewal is due in March.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"title": "Supplier contract 2026", "text": "# Contract\n\nRenewal is due in March.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `title` | Short title (required) | `{"title": "Supplier contract 2026", "text": "# Contract\n\nRenewal is due in March.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `text` | Extracted text in Markdown (headings, tables as Markdown, transcripts with timestamps). At most 2 MiB (required) | `{"title": "Supplier contract 2026", "text": "# Contract\n\nRenewal is due in March.", "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `kind` | What the source is (file, web, note, chat, connector, media) | `{"title": "Contract", "text": "x", "kind": "file", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `origin` | URL, connector item or path the text came from. The same origin again makes a new revision | `{"title": "Pricing", "text": "x", "origin": "https://example.invalid/pricing", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `original_path` | Absolute path of the original file on the machine running sb mcp; it is copied once and never opened again | `{"title": "Contract", "text": "x", "original_path": "/home/user/contract.pdf", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `para` | project: tied to a goal or task; area: ongoing responsibility; resource: reference; archive: inactive. Defaults to project with task_id, else resource (project, area, resource, archive) | `{"title": "Contract", "text": "x", "para": "area", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `tags` | Tags for the source | `{"title": "Contract", "text": "x", "tags": ["contract", "2026"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `summary` | Three to five lines on what the source holds | `{"title": "Contract", "text": "x", "summary": "Renewal due in March", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `task_id` | Task this source belongs to | `{"title": "Contract", "text": "x", "task_id": 7, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `allow_sensitive` | Set only after the user agreed to keep a text, title, summary or origin that looks like secrets or personal data | `{"title": "Contract", "text": "x", "allow_sensitive": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"title": "Contract", "text": "x", "by": "anthropic -> sonnet 5.6"}` |
| `list_sources` | List the repository's current sources, newest first, archive last | `{"para": "archive", "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"para": "archive", "repo": "sample-project"}` |
| ↳ `para` | Only sources in this PARA group (project, area, resource, archive) | `{"para": "archive", "repo": "sample-project"}` |
| ↳ `tag` | Only sources with this one tag | `{"tag": "contract"}` |
| ↳ `task_id` | Only sources of this task | `{"task_id": 7}` |
| `get_source` | Read one source with its summary and chunks. Pass chunk to read a single chunk or budget (tokens) to keep the answer small | `{"id": 7, "chunk": 2, "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "chunk": 2, "repo": "sample-project"}` |
| ↳ `id` | Source number (required) | `{"id": 7, "chunk": 2, "repo": "sample-project"}` |
| ↳ `chunk` | Read only this chunk (1-based) | `{"id": 7, "chunk": 2, "repo": "sample-project"}` |
| ↳ `budget` | Approximate token limit for the answer | `{"id": 7, "budget": 500}` |
| `search_sources` | Search the repository's sources (ranked, with snippets); archived sources rank lower | `{"query": "renewal", "repo": "sample-project"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"query": "renewal", "repo": "sample-project"}` |
| ↳ `query` | Search terms (required) | `{"query": "renewal", "repo": "sample-project"}` |
| ↳ `para` | Only sources in this PARA group (project, area, resource, archive) | `{"query": "renewal", "para": "area"}` |
| ↳ `limit` | Show at most this many sources (default 20) | `{"query": "renewal", "limit": 5}` |
| `update_source` | Reorganize a source: change its PARA group, title, summary, tags or task. The text and the original stay as they are | `{"id": 7, "para": "archive", "add_tags": ["done"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `repo` | Repository: identity such as github.com/owner/name, its last part, or a checkout folder. Optional when the server runs inside the repository. Task tools started inside an added checkout accept only that repository | `{"id": 7, "repo": "sample-project", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `id` | Source number (required) | `{"id": 7, "para": "archive", "add_tags": ["done"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `title` | New title | `{"id": 7, "title": "Supplier contract 2026 (signed)", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `para` | New PARA group (project, area, resource, archive) | `{"id": 7, "para": "archive", "add_tags": ["done"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `summary` | New summary | `{"id": 7, "summary": "Renewal due in March", "by": "anthropic -> sonnet 5.6"}` |
| ↳ `add_tags` | Tags to add | `{"id": 7, "para": "archive", "add_tags": ["done"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `remove_tags` | Tags to remove | `{"id": 7, "remove_tags": ["draft"], "by": "anthropic -> sonnet 5.6"}` |
| ↳ `task_id` | Task this source belongs to; 0 clears the link | `{"id": 7, "task_id": 0, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `allow_sensitive` | Set only after the user agreed to keep a title or summary that looks like secrets or personal data | `{"id": 7, "summary": "Contact: the supplier", "allow_sensitive": true, "by": "anthropic -> sonnet 5.6"}` |
| ↳ `by` | Author signature; for AI agents use '<provider> -> <model>' when known (e.g. 'anthropic -> sonnet 5.6') (required) | `{"id": 7, "para": "archive", "by": "anthropic -> sonnet 5.6"}` |

<!-- sb:end -->
