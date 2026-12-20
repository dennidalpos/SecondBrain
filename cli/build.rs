use std::env;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

// The same source identity the trusted updater checks a checkout against.
include!("src/source_id.rs");

fn main() -> Result<(), Box<dyn std::error::Error>> {
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    // The bundled skills are compiled in with include_str! (see src/skills.rs), so they are part
    // of the source identity too.
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=../.claude/skills");
    for path in ["build.rs", "Cargo.toml", "Cargo.lock"] {
        println!("cargo:rerun-if-changed={path}");
    }
    let source = source_id(Path::new("."))?;
    let stamp = match env::var("SOURCE_DATE_EPOCH") {
        Ok(value) => value
            .parse::<u128>()?
            .checked_mul(1_000_000_000)
            .ok_or("SOURCE_DATE_EPOCH is too large")?,
        Err(env::VarError::NotPresent) => SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos(),
        Err(error) => return Err(error.into()),
    };
    // The profile follows END_SB_BUILD so that updaters up to 2.0.8 still read the marker.
    println!(
        "cargo:rustc-env=SB_BUILD_MARKER=SB_BUILD_V1|{}|{stamp}|{source}|END_SB_BUILD|{}|",
        env::var("CARGO_PKG_VERSION")?,
        env::var("PROFILE")?
    );
    Ok(())
}
