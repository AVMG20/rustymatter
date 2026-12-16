//! Guards for things that leave the app: links handed to the OS, file names from other people
//! used as paths, and downloaded files opened with the system handler.

use std::path::Path;

use gpui::{App, Window};

/// Whether `url` may be handed to the OS: `http`, `https` and `mailto` only (case-insensitive),
/// with no whitespace or control characters. `file:`, `javascript:`, custom app schemes and
/// anything unparsable are refused: links in messages, embeds, attachments and command
/// answers come from other people and integrations.
pub fn is_safe_external_url(url: &str) -> bool {
    if url.is_empty() || url.len() > 8192 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return false;
    }
    let Some((scheme, rest)) = url.split_once(':') else { return false };
    match scheme.to_ascii_lowercase().as_str() {
        "http" | "https" => rest.strip_prefix("//").is_some_and(|r| !r.is_empty() && !r.starts_with('/')),
        "mailto" => !rest.is_empty(),
        _ => false,
    }
}

/// Opens a web or mail link in the default handler, or tells the user why it didn't.
pub fn open_external(url: &str, cx: &mut App) {
    if is_safe_external_url(url) {
        cx.open_url(url);
    } else {
        log::info!("refused to open a link with an unsupported scheme");
        super::toast_error("This link wasn't opened: only web and email links can be opened from messages.", cx);
    }
}

/// A file name from someone else (attachment, server metadata) made safe to use as one path
/// component on every platform: no separators (`/` `\`), no `:` `*` `?` `"` `<` `>` `|` or
/// control characters, no leading or trailing dots and spaces (so no `.` / `..`), no Windows
/// device names (`CON`, `NUL`, `COM1` …), at most 180 bytes with the extension kept.
pub fn safe_file_name(name: &str) -> String {
    let mut out: String = name
        .chars()
        .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    out = out.trim_matches(|c: char| c == '.' || c.is_whitespace()).to_string();
    if out.is_empty() {
        return "file".into();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        out.insert(0, '_');
    }
    const MAX: usize = 180;
    if out.len() > MAX {
        let ext = out.rsplit_once('.').map(|(_, e)| e).filter(|e| !e.is_empty() && e.len() <= 16).map(|e| format!(".{e}")).unwrap_or_default();
        let mut cut = MAX - ext.len();
        while !out.is_char_boundary(cut) {
            cut -= 1;
        }
        out = format!("{}{ext}", &out[..cut]);
    }
    out
}

/// File types that run code or change the system when opened (scripts, installers, apps,
/// shortcuts to other locations). Opening one asks first.
pub fn is_risky_to_open(path: &Path) -> bool {
    let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(
        ext.as_str(),
        "app" | "command" | "tool" | "sh" | "bash" | "zsh" | "csh" | "ksh" | "fish" | "py" | "pyw" | "pl" | "rb" | "php" | "js" | "jse"
            | "vbs" | "vbe" | "wsf" | "ps1" | "psm1" | "bat" | "cmd" | "com" | "exe" | "msi" | "msix" | "scr" | "pif" | "cpl" | "hta"
            | "jar" | "pkg" | "mpkg" | "dmg" | "terminal" | "workflow" | "action" | "scpt" | "scptd" | "applescript" | "webloc"
            | "inetloc" | "fileloc" | "url" | "lnk" | "desktop" | "appimage" | "deb" | "rpm" | "run" | "bin" | "dylib" | "so"
            | "kext" | "prefpane" | "plugin" | "mobileconfig" | "configprofile" | "shortcut" | "reg" | "inf" | "chm" | "iso" | "img"
    )
}

/// Marks a downloaded file as coming from the internet (`com.apple.quarantine`), so macOS's
/// Gatekeeper checks it on first open like a browser download. Best effort; no-op elsewhere.
pub fn quarantine(path: &Path) {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt as _;
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        // Flags 0081 = downloaded, quarantined; then time, agent name, no event id.
        let value = format!("0081;{secs:08x};Rustymatter;");
        let (Ok(cpath), Ok(name)) = (CString::new(path.as_os_str().as_bytes()), CString::new("com.apple.quarantine")) else { return };
        // SAFETY: valid NUL-terminated strings and a byte buffer of the given length.
        let rc = unsafe { libc::setxattr(cpath.as_ptr(), name.as_ptr(), value.as_ptr().cast(), value.len(), 0, 0) };
        if rc != 0 {
            log::warn!("could not mark a download as quarantined: {}", std::io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = path;
}

/// A directory only this user can use, under the temp directory, for plaintext copies (pasted
/// images, opened attachments): created `0700`, refused when something else (a symlink, another
/// user's directory) sits at that path. Emptied by [`clear_private_temp`].
pub fn private_temp_dir(sub: &str) -> std::io::Result<std::path::PathBuf> {
    let root = std::env::temp_dir().join("rustymatter-private");
    let dir = root.join(safe_file_name(sub));
    for d in [&root, &dir] {
        match std::fs::symlink_metadata(d) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() => {}
            Ok(_) => return Err(std::io::Error::other("unexpected file in the temp directory")),
            Err(_) => {
                std::fs::create_dir(d)?;
            }
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
            let meta = std::fs::symlink_metadata(d)?;
            // SAFETY: getuid has no preconditions.
            #[cfg(target_os = "macos")]
            if meta.uid() != unsafe { libc::getuid() } {
                return Err(std::io::Error::other("temp directory owned by someone else"));
            }
            #[cfg(not(target_os = "macos"))]
            let _ = meta.uid();
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    Ok(dir)
}

/// Writes `bytes` to a new `0600` file (an existing file at `path` is replaced, never followed).
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let _ = std::fs::remove_file(path);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// Deletes the plaintext temp copies (startup and quit).
pub fn clear_private_temp() {
    let root = std::env::temp_dir().join("rustymatter-private");
    if std::fs::symlink_metadata(&root).is_ok_and(|m| m.is_dir() && !m.file_type().is_symlink()) {
        let _ = std::fs::remove_dir_all(&root);
    }
    // Older builds' locations.
    let _ = std::fs::remove_dir_all(std::env::temp_dir().join("rustymatter-pending"));
}

/// Opens a downloaded file with the system handler; asks first for types that can run code.
pub fn open_download(path: &Path, window: &mut Window, cx: &mut App) {
    if !is_risky_to_open(path) {
        cx.open_with_system(path);
        return;
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let open = path.to_path_buf();
    crate::dialogs::confirm(
        format!("Open “{name}”?"),
        format!(
            "Files like this can run programs or change settings on your {}. Only open it if you trust the person who sent it. Choose Cancel to keep it in your Downloads folder.",
            super::DEVICE
        ),
        "Open anyway",
        true,
        move |_, cx| cx.open_with_system(&open),
        window,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_and_mail_links_open() {
        for ok in ["https://example.test/a?b=c#d", "http://example.test", "HTTPS://Example.test/", "mailto:someone@example.test"] {
            assert!(is_safe_external_url(ok), "{ok}");
        }
        for bad in [
            "file:///Applications/Utilities/Terminal.app",
            "FILE:///etc/passwd",
            "javascript:alert(1)",
            "vscode://file/x",
            "x-apple.systempreferences:com.apple.preference",
            "smb://host/share",
            "https:/example.test",
            "https:///example.test",
            "https://exa mple.test",
            "https://example.test/\nfile:///x",
            "mailto:",
            "//example.test",
            "",
            "example.test",
        ] {
            assert!(!is_safe_external_url(bad), "{bad:?}");
        }
    }

    #[test]
    fn file_names_cannot_leave_their_directory() {
        assert_eq!(safe_file_name("report.pdf"), "report.pdf");
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
        assert_eq!(safe_file_name("..\\..\\Startup\\x.bat"), "_.._Startup_x.bat");
        assert_eq!(safe_file_name(".."), "file");
        assert_eq!(safe_file_name("  .hidden  "), "hidden");
        assert_eq!(safe_file_name("a:b*c?d\"e<f>g|h\u{0}i"), "a_b_c_d_e_f_g_h_i");
        assert_eq!(safe_file_name("CON.txt"), "_CON.txt");
        assert_eq!(safe_file_name("com1"), "_com1");
        assert_eq!(safe_file_name("console.txt"), "console.txt");
        let long = format!("{}.png", "x".repeat(400));
        let safe = safe_file_name(&long);
        assert!(safe.len() <= 180 && safe.ends_with(".png"), "{safe}");
        for name in ["../x", "..\\x", "/abs/path", "C:\\Windows\\x", "a/../../b"] {
            let safe = safe_file_name(name);
            assert!(!safe.contains('/') && !safe.contains('\\') && safe != ".." && safe != ".", "{name} -> {safe}");
            assert_eq!(std::path::Path::new(&safe).components().count(), 1, "{name} -> {safe}");
        }
    }

    #[test]
    fn scripts_and_installers_are_risky() {
        for risky in ["x.command", "Q3-report.COMMAND", "setup.pkg", "a.app", "run.sh", "link.webloc", "x.terminal", "w.workflow"] {
            assert!(is_risky_to_open(Path::new(risky)), "{risky}");
        }
        for fine in ["a.pdf", "b.png", "notes.txt", "data.csv", "noext"] {
            assert!(!is_risky_to_open(Path::new(fine)), "{fine}");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn downloads_get_the_quarantine_flag() {
        let dir = std::env::temp_dir().join(format!("rm-quarantine-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("x.command");
        std::fs::write(&file, b"echo hi").unwrap();
        quarantine(&file);
        let out = std::process::Command::new("/usr/bin/xattr").arg("-p").arg("com.apple.quarantine").arg(&file).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(String::from_utf8_lossy(&out.stdout).contains("Rustymatter"), "{out:?}");
    }
}
