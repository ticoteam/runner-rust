use super::{State, envelope, lock};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant},
};

const LIMIT: u64 = 10 * 1024 * 1024;
const INTERVAL: Duration = Duration::from_secs(60);

pub(super) fn run(directory: PathBuf, rx: Receiver<Value>, state: Arc<State>) {
    let mut next = Instant::now() + INTERVAL;
    loop {
        let remaining = next.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(record) => {
                if append(&directory, &record, LIMIT).is_err() {
                    state.dropped.fetch_add(1, Ordering::Relaxed);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        if Instant::now() >= next {
            let sample = process(&state);
            if append(&directory, &sample, LIMIT).is_err() {
                // Retry the cumulative drop count at the next sample.
                let missed = sample["dropped"].as_u64().unwrap_or_default();
                state
                    .dropped
                    .fetch_add(missed.saturating_add(1), Ordering::Relaxed);
            }
            next = Instant::now() + INTERVAL;
        }
    }
}

// Reject links and special files before opening or moving any generation.
fn regular(path: &Path) -> io::Result<Option<u64>> {
    let meta = match path.symlink_metadata() {
        Ok(meta) => meta,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err),
    };
    if !meta.is_file() {
        return Err(io::Error::other("invalid flight file"));
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return Err(io::Error::other("shared flight file"));
    }
    Ok(Some(meta.len()))
}

fn append(dir: &Path, record: &Value, limit: u64) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(record)?;
    bytes.push(b'\n');
    let size = bytes.len() as u64;
    if size > limit || !dir.symlink_metadata()?.is_dir() {
        return Err(io::Error::other("invalid flight destination or size"));
    }
    let path = dir.join("flight.ndjson");
    if regular(&path)?.unwrap_or_default() > limit - size {
        let copies = [
            path.clone(),
            dir.join("flight.ndjson.1"),
            dir.join("flight.ndjson.2"),
            dir.join("flight.ndjson.3"),
            dir.join("flight.ndjson.4"),
        ];
        for name in copies.iter().skip(1) {
            regular(name)?;
        }
        for pair in copies.windows(2).rev() {
            if pair[0].try_exists()? {
                fs::rename(&pair[0], &pair[1])?;
            } else if pair[1].try_exists()? {
                fs::remove_file(&pair[1])?;
            }
        }
    }
    // Reopen on each append so a failed write or a previous process's
    // leftover file needs no separate recovery path.
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > limit - size {
        return Err(io::Error::other("flight file changed"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.nlink() != 1 {
            return Err(io::Error::other("shared flight file"));
        }
        if metadata.mode() & 0o077 != 0 {
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
    }
    file.write_all(&bytes)
}

fn process(state: &State) -> Value {
    let mut fields = json!({
        "turns":lock(&state.book).turns.len(),
        "dropped":state.dropped.swap(0,Ordering::Relaxed)
    });
    #[cfg(unix)]
    {
        if let Some((user, system)) = usage(libc::RUSAGE_SELF) {
            fields["cpu_user_ms"] = json!(user);
            fields["cpu_system_ms"] = json!(system);
        }
        if let Some((user, system)) = usage(libc::RUSAGE_CHILDREN) {
            fields["children_cpu_ms"] = json!(user.saturating_add(system));
        }
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if let Some(bytes) = resident() {
        fields["rss_bytes"] = json!(bytes);
    }
    envelope("runner.process", fields).expect("known sample schema")
}

#[cfg(unix)]
fn usage(who: libc::c_int) -> Option<(u64, u64)> {
    let mut out = std::mem::MaybeUninit::<libc::rusage>::uninit();
    // SAFETY: the OS initializes the pointed-to rusage on success.
    let usage = unsafe {
        if libc::getrusage(who, out.as_mut_ptr()) != 0 {
            return None;
        }
        out.assume_init()
    };
    let millis = |time: libc::timeval| (time.tv_sec as u64) * 1000 + (time.tv_usec as u64) / 1000;
    Some((millis(usage.ru_utime), millis(usage.ru_stime)))
}

#[cfg(target_os = "linux")]
fn resident() -> Option<u64> {
    let status = fs::read_to_string("/proc/self/status").ok()?;
    let row = status
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?;
    row.split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

#[cfg(target_os = "macos")]
fn resident() -> Option<u64> {
    let mut out = std::mem::MaybeUninit::<libc::proc_taskinfo>::uninit();
    let len = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: the buffer has exactly len bytes and is read only on full success.
    unsafe {
        let size = libc::proc_pidinfo(
            std::process::id() as libc::c_int,
            libc::PROC_PIDTASKINFO,
            0,
            out.as_mut_ptr().cast(),
            len,
        );
        if size != len {
            return None;
        }
        Some(out.assume_init().pti_resident_size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollover_and_recovery_keep_the_latest_five_generations() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("flight.ndjson");
        fs::write(&path, b"existing\n")?;
        let blocked = dir.path().join("flight.ndjson.1");
        fs::create_dir(&blocked)?;
        assert!(append(dir.path(), &json!({"n":0}), 8).is_err());
        assert_eq!(fs::read(&path)?, b"existing\n");
        fs::remove_dir(&blocked)?;
        for i in 0..9 {
            append(dir.path(), &json!({"n":i}), 8)?;
        }
        assert_eq!(fs::read_dir(dir.path())?.count(), 5);
        assert_eq!(fs::read_to_string(&path)?, "{\"n\":8}\n");
        for i in 1..=4 {
            let name = dir.path().join(format!("flight.ndjson.{i}"));
            assert_eq!(fs::read_to_string(name)?, format!("{{\"n\":{}}}\n", 8 - i));
        }
        Ok(())
    }

    #[test]
    fn process_counts_are_interval_values() {
        let state = State::default();
        state.dropped.store(3, Ordering::Relaxed);
        let row = process(&state);
        assert_eq!(row["dropped"], 3);
        assert_eq!(row["turns"], 0);
        #[cfg(unix)]
        for key in ["cpu_user_ms", "cpu_system_ms", "children_cpu_ms"] {
            assert!(row[key].is_u64());
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        assert!(row["rss_bytes"].as_u64().is_some_and(|bytes| bytes > 0));
        assert_eq!(process(&state)["dropped"], 0);
    }
}
