//! Disk cache for images and files: `~/Library/Caches/dev.rustymatter.app/{server}/{kind}/{id}`,
//! LRU-pruned to `MAX_BYTES` (by modification time; reads touch nothing, writes are recent).

use std::path::{Path, PathBuf};

pub const MAX_BYTES: u64 = 500 * 1024 * 1024;

/// Linux: `$XDG_CACHE_HOME` (`~/.cache`), Windows: `%LOCALAPPDATA%`.
pub fn cache_root(dev: bool) -> PathBuf {
    let base = dirs::cache_dir().unwrap_or_else(std::env::temp_dir);
    base.join(if dev { "dev.rustymatter.app-dev" } else { "dev.rustymatter.app" })
}

/// Stable 64-bit FNV-1a, for file names derived from URLs.
pub fn fnv64(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// Keeps a file name safe (ids are alphanumeric already; this guards against odd input).
pub fn safe_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect()
}

/// Deletes the oldest files until the cache is below `max_bytes`. Run in the background.
pub fn prune(root: &Path, max_bytes: u64) {
    let mut files = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let Ok(md) = e.metadata() else { continue };
            if md.is_dir() {
                stack.push(e.path());
            } else {
                let t = md.modified().unwrap_or(std::time::UNIX_EPOCH);
                files.push((t, md.len(), e.path()));
            }
        }
    }
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    if total <= max_bytes {
        return;
    }
    files.sort_by_key(|f| f.0);
    for (_, len, path) in files {
        if total <= max_bytes * 9 / 10 {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total = total.saturating_sub(len);
        }
    }
}

/// Creates `dir` (and missing parents) readable by this user only (`0700` on Unix).
pub fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

/// Makes an existing directory private (`0700` on Unix): caches made by older builds were
/// world-readable. Best effort.
pub fn make_private(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        if std::fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir()) {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    }
    #[cfg(not(unix))]
    let _ = dir;
}

/// Writes atomically (temp file + rename). The file is `0600` from the start and new
/// directories are `0700`: the cache holds decrypted attachments.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    if let Some(dir) = path.parent() {
        create_private_dir(dir)?;
    }
    let tmp = path.with_extension(format!("part{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let written = options.open(&tmp).and_then(|mut f| f.write_all(bytes));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    std::fs::rename(&tmp, path)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    #[test]
    fn cached_files_are_private() {
        let root = std::env::temp_dir().join(format!("rm-cache-perm-{}", std::process::id()));
        let file = root.join("srv").join("e2ee").join("file1");
        write_atomic(&file, b"decrypted").unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
        // Overwriting keeps it private.
        write_atomic(&file, b"again").unwrap();
        assert_eq!(mode(&file), 0o600);
        assert_eq!(std::fs::read(&file).unwrap(), b"again");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
