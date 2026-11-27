//! Undo of "move to trash" for local files, straight from the trash folders
//! of the freedesktop trash specification: $XDG_DATA_HOME/Trash for the home
//! file system, `<top>/.Trash/<uid>` or `<top>/.Trash-<uid>` on other drives.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gtk::glib;

extern "C" {
    fn getuid() -> u32;
}

fn uid() -> u32 {
    // SAFETY: getuid(2) cannot fail and touches no memory.
    unsafe { getuid() }
}

/// The top directory of the file system that holds `path`.
fn mount_top(path: &Path) -> Option<PathBuf> {
    let device = std::fs::symlink_metadata(path.parent()?).ok()?.dev();
    let mut top = path.parent()?.to_path_buf();
    while let Some(parent) = top.parent() {
        match std::fs::metadata(parent) {
            Ok(meta) if meta.dev() == device => top = parent.to_path_buf(),
            _ => break,
        }
    }
    Some(top)
}

/// Trash folders that may hold `original`, with the base for relative paths.
fn candidates(original: &Path) -> Vec<(PathBuf, Option<PathBuf>)> {
    let mut dirs = vec![(glib::user_data_dir().join("Trash"), None)];
    if let Some(top) = mount_top(original) {
        let uid = uid();
        dirs.push((top.join(".Trash").join(uid.to_string()), Some(top.clone())));
        dirs.push((top.join(format!(".Trash-{uid}")), Some(top)));
    }
    dirs
}

/// (file in the trash, its .trashinfo) of the newest entry for `original`.
fn find(original: &Path) -> Option<(PathBuf, PathBuf)> {
    let mut best: Option<(String, PathBuf, PathBuf)> = None;
    for (dir, base) in candidates(original) {
        let Ok(entries) = std::fs::read_dir(dir.join("info")) else { continue };
        for entry in entries.flatten() {
            let info = entry.path();
            if info.extension().and_then(|e| e.to_str()) != Some("trashinfo") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&info) else { continue };
            let value = |key: &str| {
                text.lines()
                    .find_map(|line| line.strip_prefix(key))
                    .map(str::trim)
                    .map(str::to_owned)
            };
            let Some(path) = value("Path=")
                .and_then(|p| glib::Uri::unescape_string(&p, None::<&str>))
                .map(|p| PathBuf::from(p.as_str()))
            else {
                continue;
            };
            let path = match &base {
                Some(top) if path.is_relative() => top.join(path),
                _ => path,
            };
            if path != original {
                continue;
            }
            let date = value("DeletionDate=").unwrap_or_default();
            let Some(name) = info.file_stem() else { continue };
            let stored = dir.join("files").join(name);
            if best.as_ref().is_none_or(|(old, _, _)| date > *old) {
                best = Some((date, stored, info.clone()));
            }
        }
    }
    best.map(|(_, stored, info)| (stored, info))
}

/// Put `original` back; `None` if it is not in a local trash folder.
pub fn restore(original: &Path) -> Option<std::io::Result<()>> {
    let (stored, info) = find(original)?;
    if std::fs::symlink_metadata(original).is_ok() {
        return Some(Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "an dieser Stelle gibt es schon eine Datei",
        )));
    }
    if let Some(parent) = original.parent() {
        if let Err(err) = std::fs::create_dir_all(parent) {
            return Some(Err(err));
        }
    }
    // Same file system by design of the trash folders, so a rename suffices.
    Some(std::fs::rename(&stored, original).and_then(|()| std::fs::remove_file(&info)))
}
