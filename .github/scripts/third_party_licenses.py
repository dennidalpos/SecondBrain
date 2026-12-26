"""Write the license texts of what is linked into `sb` for one target.

Usage: python third_party_licenses.py <target triple> <output file>
Reads `cargo metadata` for cli/Cargo.toml, follows the normal (non-dev,
non-build) dependencies from the root package, and copies each crate's
LICENSE, COPYING, UNLICENSE and NOTICE files, the file named by its
`license-file` field and the files in a REUSE `LICENSES/` folder into one
text file. The Rust standard library comes from the copyright file that the
toolchain ships, and musl, for a musl target, from `musl-COPYRIGHT` beside
this script (the COPYRIGHT file of musl 1.2.5, the version Rust links).
Fails when one of these is missing or empty, so that no archive goes out
without them.
"""

import html.parser
import json
import pathlib
import subprocess
import sys

NAMES = ("LICENSE", "LICENCE", "COPYING", "UNLICENSE", "NOTICE")


class Text(html.parser.HTMLParser):
    """The text of the toolchain's copyright page. A license text that is there
    many times, such as Apache-2.0, is written once and named after that."""

    def __init__(self):
        super().__init__()
        self.lines, self.pre, self.seen = [], None, {}

    def handle_starttag(self, tag, attrs):
        if tag == "pre":
            self.pre = ""

    def handle_endtag(self, tag):
        if tag != "pre" or self.pre is None:
            return
        text = self.pre.strip()
        first = self.seen.get(text)
        if first is None:
            self.seen[text] = f"text {len(self.seen) + 1}"
            self.lines += [f"[{self.seen[text]}]", text]
        else:
            self.lines.append(f"[same as {first}]")
        self.pre = None

    def handle_data(self, data):
        if self.pre is not None:
            self.pre += data
        elif data.strip():
            self.lines.append(" ".join(data.split()))


def standard_library() -> str:
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    page = pathlib.Path(sysroot, "share", "doc", "rust", "COPYRIGHT-library.html")
    parser = Text()
    parser.feed(page.read_text(encoding="utf-8"))
    parser.close()
    if not parser.seen:
        raise SystemExit(f"no license text found in {page}")
    return "\n".join(parser.lines)


def main() -> int:
    target, out = sys.argv[1], pathlib.Path(sys.argv[2])
    meta = json.loads(
        subprocess.check_output(
            [
                "cargo", "metadata", "--locked", "--format-version", "1",
                "--filter-platform", target, "--manifest-path", "cli/Cargo.toml",
            ]
        )
    )
    packages = {p["id"]: p for p in meta["packages"]}
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    seen, stack = set(), [meta["resolve"]["root"]]
    while stack:
        for dep in nodes[stack.pop()]["deps"]:
            normal = any(k["kind"] is None for k in dep["dep_kinds"])
            if normal and dep["pkg"] not in seen:
                seen.add(dep["pkg"])
                stack.append(dep["pkg"])

    parts = [
        "Third-party licenses for sb (" + target + ")\n",
        "sb itself is MIT licensed (see LICENSE). It is built from the crates below;\n"
        "proc-macro crates run at compile time and are not linked into the binary.\n"
        "The notices of the Rust standard library follow them"
        + (", and those of musl, the C library.\n" if "musl" in target else ".\n"),
    ]
    missing = []
    for pkg in sorted((packages[i] for i in seen), key=lambda p: (p["name"], p["version"])):
        folder = pathlib.Path(pkg["manifest_path"]).parent
        root = folder.resolve()
        candidates = [f for f in folder.iterdir() if f.name.upper().startswith(NAMES)]
        if pkg.get("license_file"):
            candidates.append(folder / pkg["license_file"])
        reuse = folder / "LICENSES"
        if reuse.is_dir():
            candidates.extend(reuse.iterdir())
        # Only files inside the crate: a link pointing elsewhere is not part of it.
        found = {
            f.resolve() for f in candidates
            if f.is_file() and f.resolve().is_relative_to(root)
        }
        files = sorted(found, key=lambda f: f.relative_to(root).as_posix())
        parts.append("=" * 72)
        parts.append(f"{pkg['name']} {pkg['version']}  ({pkg.get('license') or 'no SPDX expression'})")
        if pkg.get("repository"):
            parts.append(pkg["repository"])
        if not files:
            missing.append(pkg["name"])
            parts.append("(no license file in the published crate; see the SPDX expression above)")
        for f in files:
            parts.append("-" * 72 + "\n" + f.relative_to(root).as_posix() + "\n")
            parts.append(f.read_text(encoding="utf-8", errors="replace").rstrip() + "\n")
    libraries = [("The Rust standard library", standard_library())]
    if "musl" in target:
        notice = pathlib.Path(__file__).with_name("musl-COPYRIGHT")
        text = notice.read_text(encoding="utf-8")
        if not text.strip():
            raise SystemExit(f"no license text found in {notice}")
        libraries.append(("musl", text))
    for name, text in libraries:
        parts += ["=" * 72, name, "-" * 72, text.rstrip() + "\n"]
    out.write_text("\n".join(parts) + "\n", encoding="utf-8", newline="\n")
    print(f"{len(seen)} crates, {len(missing)} without a license file: {', '.join(missing) or '-'}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
