//! Helpers around `gio::FileInfo`, the item type of every folder model.

use gtk::prelude::*;
use gtk::{gio, glib};

/// Attributes loaded for each file of a folder (one `stat`-like query per file).
pub const ATTRIBUTES: &str = "standard::name,standard::display-name,standard::type,\
standard::size,standard::icon,standard::content-type,standard::is-hidden,standard::is-backup,\
standard::is-symlink,standard::target-uri,time::modified,access::can-rename,access::can-trash,\
access::can-delete,trash::orig-path,trash::deletion-date";

/// The file an info belongs to (set by `gtk::DirectoryList` and by the search).
pub fn file(info: &gio::FileInfo) -> Option<gio::File> {
    info.attribute_object("standard::file")
        .and_downcast::<gio::File>()
}

/// Folders and things that behave like one (mounts, network shares, shortcuts).
pub fn is_folder(info: &gio::FileInfo) -> bool {
    matches!(
        info.file_type(),
        gio::FileType::Directory | gio::FileType::Mountable | gio::FileType::Shortcut
    )
}

/// Where a click on the item leads: the target of shortcuts and mountables
/// (trash, network, recent), the file itself otherwise.
pub fn target(info: &gio::FileInfo) -> Option<gio::File> {
    if matches!(
        info.file_type(),
        gio::FileType::Mountable | gio::FileType::Shortcut
    ) {
        if let Some(uri) = info.attribute_string("standard::target-uri") {
            return Some(gio::File::for_uri(&uri));
        }
    }
    file(info)
}

pub fn name(info: &gio::FileInfo) -> String {
    info.display_name().to_string()
}

pub fn is_hidden(info: &gio::FileInfo) -> bool {
    info.is_hidden() || info.is_backup() || info.name().to_string_lossy().starts_with('.')
}

pub fn size_text(info: &gio::FileInfo) -> String {
    if is_folder(info) {
        String::new()
    } else {
        glib::format_size(info.size().max(0) as u64).to_string()
    }
}

pub fn content_type(info: &gio::FileInfo) -> String {
    info.content_type().map(|t| t.to_string()).unwrap_or_default()
}

pub fn type_text(info: &gio::FileInfo) -> String {
    if info.file_type() == gio::FileType::Directory {
        return "Ordner".into();
    }
    info.content_type()
        .map(|t| gio::content_type_get_description(&t).to_string())
        .unwrap_or_default()
}

pub fn modified(info: &gio::FileInfo) -> Option<glib::DateTime> {
    info.modification_date_time()
}

/// "Heute, 14:03", "Gestern, 09:12" or "03.11.2026, 18:40".
pub fn date_text(date: Option<glib::DateTime>) -> String {
    let Some(date) = date.and_then(|d| d.to_local().ok()) else {
        return String::new();
    };
    let Ok(now) = glib::DateTime::now_local() else {
        return String::new();
    };
    let day = |d: &glib::DateTime| (d.year(), d.day_of_year());
    let format = if day(&date) == day(&now) {
        "Heute, %H:%M"
    } else if now.add_days(-1).is_ok_and(|y| day(&y) == day(&date)) {
        "Gestern, %H:%M"
    } else {
        "%d.%m.%Y, %H:%M"
    };
    date.format(format).map(|s| s.to_string()).unwrap_or_default()
}

pub fn icon(info: &gio::FileInfo) -> gio::Icon {
    info.icon()
        .unwrap_or_else(|| gio::ThemedIcon::new("text-x-generic").upcast())
}

/// Archives `bsdtar` can unpack.
pub fn is_archive(info: &gio::FileInfo) -> bool {
    const TYPES: [&str; 12] = [
        "application/zip",
        "application/x-tar",
        "application/x-compressed-tar",
        "application/x-bzip-compressed-tar",
        "application/x-xz-compressed-tar",
        "application/x-zstd-compressed-tar",
        "application/x-7z-compressed",
        "application/vnd.rar",
        "application/x-rar",
        "application/x-cpio",
        "application/x-iso9660-image",
        "application/x-lzma-compressed-tar",
    ];
    let content = content_type(info);
    TYPES.iter().any(|t| gio::content_type_is_a(&content, t))
}

/// "~/Bilder/Urlaub" for local paths below home, the readable URI otherwise.
pub fn location_text(file: &gio::File) -> String {
    match file.path() {
        Some(path) => {
            let home = glib::home_dir();
            match path.strip_prefix(&home) {
                Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => path.display().to_string(),
            }
        }
        None => file.parse_name().to_string(),
    }
}

/// A name in `dir` that does not exist yet: "Bild.png", "Bild (2).png", ...
pub fn free_name(dir: &gio::File, name: &str) -> String {
    if !dir.child(name).query_exists(gio::Cancellable::NONE) {
        return name.to_owned();
    }
    // Keep ".tar.gz" and similar double extensions together.
    let split = name
        .find(".tar.")
        .or_else(|| name.rfind('.').filter(|&i| i > 0))
        .unwrap_or(name.len());
    let (stem, ext) = name.split_at(split);
    (2..)
        .map(|n| format!("{stem} ({n}){ext}"))
        .find(|candidate| !dir.child(candidate).query_exists(gio::Cancellable::NONE))
        .unwrap_or_else(|| name.to_owned())
}

/// A valid single file name (no path separators, not "." or "..").
pub fn valid_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}
