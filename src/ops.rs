//! File operations that may take long: copy, move, trash, delete, restore,
//! (un)pack archives.
//!
//! Each runs on its own thread with GIO's synchronous calls (so local disks,
//! USB drives and network shares behave the same) and reports into a shared
//! `Progress`. The window polls the progress while something runs and shows
//! one bar for all running operations, with a cancel button.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use adw::prelude::*;
use gtk::{gio, glib};

use crate::item;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Copy,
    Move,
}

/// What to do when the target name already exists.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Conflict {
    Replace,
    Skip,
    KeepBoth,
}

#[derive(Default)]
pub struct Progress {
    pub title: String,
    pub total: u64,
    pub done: u64,
    pub items: u32,
    pub finished: bool,
    pub errors: Vec<String>,
    /// Originals moved to the trash (for "undo").
    pub trashed: Vec<PathBuf>,
}

type Shared = Arc<Mutex<Progress>>;
type Done = Box<dyn FnOnce(&Progress)>;

struct Running {
    progress: Shared,
    cancel: gio::Cancellable,
    done: Option<Done>,
}

/// The progress bar at the bottom of a window.
pub struct Ops {
    pub root: gtk::Revealer,
    bar: gtk::ProgressBar,
    label: gtk::Label,
    running: RefCell<Vec<Running>>,
    polling: RefCell<Option<glib::SourceId>>,
    idle: RefCell<Vec<Box<dyn FnOnce()>>>,
}

impl Ops {
    pub fn new() -> Rc<Self> {
        let bar = gtk::ProgressBar::builder()
            .hexpand(true)
            .valign(gtk::Align::Center)
            .build();
        let label = gtk::Label::builder()
            .xalign(0.0)
            .ellipsize(gtk::pango::EllipsizeMode::Middle)
            .max_width_chars(40)
            .build();
        label.add_css_class("caption");
        let cancel = aco_common::icon_button("process-stop-symbolic", "Abbrechen");
        cancel.add_css_class("flat");
        let row = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        row.add_css_class("operations");
        row.append(&label);
        row.append(&bar);
        row.append(&cancel);
        let root = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .child(&row)
            .build();
        let ops = Rc::new(Self {
            root,
            bar,
            label,
            running: RefCell::default(),
            polling: RefCell::default(),
            idle: RefCell::default(),
        });
        let weak = Rc::downgrade(&ops);
        cancel.connect_clicked(move |_| {
            if let Some(ops) = weak.upgrade() {
                for running in ops.running.borrow().iter() {
                    running.cancel.cancel();
                }
            }
        });
        ops
    }

    /// Run `work` on a thread; `done` is called on the UI thread afterwards.
    fn start(
        self: &Rc<Self>,
        title: String,
        work: impl FnOnce(&Shared, &gio::Cancellable) + Send + 'static,
        done: impl FnOnce(&Progress) + 'static,
    ) {
        let progress: Shared = Arc::new(Mutex::new(Progress {
            title,
            ..Progress::default()
        }));
        let cancel = gio::Cancellable::new();
        {
            let (progress, cancel) = (progress.clone(), cancel.clone());
            std::thread::spawn(move || {
                work(&progress, &cancel);
                if let Ok(mut p) = progress.lock() {
                    p.finished = true;
                }
            });
        }
        self.running.borrow_mut().push(Running {
            progress,
            cancel,
            done: Some(Box::new(done)),
        });
        self.poll();
    }

    fn poll(self: &Rc<Self>) {
        if self.polling.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        // Show the bar only for operations that take a moment.
        let source = glib::timeout_add_local(std::time::Duration::from_millis(150), move || {
            let Some(ops) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            ops.tick()
        });
        self.polling.replace(Some(source));
    }

    fn tick(&self) -> glib::ControlFlow {
        let mut finished = Vec::new();
        {
            let mut running = self.running.borrow_mut();
            let mut index = 0;
            while index < running.len() {
                let done = running[index]
                    .progress
                    .lock()
                    .map(|p| p.finished)
                    .unwrap_or(true);
                if done {
                    finished.push(running.remove(index));
                } else {
                    index += 1;
                }
            }
        }
        for mut op in finished {
            if let (Some(done), Ok(progress)) = (op.done.take(), op.progress.lock()) {
                done(&progress);
            }
        }
        let running = self.running.borrow();
        if running.is_empty() {
            drop(running);
            self.root.set_reveal_child(false);
            self.polling.replace(None);
            for idle in self.idle.take() {
                idle();
            }
            return glib::ControlFlow::Break;
        }
        let (mut total, mut done, mut title) = (0, 0, String::new());
        for op in running.iter() {
            if let Ok(p) = op.progress.lock() {
                total += p.total;
                done += p.done;
                title.clone_from(&p.title);
            }
        }
        if running.len() > 1 {
            title = format!("{} Vorgänge", running.len());
        }
        self.label.set_text(&title);
        if total > 0 {
            self.bar.set_fraction((done as f64 / total as f64).clamp(0.0, 1.0));
        } else {
            self.bar.pulse();
        }
        self.root.set_reveal_child(true);
        glib::ControlFlow::Continue
    }

    pub fn is_busy(&self) -> bool {
        !self.running.borrow().is_empty()
    }

    /// Call `then` once every running operation has finished.
    pub fn when_idle(&self, then: impl FnOnce() + 'static) {
        if self.is_busy() {
            self.idle.borrow_mut().push(Box::new(then));
        } else {
            then();
        }
    }

    /// Copy or move `sources` into the folder `dest`.
    pub fn transfer(
        self: &Rc<Self>,
        kind: Kind,
        sources: Vec<gio::File>,
        dest: gio::File,
        conflict: Conflict,
        done: impl FnOnce(&Progress) + 'static,
    ) {
        let count = sources.len();
        let title = match kind {
            Kind::Copy => format!("{count} Objekt(e) werden kopiert"),
            Kind::Move => format!("{count} Objekt(e) werden verschoben"),
        };
        self.start(
            title,
            move |progress, cancel| {
                let total: u64 = sources.iter().map(|s| tree_size(s, cancel)).sum();
                set(progress, |p| p.total = total);
                for source in &sources {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if let Err(message) = transfer_one(kind, source, &dest, conflict, progress, cancel)
                    {
                        set(progress, |p| p.errors.push(message));
                    }
                }
            },
            done,
        );
    }

    /// Move files to the trash; `done` gets the original paths for "undo".
    pub fn trash(self: &Rc<Self>, files: Vec<gio::File>, done: impl FnOnce(&Progress) + 'static) {
        let title = format!("{} Objekt(e) in den Papierkorb", files.len());
        self.start(
            title,
            move |progress, cancel| {
                set(progress, |p| p.total = files.len() as u64);
                for file in &files {
                    if cancel.is_cancelled() {
                        break;
                    }
                    match file.trash(Some(cancel)) {
                        Ok(()) => set(progress, |p| {
                            p.done += 1;
                            p.items += 1;
                            if let Some(path) = file.path() {
                                p.trashed.push(path);
                            }
                        }),
                        Err(err) => set(progress, |p| p.errors.push(failure(file, &err))),
                    }
                }
            },
            done,
        );
    }

    /// Delete files for good (folders with their contents).
    pub fn delete(self: &Rc<Self>, files: Vec<gio::File>, done: impl FnOnce(&Progress) + 'static) {
        let title = format!("{} Objekt(e) werden gelöscht", files.len());
        self.start(
            title,
            move |progress, cancel| {
                set(progress, |p| p.total = files.len() as u64);
                for file in &files {
                    if cancel.is_cancelled() {
                        break;
                    }
                    if let Err(err) = delete_tree(file, cancel) {
                        set(progress, |p| p.errors.push(failure(file, &err)));
                    }
                    set(progress, |p| {
                        p.done += 1;
                        p.items += 1;
                    });
                }
            },
            done,
        );
    }

    /// Put trash items (trash:/// files) back where they came from.
    pub fn restore(self: &Rc<Self>, items: Vec<(gio::File, PathBuf)>, done: impl FnOnce(&Progress) + 'static) {
        let title = format!("{} Objekt(e) werden wiederhergestellt", items.len());
        self.start(
            title,
            move |progress, cancel| {
                set(progress, |p| p.total = items.len() as u64);
                for (item, original) in &items {
                    if cancel.is_cancelled() {
                        break;
                    }
                    let (Some(parent), Some(name)) = (original.parent(), original.file_name()) else {
                        continue;
                    };
                    let parent = gio::File::for_path(parent);
                    let _ = parent.make_directory_with_parents(Some(cancel));
                    let target = parent.child(item::free_name(&parent, &name.to_string_lossy()));
                    let result = item.move_(&target, gio::FileCopyFlags::NOFOLLOW_SYMLINKS, Some(cancel), None);
                    set(progress, |p| {
                        p.done += 1;
                        match result {
                            Ok(()) => p.items += 1,
                            Err(err) => p.errors.push(failure(item, &err)),
                        }
                    });
                }
            },
            done,
        );
    }

    /// Restore what an earlier "move to trash" removed (the newest trash
    /// entry per path). Local trash folders are read directly (freedesktop
    /// trash specification); GVfs' trash:/// only for what is not found there,
    /// because its listing can lag behind a file that was just trashed.
    pub fn undo_trash(self: &Rc<Self>, originals: Vec<PathBuf>, done: impl FnOnce(&Progress) + 'static) {
        self.start(
            format!("{} Objekt(e) werden wiederhergestellt", originals.len()),
            move |progress, cancel| {
                set(progress, |p| p.total = originals.len() as u64);
                let mut missing = Vec::new();
                for original in &originals {
                    match crate::trash::restore(original) {
                        Some(Ok(())) => set(progress, |p| p.items += 1),
                        Some(Err(err)) => set(progress, |p| {
                            p.errors.push(format!("{}: {err}", original.display()))
                        }),
                        None => missing.push(original.clone()),
                    }
                    set(progress, |p| p.done += 1);
                }
                for (uri, original) in trash_entries(&missing) {
                    let item = gio::File::for_uri(&uri);
                    let target = gio::File::for_path(&original);
                    match item.move_(&target, gio::FileCopyFlags::NOFOLLOW_SYMLINKS, Some(cancel), None) {
                        Ok(()) => set(progress, |p| p.items += 1),
                        Err(err) => set(progress, |p| p.errors.push(failure(&item, &err))),
                    }
                }
            },
            done,
        );
    }

    /// Delete everything in the trash.
    pub fn empty_trash(self: &Rc<Self>, done: impl FnOnce(&Progress) + 'static) {
        self.start(
            "Papierkorb wird geleert".into(),
            move |progress, cancel| {
                let trash = gio::File::for_uri("trash:///");
                let children = children(&trash, cancel);
                set(progress, |p| p.total = children.len() as u64);
                for child in children {
                    if let Err(err) = delete_tree(&child, cancel) {
                        set(progress, |p| p.errors.push(failure(&child, &err)));
                    }
                    set(progress, |p| p.done += 1);
                }
            },
            done,
        );
    }

    /// Pack `names` (in the local folder `dir`) into the archive `archive`;
    /// the format follows its extension (.zip, .tar.gz, .tar.xz, .7z).
    pub fn compress(self: &Rc<Self>, dir: PathBuf, names: Vec<String>, archive: String, done: impl FnOnce(Result<(), String>) + 'static) {
        let mut argv = vec!["bsdtar".to_owned(), "-a".into(), "-cf".into(), archive, "--".into()];
        argv.extend(names);
        self.archive_tool(dir, argv, "Archiv wird erstellt".into(), done);
    }

    /// Unpack `archive` into the (new) local folder `into`. bsdtar refuses
    /// absolute paths and ".." in archives, so nothing lands outside `into`.
    pub fn extract(self: &Rc<Self>, archive: PathBuf, into: PathBuf, done: impl FnOnce(Result<(), String>) + 'static) {
        if let Err(err) = std::fs::create_dir(&into) {
            done(Err(err.to_string()));
            return;
        }
        let argv = vec![
            "bsdtar".to_owned(),
            "-xf".into(),
            archive.display().to_string(),
            "-C".into(),
            into.display().to_string(),
        ];
        self.archive_tool(into.clone(), argv, "Archiv wird entpackt".into(), done);
    }

    fn archive_tool(self: &Rc<Self>, cwd: PathBuf, argv: Vec<String>, title: String, done: impl FnOnce(Result<(), String>) + 'static) {
        self.start(
            title,
            move |progress, cancel| {
                let output = std::process::Command::new(&argv[0])
                    .args(&argv[1..])
                    .current_dir(&cwd)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::piped())
                    .spawn()
                    .and_then(|child| {
                        // Cancelling stops the tool; what it wrote so far stays visible.
                        let id = child.id();
                        let handler = cancel.connect_cancelled(move |_| terminate(id));
                        let output = child.wait_with_output();
                        if let Some(handler) = handler {
                            cancel.disconnect_cancelled(handler);
                        }
                        output
                    });
                set(progress, |p| match output {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => p
                        .errors
                        .push(String::from_utf8_lossy(&output.stderr).trim().to_owned()),
                    Err(err) => p.errors.push(format!("{}: {err}", argv[0])),
                });
            },
            move |progress| {
                done(if progress.errors.is_empty() {
                    Ok(())
                } else {
                    Err(progress.errors.join("\n"))
                })
            },
        );
    }
}

extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

/// SIGTERM to a child process this app started (the archive tool).
fn terminate(pid: u32) {
    // SAFETY: kill(2) has no memory effects; the pid is our own child.
    unsafe {
        kill(pid as i32, 15);
    }
}

fn set(progress: &Shared, change: impl FnOnce(&mut Progress)) {
    if let Ok(mut p) = progress.lock() {
        change(&mut p);
    }
}

fn failure(file: &gio::File, err: &glib::Error) -> String {
    let name = file
        .basename()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| file.uri().to_string());
    format!("{name}: {}", err.message())
}

fn children(dir: &gio::File, cancel: &gio::Cancellable) -> Vec<gio::File> {
    let Ok(enumerator) = dir.enumerate_children(
        "standard::name",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel),
    ) else {
        return Vec::new();
    };
    let mut files = Vec::new();
    while let Ok(Some(info)) = enumerator.next_file(Some(cancel)) {
        files.push(dir.child(info.name()));
    }
    files
}

fn file_type(file: &gio::File, cancel: &gio::Cancellable) -> gio::FileType {
    file.query_file_type(gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS, Some(cancel))
}

/// Bytes below `file` (symlinks counted as links, not followed).
fn tree_size(file: &gio::File, cancel: &gio::Cancellable) -> u64 {
    let Ok(info) = file.query_info(
        "standard::type,standard::size",
        gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
        Some(cancel),
    ) else {
        return 0;
    };
    if info.file_type() == gio::FileType::Directory {
        children(file, cancel)
            .iter()
            .map(|child| tree_size(child, cancel))
            .sum()
    } else {
        info.size().max(0) as u64
    }
}

/// Bytes, files and folders below `files` (for the properties dialog).
pub fn measure(files: &[gio::File], cancel: &gio::Cancellable) -> (u64, u32, u32) {
    let mut totals: (u64, u32, u32) = (0, 0, 0);
    let mut stack: Vec<gio::File> = files.to_vec();
    while let Some(file) = stack.pop() {
        if cancel.is_cancelled() {
            break;
        }
        let Ok(info) = file.query_info(
            "standard::type,standard::size",
            gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS,
            Some(cancel),
        ) else {
            continue;
        };
        if info.file_type() == gio::FileType::Directory {
            totals.2 += 1;
            stack.extend(children(&file, cancel));
        } else {
            totals.0 += info.size().max(0) as u64;
            totals.1 += 1;
        }
    }
    // The selected folders themselves are not "contained" folders.
    let selected_folders = files
        .iter()
        .filter(|f| file_type(f, cancel) == gio::FileType::Directory)
        .count() as u32;
    (totals.0, totals.1, totals.2.saturating_sub(selected_folders))
}

fn is_inside(child: &gio::File, parent: &gio::File) -> bool {
    child.equal(parent) || child.has_prefix(parent)
}

fn transfer_one(
    kind: Kind,
    source: &gio::File,
    dest_dir: &gio::File,
    conflict: Conflict,
    progress: &Shared,
    cancel: &gio::Cancellable,
) -> Result<(), String> {
    let name = source
        .basename()
        .ok_or_else(|| format!("{}: kein Dateiname", source.uri()))?;
    let name = name.to_string_lossy().into_owned();
    if is_inside(dest_dir, source) {
        return Err(format!("{name}: Ein Ordner kann nicht in sich selbst kopiert werden"));
    }
    let same_folder = source.parent().is_some_and(|p| p.equal(dest_dir));
    if same_folder && kind == Kind::Move {
        return Ok(());
    }
    let mut target = dest_dir.child(&name);
    let exists = target.query_exists(Some(cancel));
    let conflict = if same_folder { Conflict::KeepBoth } else { conflict };
    if exists {
        match conflict {
            Conflict::KeepBoth => target = dest_dir.child(item::free_name(dest_dir, &name)),
            Conflict::Skip if file_type(source, cancel) != gio::FileType::Directory => {
                add_done(progress, tree_size(source, cancel));
                return Ok(());
            }
            Conflict::Replace => {
                // A file replaces a folder (or the other way round) only as a whole.
                let source_dir = file_type(source, cancel) == gio::FileType::Directory;
                let target_dir = file_type(&target, cancel) == gio::FileType::Directory;
                if source_dir != target_dir {
                    delete_tree(&target, cancel).map_err(|e| failure(&target, &e))?;
                }
            }
            Conflict::Skip => {}
        }
    }
    if kind == Kind::Move {
        let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS
            | gio::FileCopyFlags::ALL_METADATA
            | if conflict == Conflict::Replace {
                gio::FileCopyFlags::OVERWRITE
            } else {
                gio::FileCopyFlags::NONE
            };
        let size = tree_size(source, cancel);
        match source.move_(&target, flags, Some(cancel), None) {
            Ok(()) => {
                add_done(progress, size);
                set(progress, |p| p.items += 1);
                return Ok(());
            }
            // Folders across file systems, or merging into an existing folder:
            // copy file by file and remove each source file once its copy exists.
            Err(err)
                if err.matches(gio::IOErrorEnum::WouldRecurse)
                    || err.matches(gio::IOErrorEnum::WouldMerge)
                    || err.matches(gio::IOErrorEnum::NotSupported)
                    || err.matches(gio::IOErrorEnum::Exists) => {}
            Err(err) => return Err(failure(source, &err)),
        }
    }
    copy_tree(source, &target, conflict, kind == Kind::Move, progress, cancel)?;
    set(progress, |p| p.items += 1);
    Ok(())
}

fn add_done(progress: &Shared, bytes: u64) {
    set(progress, |p| p.done += bytes);
}

/// Copy `source` to `target`. With `moving`, every source file is removed right
/// after its own copy succeeded, and a source folder only once it is empty:
/// skipped or failed files always stay where they were.
fn copy_tree(
    source: &gio::File,
    target: &gio::File,
    conflict: Conflict,
    moving: bool,
    progress: &Shared,
    cancel: &gio::Cancellable,
) -> Result<(), String> {
    if cancel.is_cancelled() {
        return Ok(());
    }
    if file_type(source, cancel) == gio::FileType::Directory {
        match target.make_directory(Some(cancel)) {
            Ok(()) => {}
            Err(err) if err.matches(gio::IOErrorEnum::Exists) => {}
            Err(err) => return Err(failure(target, &err)),
        }
        let mut errors = Vec::new();
        for child in children(source, cancel) {
            let Some(name) = child.basename() else { continue };
            if let Err(message) = copy_tree(&child, &target.child(name), conflict, moving, progress, cancel) {
                errors.push(message);
            }
        }
        let _ = source.copy_attributes(
            target,
            gio::FileCopyFlags::NOFOLLOW_SYMLINKS | gio::FileCopyFlags::ALL_METADATA,
            Some(cancel),
        );
        if moving && !cancel.is_cancelled() {
            // Fails (and keeps the folder) when skipped files are still inside.
            let _ = source.delete(Some(cancel));
        }
        return if errors.is_empty() { Ok(()) } else { Err(errors.join("\n")) };
    }
    if target.query_exists(Some(cancel)) && conflict == Conflict::Skip {
        add_done(progress, tree_size(source, cancel));
        return Ok(());
    }
    let base = progress.lock().map(|p| p.done).unwrap_or(0);
    let flags = gio::FileCopyFlags::NOFOLLOW_SYMLINKS
        | gio::FileCopyFlags::ALL_METADATA
        | gio::FileCopyFlags::OVERWRITE;
    let mut report = |current: i64, _total: i64| {
        set(progress, |p| p.done = base + current.max(0) as u64);
    };
    source
        .copy(target, flags, Some(cancel), Some(&mut report))
        .map_err(|err| failure(source, &err))?;
    if moving {
        source.delete(Some(cancel)).map_err(|err| failure(source, &err))?;
    }
    Ok(())
}

fn delete_tree(file: &gio::File, cancel: &gio::Cancellable) -> Result<(), glib::Error> {
    if file_type(file, cancel) == gio::FileType::Directory {
        for child in children(file, cancel) {
            delete_tree(&child, cancel)?;
        }
    }
    file.delete(Some(cancel))
}

/// Trash entries (URI, original path) for the given originals, newest first wins.
fn trash_entries(originals: &[PathBuf]) -> Vec<(String, PathBuf)> {
    let trash = gio::File::for_uri("trash:///");
    let Ok(enumerator) = trash.enumerate_children(
        "standard::name,trash::orig-path,trash::deletion-date",
        gio::FileQueryInfoFlags::NONE,
        gio::Cancellable::NONE,
    ) else {
        return Vec::new();
    };
    let mut best: std::collections::HashMap<PathBuf, (String, String)> = Default::default();
    while let Ok(Some(info)) = enumerator.next_file(gio::Cancellable::NONE) {
        let Some(original) = info.attribute_byte_string("trash::orig-path") else {
            continue;
        };
        let original = PathBuf::from(original.as_str());
        if !originals.contains(&original) {
            continue;
        }
        let date = info
            .attribute_string("trash::deletion-date")
            .map(|d| d.to_string())
            .unwrap_or_default();
        let uri = trash.child(info.name()).uri().to_string();
        let newer = best.get(&original).is_none_or(|(_, old)| date > *old);
        if newer {
            best.insert(original, (uri, date));
        }
    }
    best.into_iter().map(|(path, (uri, _))| (uri, path)).collect()
}
