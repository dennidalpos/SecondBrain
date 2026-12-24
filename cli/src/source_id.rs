// The source identity of a build: one hash over the files a build is made from. build.rs
// includes this file to stamp the build marker, and the trusted updater uses it to tell
// whether a build in a checkout was made from the source that checkout holds now.

/// The files a build is made from, relative to `cli`: `build.rs`, `Cargo.toml`, `Cargo.lock`,
/// every file under `src/` and every file of the bundled skills in `../.claude/skills/`
/// (compiled in with `include_str!`), in path order.
pub fn source_files(cli: &std::path::Path) -> std::io::Result<Vec<std::path::PathBuf>> {
    use std::path::{Path, PathBuf};

    fn walk(base: &Path, dir: &Path, files: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(base.join(dir))? {
            let entry = entry?;
            let kind = entry.file_type()?;
            let path = dir.join(entry.file_name());
            if kind.is_dir() {
                walk(base, &path, files)?;
            } else if kind.is_file() {
                files.push(path);
            }
        }
        Ok(())
    }

    let mut files: Vec<PathBuf> = vec!["build.rs".into(), "Cargo.toml".into(), "Cargo.lock".into()];
    walk(cli, Path::new("src"), &mut files)?;
    walk(cli, Path::new("../.claude/skills"), &mut files)?;
    // Sorting by path components keeps the order the same on every platform.
    files.sort();
    Ok(files)
}

/// FNV-1a over the [`source_files`], each preceded by its length. It is a source identity hint,
/// independent of the compiler and build profile, not a security digest.
pub fn source_id(cli: &std::path::Path) -> std::io::Result<String> {
    let mut hash = 0xcbf29ce484222325_u64;
    for path in source_files(cli)? {
        let content = std::fs::read(cli.join(&path))?;
        for byte in (content.len() as u64)
            .to_le_bytes()
            .into_iter()
            .chain(content)
        {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    Ok(format!("{hash:016x}"))
}
