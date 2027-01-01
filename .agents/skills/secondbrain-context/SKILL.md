---
name: secondbrain-context
description: Loads the project context from SecondBrain before work. Use at the start of a session in a repository managed by SecondBrain.
---

# Load the project context

1. Run `sb context` in the repository (or call the MCP tool `get_context`). It prints the current state, recent decisions and open tasks. Run `sb start` to check checkouts and managed files.
2. Read the repository instructions (AGENTS.md) and follow their checks.
3. Before adding or updating a dependency, framework or runtime, check that it is still maintained and prefer an active LTS release over an end-of-life or unmaintained one. When the checkout already relies on an obsolete library, runtime or framework, propose a modern, supported alternative with its trade-offs, even when the request did not ask for it; let the owner decide before changing the stack, and store it with `sb finding add` when it does not block the current task.
4. Track work with `sb task add`, `sb task ready`, `sb task set <id> --status doing` and `sb task done <id>`; record durable decisions with `sb decide "..."`. A problem nobody asked to solve is not a task: store it with `sb finding add` and go on.
5. A task that lacks inputs, scope or decisions: interview the owner (`sb prepare`, `sb task prepare`); if nobody can answer, mark it `--needs-user true` and do not guess.
6. When the state changes, replace it with `sb context --set` (reads standard input). Sign every SecondBrain write with `--by` (CLI) or required `by`/`author` (MCP) using `<provider> -> <model>` when known (for example `anthropic -> sonnet 5.6`). Never copy dossier content into the repository.
7. Ask before any commit, push or publication; run `sb check` before a push (exit 2 means findings).
