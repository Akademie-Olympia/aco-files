//! Archives with bsdtar (libarchive): pack as ZIP, TAR.GZ, TAR.XZ, TAR.ZST or 7Z
//! and unpack anything libarchive reads (also RAR, ISO, CAB, …).
//!
//! Safety of unpacking (archives come from anywhere):
//! - bsdtar's defaults without `-P` refuse absolute paths, `..` and writing
//!   through symlinks, so nothing lands outside the target folder;
//! - owners, setuid/setgid bits, ACLs, extended attributes and file flags are
//!   not restored;
//! - the archive is listed first and refused when it would not fit on the disk
//!   (archive bombs);
//! - it unpacks into a hidden folder next to the target and is moved into place
//!   only when complete; a failed or cancelled run leaves nothing behind.
//!
//! A single top-level folder or file comes out directly ("Project.zip" with
//! "Project/" gives "Project", not "Project/Project"); several items go into a
//! folder named after the archive. Packing writes a hidden `.part` file that is
//! renamed when complete, and never replaces an existing archive.
//!
//! These functions block; they run on the worker threads of `ops`.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aco_common::tr;
use gtk::gio;
use gtk::prelude::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Zip,
    TarGz,
    TarXz,
    TarZst,
    SevenZip,
}

pub const FORMATS: [Format; 5] = [Format::Zip, Format::TarGz, Format::TarXz, Format::TarZst, Format::SevenZip];

/// Endings of archives, longest first, for "name without the archive ending".
const ENDINGS: [&str; 16] = [
    ".tar.gz", ".tar.xz", ".tar.zst", ".tar.bz2", ".tar.lz4", ".tar.lzma", ".tgz", ".txz", ".tbz2", ".tzst", ".tar",
    ".zip", ".7z", ".rar", ".iso", ".cab",
];

impl Format {
    pub fn id(self) -> &'static str {
        match self {
            Self::Zip => "zip",
            Self::TarGz => "tar.gz",
            Self::TarXz => "tar.xz",
            Self::TarZst => "tar.zst",
            Self::SevenZip => "7z",
        }
    }

    /// "ZIP", "TAR.GZ", …
    pub fn label(self) -> String {
        self.id().to_uppercase()
    }

    pub fn from_id(id: &str) -> Option<Self> {
        FORMATS.into_iter().find(|f| f.id() == id)
    }

    /// The format a file name asks for ("Photos.tar.xz", "x.tgz").
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let pairs = [
            (".tar.gz", Self::TarGz),
            (".tgz", Self::TarGz),
            (".tar.xz", Self::TarXz),
            (".txz", Self::TarXz),
            (".tar.zst", Self::TarZst),
            (".tzst", Self::TarZst),
            (".zip", Self::Zip),
            (".7z", Self::SevenZip),
        ];
        pairs.into_iter().find(|(end, _)| name.ends_with(end)).map(|(_, f)| f)
    }

    fn flags(self) -> &'static [&'static str] {
        match self {
            Self::Zip => &["--format", "zip"],
            Self::TarGz => &["--format", "pax", "--gzip"],
            Self::TarXz => &["--format", "pax", "--xz"],
            Self::TarZst => &["--format", "pax", "--zstd"],
            Self::SevenZip => &["--format", "7zip"],
        }
    }
}

/// "Project.tar.gz" -> "Project".
pub fn stem(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    ENDINGS
        .iter()
        .find(|end| lower.ends_with(*end) && lower.len() > end.len())
        .map_or_else(|| name.to_owned(), |end| name[..name.len() - end.len()].to_owned())
}

/// A name in `dir` that does not exist yet: "x", "x (2)", … (endings kept).
pub fn free_name(dir: &Path, name: &str) -> String {
    if std::fs::symlink_metadata(dir.join(name)).is_err() {
        return name.to_owned();
    }
    let base = stem(name);
    let ending = &name[base.len()..];
    let (base, ending) = if ending.is_empty() {
        match name.rfind('.').filter(|&i| i > 0) {
            Some(i) => (name[..i].to_owned(), &name[i..]),
            None => (name.to_owned(), ""),
        }
    } else {
        (base, ending)
    };
    (2..)
        .map(|n| format!("{base} ({n}){ending}"))
        .find(|candidate| std::fs::symlink_metadata(dir.join(candidate)).is_err())
        .unwrap_or_else(|| name.to_owned())
}

/// "1.2 GB".
fn size_text(bytes: u64) -> String {
    gtk::glib::format_size(bytes).to_string()
}

/// Run bsdtar; Cancel ends it. Returns its error output on failure.
fn bsdtar(args: &[&str], cwd: &Path, cancel: &gio::Cancellable) -> Result<String, String> {
    let child = Command::new("bsdtar")
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| tr!("bsdtar cannot run: {}", e))?;
    let id = child.id();
    let handler = cancel.connect_cancelled(move |_| crate::ops::terminate(id));
    let output = child.wait_with_output();
    if let Some(handler) = handler {
        cancel.disconnect_cancelled(handler);
    }
    let output = output.map_err(|e| e.to_string())?;
    if cancel.is_cancelled() {
        return Err(tr!("Cancelled"));
    }
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(friendly(&String::from_utf8_lossy(&output.stderr)))
    }
}

/// bsdtar's messages, in words a person understands where it matters.
fn friendly(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if lower.contains("path contains '..'") || lower.contains("absolute path") || lower.contains("symlink") {
        tr!("The archive tries to write outside its folder; it was not unpacked.")
    } else if lower.contains("passphrase") || lower.contains("encrypt") {
        tr!("The archive is protected with a password; unpacking those is not supported yet.")
    } else if lower.contains("unrecognized archive format") {
        tr!("This file is not an archive that can be unpacked.")
    } else if lower.contains("no space left") {
        tr!("There is not enough space on the disk.")
    } else {
        stderr.lines().filter(|l| !l.trim().is_empty()).take(3).collect::<Vec<_>>().join("\n")
    }
}

/// Pack `names` (in the local folder `dir`) into `dir/archive` as `format`.
pub fn pack(dir: &Path, names: &[String], archive: &str, format: Format, cancel: &gio::Cancellable) -> Result<(), String> {
    let target = dir.join(archive);
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(tr!("“{}” already exists", archive));
    }
    let part = dir.join(format!(".{archive}.part"));
    let part_name = part.to_string_lossy().into_owned();
    let mut args: Vec<&str> = vec!["-c", "-f", &part_name];
    args.extend(format.flags());
    args.push("--");
    args.extend(names.iter().map(String::as_str));
    let result = bsdtar(&args, dir, cancel).and_then(|_| std::fs::rename(&part, &target).map_err(|e| e.to_string()));
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Total unpacked size from the listing (`bsdtar -tv`: size is the 5th field).
fn unpacked_size(archive: &Path, cancel: &gio::Cancellable) -> Result<u64, String> {
    let path = archive.to_string_lossy().into_owned();
    let listing = bsdtar(&["-tv", "-f", &path], archive.parent().unwrap_or(Path::new("/")), cancel)?;
    Ok(listing.lines().filter_map(|l| l.split_whitespace().nth(4)?.parse::<u64>().ok()).sum())
}

fn free_space(dir: &Path) -> Option<u64> {
    let info = gio::File::for_path(dir)
        .query_filesystem_info("filesystem::free", gio::Cancellable::NONE)
        .ok()?;
    info.has_attribute("filesystem::free").then(|| info.attribute_uint64("filesystem::free"))
}

/// Unpack `archive` into the local folder `into`; returns the name of what
/// appeared there (the single top-level item or the new folder).
pub fn unpack(archive: &Path, into: &Path, cancel: &gio::Cancellable) -> Result<String, String> {
    let needed = unpacked_size(archive, cancel)?;
    if let Some(free) = free_space(into) {
        // Some room for the file system's own bookkeeping.
        if needed.saturating_add(needed / 50) > free {
            return Err(tr!(
                "Not enough space: the archive unpacks to {}, but only {} are free.",
                size_text(needed),
                size_text(free)
            ));
        }
    }
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let temp: PathBuf = into.join(format!(".{}.unpacking-{:08x}", stem(&name), gtk::glib::random_int()));
    std::fs::create_dir(&temp).map_err(|e| e.to_string())?;
    let result = (|| {
        let source = archive.to_string_lossy().into_owned();
        let target = temp.to_string_lossy().into_owned();
        bsdtar(
            &[
                "-x",
                "-f",
                &source,
                "-C",
                &target,
                "--no-same-owner",
                "--no-same-permissions",
                "--no-acls",
                "--no-xattrs",
                "--no-fflags",
            ],
            &temp,
            cancel,
        )?;
        let entries: Vec<PathBuf> = std::fs::read_dir(&temp)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        match entries.as_slice() {
            [only] => {
                let only_name = only.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let free = free_name(into, &only_name);
                std::fs::rename(only, into.join(&free)).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_dir(&temp);
                Ok(free)
            }
            _ => {
                let free = free_name(into, &stem(&name));
                std::fs::rename(&temp, into.join(&free)).map_err(|e| e.to_string())?;
                Ok(free)
            }
        }
    })();
    if result.is_err() {
        // Only our own hidden folder; remove_dir_all does not follow symlinks.
        let _ = std::fs::remove_dir_all(&temp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_and_formats() {
        assert_eq!(stem("Project.tar.gz"), "Project");
        assert_eq!(stem("photos.ZIP"), "photos");
        assert_eq!(stem("notes.txt"), "notes.txt");
        assert_eq!(stem(".zip"), ".zip");
        assert_eq!(Format::from_name("a.TGZ"), Some(Format::TarGz));
        assert_eq!(Format::from_name("a.tar.zst"), Some(Format::TarZst));
        assert_eq!(Format::from_name("a.txt"), None);
        assert_eq!(Format::from_id("7z"), Some(Format::SevenZip));
    }

    #[test]
    fn free_names_keep_endings() {
        let dir = std::env::temp_dir().join(format!("aco-files-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.tar.gz"), "").unwrap();
        std::fs::write(dir.join("b.txt"), "").unwrap();
        assert_eq!(free_name(&dir, "a.tar.gz"), "a (2).tar.gz");
        assert_eq!(free_name(&dir, "b.txt"), "b (2).txt");
        assert_eq!(free_name(&dir, "c"), "c");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
