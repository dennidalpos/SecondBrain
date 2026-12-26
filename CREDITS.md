# Credits and third-party attributions

SecondBrain is distributed under the [MIT](LICENSE) license. These are its direct dependencies and the formats it uses.

## Rust crates

`sb` is built from source with Cargo; the versions are pinned in [cli/Cargo.lock](cli/Cargo.lock).

| Crate | License (SPDX) | Role |
| --- | --- | --- |
| [anyhow](https://github.com/dtolnay/anyhow) | MIT OR Apache-2.0 | Error handling |
| [clap](https://github.com/clap-rs/clap) (derive) | MIT OR Apache-2.0 | Command-line parsing |
| [clap_complete](https://github.com/clap-rs/clap) | MIT OR Apache-2.0 | Shell completion scripts (`sb completions`) |
| [jsonc-parser](https://github.com/dprint/jsonc-parser) | MIT | Editing JSON client configurations in place |
| [regex](https://github.com/rust-lang/regex) | MIT OR Apache-2.0 | Publication check rules |
| [rusqlite](https://github.com/rusqlite/rusqlite) (`bundled`) | MIT | SQLite FTS5 search index (SQLite itself is public domain) |
| [serde](https://github.com/serde-rs/serde) | MIT OR Apache-2.0 | Serialization |
| [serde_json](https://github.com/serde-rs/json) (`preserve_order`) | MIT OR Apache-2.0 | JSON for MCP and client configuration files |
| [sha2](https://github.com/RustCrypto/hashes) | MIT OR Apache-2.0 | SHA-256 hashes of stored sources and skills |
| [toml_edit](https://github.com/toml-rs/toml) | MIT OR Apache-2.0 | Editing TOML client configurations in place |

The lockfile records the exact versions for all direct and transitive dependencies. Release archives include the applicable upstream notices in `THIRD-PARTY-LICENSES.txt`, with those of the [Rust standard library](https://github.com/rust-lang/rust) (MIT OR Apache-2.0) and, on Linux, of [musl](https://musl.libc.org/) (MIT), which are linked into `sb`.

## Tools and formats

- [Git](https://git-scm.com/) (GPL-2.0): invoked as an external command, neither embedded nor redistributed.
- [AGENTS.md](https://agents.md): the open format for coding-agent instructions; [Claude Code memory](https://code.claude.com/docs/en/memory) for the `@AGENTS.md` import in `CLAUDE.md`.
- [Model Context Protocol](https://modelcontextprotocol.io/): the stdio transport and tool interface served by `sb mcp`.
- The name echoes Tiago Forte's *Building a Second Brain* (2022); SecondBrain does not implement its method.

## Referenced projects

- [ECC (Everything Claude Code)](https://github.com/affaan-m/ECC) by Affaan Mustafa, MIT: the bundled skill `ecc` links to it and describes when to use it. No ECC code or text is copied or redistributed, and SecondBrain is not affiliated with the project.
- [billion-context](https://github.com/ranxianglei/billion-context) by ranxianglei, MIT plus an attribution term for products that use it: the bundled skill `billion-context` links to it and describes when to use it. Nothing is copied or redistributed, and SecondBrain is not affiliated with the project.
- [Anthropic skills](https://github.com/anthropics/skills) by Anthropic, Apache-2.0: the bundled skill `official-skills` links to them and describes when to use them. Nothing is copied or redistributed.
- [Superpowers](https://github.com/obra/superpowers) by Jesse Vincent, MIT, [Vercel agent skills](https://github.com/vercel-labs/agent-skills) by Vercel, MIT as stated in its README, [Cursor plugins](https://github.com/cursor/plugins) by Cursor, MIT for the `cursor-team-kit` plugin, and [No Slop UI](https://github.com/LeoStehlik/no-slop-ui) by Leo Stehlik, MIT: the bundled skill `community-skills` links to them and describes when to use them. Nothing is copied or redistributed, and SecondBrain is not affiliated with these projects.
- [MarkItDown](https://github.com/microsoft/markitdown) by Microsoft, MIT, and [Docling](https://github.com/docling-project/docling), MIT: the bundled skill `file-to-markdown` describes when and how to run them. Neither is bundled, copied or redistributed, and SecondBrain is not affiliated with either project.

## Trademarks

Claude, Codex, Gemini, Cursor, Visual Studio Code, Windsurf and the other names mentioned belong to their owners. SecondBrain is not affiliated with them.
