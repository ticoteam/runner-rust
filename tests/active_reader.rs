//! Interoperability with the pinned release observer on synthetic state only.
use anyhow::{Context, Result, ensure};
use std::{env, path::PathBuf, process::Command};

#[test]
fn pinned_in_flight_tracks_claims_loss_and_restart() -> Result<()> {
    let root = tempfile::tempdir()?;
    let reference = PathBuf::from(env::var_os("REFERENCE").context("missing pinned reference")?);
    let source = reference
        .join("runner_support/release_update.py")
        .canonicalize()?;
    let status = Command::new("python3")
        .args(["-I", "-B", "-S", "-c", include_str!("active_reader.py")])
        .arg(source)
        .arg(env!("CARGO_BIN_EXE_tico-runner"))
        .current_dir(root.path())
        .env_clear()
        .env("TZ", "UTC")
        .env("TMPDIR", env::temp_dir())
        .status()?;
    ensure!(status.success(), "pinned reader integration failed");
    Ok(())
}
