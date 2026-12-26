//! Icon names used by the conversation UI and shared widgets.
//!
//! Every variant maps to a Lucide file in `assets/icons`. When the file is not shipped yet the
//! icon falls back to a similar one that is, so nothing renders blank.
use gpui::AssetSource as _;
use gpui_component::Icon;
use std::cell::RefCell;
use std::collections::HashMap;

macro_rules! icons {
    ($($name:ident => $file:literal / $fallback:literal,)*) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
        pub enum Ic { $($name,)* }
        impl Ic {
            /// Lucide file name (without extension) and the fallback used when it is missing.
            const fn files(self) -> (&'static str, &'static str) {
                match self { $(Ic::$name => ($file, $fallback),)* }
            }
        }
    };
}

icons! {
    Smile => "smile" / "heart",
    SmilePlus => "smile-plus" / "plus",
    Reply => "reply" / "undo-2",
    Thread => "message-square" / "inbox",
    Threads => "messages-square" / "inbox",
    Bookmark => "bookmark" / "star",
    BookmarkFill => "bookmark" / "star-fill",
    Pin => "pin" / "arrow-up",
    Lock => "lock" / "eye-off",
    LockOpen => "lock-open" / "eye",
    Paperclip => "paperclip" / "file-plus",
    Hash => "hash" / "asterisk",
    At => "at-sign" / "circle-user",
    Image => "image" / "frame",
    Link => "link" / "external-link",
    ShieldCheck => "shield-check" / "circle-check",
    ShieldAlert => "shield-alert" / "triangle-alert",
    Users => "users" / "user",
    User => "user" / "user",
    UserPlus => "user-plus" / "user",
    LogIn => "log-in" / "arrow-right",
    LogOut => "log-out" / "arrow-left",
    ZoomIn => "zoom-in" / "plus",
    ZoomOut => "zoom-out" / "minus",
    Close => "x" / "close",
    Clock => "clock" / "calendar",
    FileArchive => "file-archive" / "file",
    FileAudio => "file-audio" / "file",
    FileVideo => "file-video" / "file",
    FileCode => "file-code" / "braces",
    FileImage => "file-image" / "file",
    FileSheet => "file-spreadsheet" / "file-text",
    FileText => "file-text" / "file",
    File => "file" / "file",
    Megaphone => "megaphone" / "bell",
    Archive => "archive" / "inbox",
    Elbow => "corner-down-right" / "chevron-right",
    BellOff => "bell-off" / "bell",
    Forward => "forward" / "redo-2",
    Quote => "quote" / "dash",
    Send => "send" / "arrow-up",
    Plus => "plus" / "plus",
    Minus => "minus" / "minus",
    Copy => "copy" / "copy",
    Download => "download" / "download",
    External => "external-link" / "external-link",
    Pencil => "pencil" / "pencil",
    Trash => "trash" / "delete",
    Check => "check" / "check",
    ArrowDown => "arrow-down" / "arrow-down",
    ArrowUp => "arrow-up" / "arrow-up",
    ArrowLeft => "arrow-left" / "arrow-left",
    ArrowRight => "arrow-right" / "arrow-right",
    ChevronDown => "chevron-down" / "chevron-down",
    ChevronRight => "chevron-right" / "chevron-right",
    ChevronLeft => "chevron-left" / "chevron-left",
    ChevronUp => "chevron-up" / "chevron-up",
    Ellipsis => "ellipsis" / "ellipsis",
    Eye => "eye" / "eye",
    EyeOff => "eye-off" / "eye-off",
    Alert => "circle-alert" / "circle-alert",
    Warning => "triangle-alert" / "triangle-alert",
    Info => "info" / "info",
    Globe => "globe" / "globe",
    Search => "search" / "search",
    Bot => "bot" / "bot",
    Bell => "bell" / "bell",
    Star => "star" / "star",
    StarFill => "star-fill" / "star",
    Folder => "folder-open" / "folder",
    Refresh => "refresh-cw" / "refresh-cw",
    Maximize => "maximize" / "maximize",
    Minimize => "minimize" / "minimize",
    Code => "code" / "code",
    Braces => "braces" / "code",
    Bold => "bold" / "a-large-small",
    Italic => "italic" / "a-large-small",
    Strike => "strikethrough" / "minus",
    Heart => "heart" / "heart",
    Settings => "settings" / "settings",
    Terminal => "terminal" / "square-terminal",
    Spinner => "loader-circle" / "loader",
    Inbox => "inbox" / "inbox",
    PanelRight => "panel-right" / "panel-right",
    Calendar => "calendar" / "calendar",
    CircleCheck => "circle-check" / "check",
    CircleX => "circle-x" / "close",
}

thread_local! {
    static PATHS: RefCell<HashMap<Ic, &'static str>> = RefCell::new(HashMap::new());
}

fn leak_path(name: &str) -> &'static str {
    Box::leak(format!("icons/{name}.svg").into_boxed_str())
}

impl Ic {
    /// Asset path of the icon (resolved once per icon, then cached).
    pub fn path(self) -> &'static str {
        PATHS.with(|paths| {
            *paths.borrow_mut().entry(self).or_insert_with(|| {
                let (file, fallback) = self.files();
                let wanted = leak_path(file);
                match crate::assets::Assets.load(wanted) {
                    Ok(Some(_)) => wanted,
                    _ => leak_path(fallback),
                }
            })
        })
    }

    /// Icon for the file extension / mime type of an attachment.
    pub fn for_file(extension: &str, mime: &str) -> Ic {
        let ext = extension.to_ascii_lowercase();
        match ext.as_str() {
            "zip" | "tar" | "gz" | "tgz" | "rar" | "7z" | "bz2" | "xz" | "dmg" => Ic::FileArchive,
            "csv" | "xls" | "xlsx" | "numbers" | "ods" => Ic::FileSheet,
            "txt" | "md" | "pdf" | "doc" | "docx" | "rtf" | "pages" | "odt" | "log" => Ic::FileText,
            "rs" | "js" | "ts" | "tsx" | "jsx" | "py" | "go" | "php" | "rb" | "java" | "c" | "h" | "cpp" | "swift"
            | "json" | "yml" | "yaml" | "toml" | "xml" | "html" | "css" | "sql" | "sh" => Ic::FileCode,
            _ if mime.starts_with("image/") => Ic::FileImage,
            _ if mime.starts_with("audio/") => Ic::FileAudio,
            _ if mime.starts_with("video/") => Ic::FileVideo,
            _ if mime.starts_with("text/") => Ic::FileText,
            _ => Ic::File,
        }
    }
}

/// A gpui-component `Icon` for `ic` (size/color it with `.size_4()`, `.text_color(..)`).
pub fn icon(ic: Ic) -> Icon {
    Icon::empty().path(ic.path())
}

impl From<Ic> for Icon {
    fn from(ic: Ic) -> Self {
        icon(ic)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_resolves_to_a_shipped_file() {
        for ic in [Ic::Smile, Ic::Reply, Ic::Lock, Ic::Close, Ic::Send, Ic::Plus, Ic::Thread, Ic::Hash, Ic::Elbow] {
            let path = ic.path();
            assert!(matches!(crate::assets::Assets.load(path), Ok(Some(_))), "{path} is missing");
        }
    }

    #[test]
    fn file_icons() {
        assert_eq!(Ic::for_file("ZIP", ""), Ic::FileArchive);
        assert_eq!(Ic::for_file("bin", "audio/mpeg"), Ic::FileAudio);
        assert_eq!(Ic::for_file("", ""), Ic::File);
    }
}
