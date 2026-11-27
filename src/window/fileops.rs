//! File operations started from a window: paste, copy and move with conflict
//! handling, trash with undo, delete, the terminal and "show in folder".

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::Window;
use crate::clip;
use crate::dialogs;
use crate::ops::{Conflict, Kind, Progress};

impl Window {
    // ---- operations ---------------------------------------------------------

    pub(super) fn paste(&self, dest: gio::File) {
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade() else { return };
            match clip::take(&window.window).await {
                Some((files, cut)) => {
                    let kind = if cut { Kind::Move } else { Kind::Copy };
                    window.transfer(kind, files, dest, cut);
                }
                None => window.toast("Die Zwischenablage enthält keine Dateien"),
            }
        });
    }

    /// Copy or move, asking first when names already exist in `dest`.
    pub(super) fn transfer(&self, kind: Kind, files: Vec<gio::File>, dest: gio::File, from_cut: bool) {
        let same_folder = files.iter().all(|f| f.parent().is_some_and(|p| p.equal(&dest)));
        let existing: Vec<String> = if same_folder {
            Vec::new()
        } else {
            files
                .iter()
                .filter_map(|f| f.basename())
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| dest.child(n).query_exists(gio::Cancellable::NONE))
                .collect()
        };
        let weak = self.me.clone();
        let run = move |conflict: Conflict| {
            let Some(window) = weak.upgrade() else { return };
            let done_weak = window.me.clone();
            window.ops.transfer(kind, files.clone(), dest.clone(), conflict, move |progress| {
                if let Some(window) = done_weak.upgrade() {
                    if from_cut && progress.errors.is_empty() {
                        clip::clear(&window.window);
                    }
                    let verb = if kind == Kind::Copy { "kopiert" } else { "verschoben" };
                    window.report(progress, verb);
                }
            });
        };
        if existing.is_empty() {
            run(Conflict::KeepBoth);
        } else {
            dialogs::ask_conflict(&self.window, &existing, run);
        }
    }

    /// Select `next` in the current folder once the removed files are gone.
    fn select_next(&self, next: Option<String>) {
        if let (Some(name), Some(pane)) = (next, self.pane()) {
            pane.reveal(&name);
            pane.focus();
        }
    }

    pub(super) fn trash(&self, files: Vec<gio::File>, next: Option<String>) {
        let weak = self.me.clone();
        self.ops.trash(files, move |progress| {
            let Some(window) = weak.upgrade() else { return };
            window.select_next(next);
            if !progress.errors.is_empty() {
                window.report(progress, "in den Papierkorb verschoben");
                return;
            }
            let toast = adw::Toast::builder()
                .title(format!("{} Objekt(e) in den Papierkorb verschoben", progress.items))
                .button_label("Rückgängig")
                .timeout(6)
                .build();
            window.last_trashed.replace(progress.trashed.clone());
            let weak = window.me.clone();
            toast.connect_button_clicked(move |_| {
                if let Some(window) = weak.upgrade() {
                    let originals = window.last_trashed.take();
                    if !originals.is_empty() {
                        window.undo_trash(originals);
                    }
                }
            });
            if let Some(overlay) = window
                .tabs
                .ancestor(adw::ToastOverlay::static_type())
                .and_downcast::<adw::ToastOverlay>()
            {
                overlay.add_toast(toast);
            }
        });
    }

    pub(super) fn undo_trash(&self, originals: Vec<std::path::PathBuf>) {
        let weak = self.me.clone();
        self.ops.undo_trash(originals, move |progress| {
            if let Some(window) = weak.upgrade() {
                window.report(progress, "wiederhergestellt");
            }
        });
    }

    pub(super) fn delete(&self, files: Vec<gio::File>, next: Option<String>) {
        let body = if files.len() == 1 {
            format!(
                "„{}“ wird endgültig gelöscht und lässt sich nicht wiederherstellen.",
                files[0].basename().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            )
        } else {
            format!("{} Objekte werden endgültig gelöscht und lassen sich nicht wiederherstellen.", files.len())
        };
        let weak = self.me.clone();
        dialogs::confirm(&self.window, "Endgültig löschen?", &body, "Löschen", move || {
            let Some(window) = weak.upgrade() else { return };
            let weak = window.me.clone();
            let next = next.clone();
            window.ops.delete(files.clone(), move |progress| {
                if let Some(window) = weak.upgrade() {
                    window.select_next(next);
                    window.report(progress, "gelöscht");
                }
            });
        });
    }

    /// A toast with the result of an operation.
    fn report(&self, progress: &Progress, verb: &str) {
        let text = match progress.errors.as_slice() {
            [] => format!("{} Objekt(e) {verb}", progress.items),
            [only] => only.clone(),
            [first, rest @ ..] => format!("{first} (und {} weitere Fehler)", rest.len()),
        };
        self.toast(&text);
    }

    /// The terminal from the settings in `dir` (started without a shell).
    pub(super) fn open_terminal(&self, dir: &gio::File) {
        let Some(path) = dir.path() else {
            self.toast("Ein Terminal lässt sich nur in lokalen Ordnern öffnen");
            return;
        };
        let command = self.settings.get().terminal;
        let argv = match glib::shell_parse_argv(&command) {
            Ok(argv) if !argv.is_empty() => argv,
            _ => {
                self.toast("Ungültiger Terminal-Befehl in den Einstellungen");
                return;
            }
        };
        let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::NONE);
        launcher.set_cwd(&path);
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
        if let Err(err) = launcher.spawn(&argv) {
            self.toast(&format!("{command}: {}", err.message()));
        }
    }

    /// Open the folders of `files` and select them ("show in folder").
    pub fn show_items(self: &Rc<Self>, files: &[gio::File]) {
        for (index, file) in files.iter().enumerate() {
            let (Some(parent), Some(name)) = (file.parent(), file.basename()) else { continue };
            let name = name.to_string_lossy().into_owned();
            let pane = if index == 0 {
                self.pane()
            } else {
                Some(self.add_tab(parent.clone(), false))
            };
            if let Some(pane) = pane {
                pane.open_and_select(parent, name);
            }
        }
        self.window.present();
    }

}
