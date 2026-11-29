//! ACO Files: the file manager of the ACO desktop.
//!
//! Native GTK 4 / libadwaita app: it follows the ACO theme through aco-gtk4,
//! uses GIO for every file access (local disks, USB drives, phones and
//! network shares through GVfs alike) and runs nothing through a shell.

mod archive;
mod clip;
mod dbus;
mod dialogs;
mod item;
mod ops;
mod pane;
mod pathbar;
mod settings;
mod sidebar;
mod thumbs;
mod trash;
mod window;

use std::cell::Cell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

const CSS: &str = "
.aco-files .aco-grid { padding: 8px; }
.aco-files .aco-grid > child { margin: 2px; }
.aco-files .grid-item { padding: 10px 6px 8px 6px; }
.aco-files .pathbar button { padding: 2px 8px; min-height: 26px; }
.aco-files .pathbar button.current { font-weight: bold; color: @accent_color; }
.aco-files .aco-address { padding: 0 4px; }
.aco-files .aco-address > stack { min-width: 72px; }
.aco-files .operations { padding: 6px 14px; }
.aco-files .sidebar-button { min-height: 22px; min-width: 22px; padding: 0; }
";

thread_local! {
    /// System theme or the app's own style (Appearance in the preferences).
    pub static APPEARANCE: std::cell::OnceCell<Rc<aco_common::appearance::Appearance>> =
        const { std::cell::OnceCell::new() };
}

/// Command-line and "open" arguments: folders open as tabs; a file opens its
/// folder with the file selected.
fn split_arguments(files: &[gio::File]) -> (Vec<gio::File>, Option<(gio::File, String)>) {
    let mut folders = Vec::new();
    let mut select = None;
    for file in files {
        let kind = file.query_file_type(gio::FileQueryInfoFlags::NONE, gio::Cancellable::NONE);
        if kind == gio::FileType::Directory || kind == gio::FileType::Unknown {
            folders.push(file.clone());
        } else if let (Some(parent), Some(name)) = (file.parent(), file.basename()) {
            select.get_or_insert((parent, name.to_string_lossy().into_owned()));
        }
    }
    (folders, select)
}

fn main() -> glib::ExitCode {
    aco_common::i18n::init("aco-files", &[("de", include_str!("../po/de.po"))]);
    let settings = settings::Settings::load();
    let started = Rc::new(Cell::new(false));
    aco_common::run("org.aco.Files", true, move |app, files| {
        if !started.replace(true) {
            aco_common::style(CSS);
            APPEARANCE.with(|a| {
                a.get_or_init(|| aco_common::appearance::Appearance::init("aco-files"));
            });
            let (app, settings) = (app.clone(), settings.clone());
            dbus::publish(move |request| handle(&app, &settings, request));
        }
        let (mut folders, select) = split_arguments(files);
        let name = select.map(|(parent, name)| {
            folders.insert(0, parent);
            name
        });
        window::Window::open(app, &settings, &folders, name);
    })
}

/// "Show in folder" and friends from other apps.
fn handle(app: &adw::Application, settings: &settings::Shared, request: dbus::Request) {
    match request {
        dbus::Request::Folders(folders) => {
            window::Window::open(app, settings, &folders, None);
        }
        dbus::Request::Items(files) => match window::active(app) {
            Some(window) => window.show_items(&files),
            None => {
                let first = files.first().and_then(|f| f.parent());
                let window = window::Window::open(app, settings, &first.into_iter().collect::<Vec<_>>(), None);
                window.show_items(&files);
            }
        },
        dbus::Request::Properties(files) => {
            let window = window::active(app)
                .unwrap_or_else(|| window::Window::open(app, settings, &[], None));
            window.present();
            dialogs::properties(&window.window, files);
        }
    }
}
