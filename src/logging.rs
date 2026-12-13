//! Log only diagnostics. Window captions and injected shortcuts stay private.
use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{Mutex, OnceLock},
    time::SystemTime,
};
static LOG: OnceLock<Mutex<PathBuf>> = OnceLock::new();
pub fn init() {
    if let Some(base) = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
    {
        let dir = base.join("logimap");
        if fs::create_dir_all(&dir).is_ok() {
            let _ = LOG.set(Mutex::new(dir.join("logimap.log")));
        }
    }
}
pub fn write(message: std::fmt::Arguments<'_>) -> io::Result<()> {
    eprintln!("{message}");
    let Some(path) = LOG.get().and_then(|lock| lock.lock().ok()) else {
        return Ok(());
    };
    if fs::symlink_metadata(&*path).is_ok_and(|meta| meta.len() >= 1048576) {
        for i in (1..=3).rev() {
            let source = if i == 1 {
                path.clone()
            } else {
                path.with_extension(format!("log.{}", i - 1))
            };
            if source.try_exists()? {
                fs::rename(source, path.with_extension(format!("log.{i}")))?;
            }
        }
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(&*path)?;
    if file.metadata()?.is_file() {
        writeln!(
            file,
            "{} {message}",
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
        )?;
    }
    Ok(())
}
