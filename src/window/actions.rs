//! The window's actions and their keyboard shortcuts.

use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};

use super::{start_folder, title, Window};
use crate::clip;
use crate::dialogs;
use crate::item;
use crate::ops::Kind;
use crate::pane::Pane;
use crate::settings::{Config, Shared, SortKey, View, MAX_ZOOM};
use crate::sidebar;

impl Window {
    // ---- actions ------------------------------------------------------------

    fn add(&self, name: &str, accels: &[&str], run: impl Fn(&Rc<Window>) + 'static) {
        let weak = self.me.clone();
        aco_common::action(&self.app, &self.window, name, accels, move || {
            if let Some(window) = weak.upgrade() {
                run(&window);
            }
        });
    }

    /// Run with the current pane.
    fn add_pane(&self, name: &str, accels: &[&str], run: impl Fn(&Rc<Window>, &Rc<Pane>) + 'static) {
        self.add(name, accels, move |window| {
            if let Some(pane) = window.pane() {
                run(window, &pane);
            }
        });
    }

    fn add_stateful(&self, name: &str, state: glib::Variant, parameter: Option<&glib::VariantTy>, change: impl Fn(&Shared, &glib::Variant) + 'static) {
        let action = gio::SimpleAction::new_stateful(name, parameter, &state);
        let settings = self.settings.clone();
        action.connect_change_state(move |action, value| {
            if let Some(value) = value {
                action.set_state(value);
                change(&settings, value);
            }
        });
        self.window.add_action(&action);
    }

    pub(super) fn add_actions(&self, config: &Config) {
        self.add("new-window", &["<Control>n"], |w| {
            let location = w.pane().map(|p| p.location());
            Window::open(&w.app, &w.settings, &location.into_iter().collect::<Vec<_>>(), None);
        });
        self.add("new-tab", &["<Control>t"], |w| {
            let location = w.pane().map_or_else(|| start_folder(&w.settings.get()), |p| p.location());
            w.add_tab(location, true);
        });
        self.add("close-tab", &["<Control>w"], |w| {
            if let Some(page) = w.tabs.selected_page() {
                w.tabs.close_page(&page);
            }
        });
        self.add("back", &["<Alt>Left", "XF86Back"], |w| {
            if let Some(pane) = w.pane() {
                pane.go_back();
            }
        });
        self.add("forward", &["<Alt>Right", "XF86Forward"], |w| {
            if let Some(pane) = w.pane() {
                pane.go_forward();
            }
        });
        self.add_pane("up", &["<Alt>Up"], |_, pane| pane.go_up());
        self.add_pane("home", &["<Alt>Home"], |_, pane| pane.open(gio::File::for_path(glib::home_dir())));
        self.add_pane("reload", &["F5", "<Control>r"], |_, pane| pane.reload());
        self.add("location", &["<Control>l", "F6"], |w| w.pathbar.edit());
        self.add("search", &["<Control>f"], |w| {
            w.recursive.set_active(true);
            w.search_bar.set_search_mode(true);
            w.search_entry.grab_focus();
        });
        self.add("sidebar", &["F9"], |w| {
            let show = !w.split.shows_sidebar();
            w.split.set_show_sidebar(show);
            w.settings.update(|c| c.show_sidebar = show);
        });
        self.add("toggle-view", &[], |w| {
            w.settings.update(|c| {
                c.view = match c.view {
                    View::Grid => View::List,
                    View::List => View::Grid,
                }
            });
        });
        self.add("zoom-in", &["<Control>plus", "<Control>equal", "<Control>KP_Add"], |w| {
            w.settings.update(|c| c.zoom = (c.zoom + 1).min(MAX_ZOOM));
        });
        self.add("zoom-out", &["<Control>minus", "<Control>KP_Subtract"], |w| {
            w.settings.update(|c| c.zoom = c.zoom.saturating_sub(1));
        });
        self.add("zoom-reset", &["<Control>0"], |w| w.settings.update(|c| c.zoom = 1));
        self.add("preferences", &["<Control>comma"], |w| dialogs::preferences(&w.window, &w.settings));
        self.add("connect", &["<Control><Shift>k"], |w| {
            let weak = w.me.clone();
            dialogs::connect_server(&w.window, move |location| {
                if let Some(pane) = weak.upgrade().and_then(|w| w.pane()) {
                    pane.open(location);
                }
            });
        });
        self.add("about", &[], |w| {
            let about = adw::AboutDialog::builder()
                .application_name("Dateien")
                .application_icon("system-file-manager")
                .developer_name("Akademie Olympia")
                .version(env!("CARGO_PKG_VERSION"))
                .license_type(gtk::License::MitX11)
                .website("https://github.com/Akademie-Olympia/aco-files")
                .build();
            about.present(Some(&w.window));
        });
        self.add("context-menu", &[], |w| {
            if let Some(pane) = w.pane() {
                pane.popup_at_selection();
            }
        });
        let app = self.app.clone();
        aco_common::action(&self.app, &self.window, "quit", &["<Control>q"], move || app.quit());

        self.add_stateful("show-hidden", config.show_hidden.to_variant(), None, |s, v| {
            let value = v.get::<bool>().unwrap_or(false);
            s.update(|c| c.show_hidden = value);
        });
        self.app.set_accels_for_action("win.show-hidden", &["<Control>h"]);
        self.add_stateful("view", config.view.name().to_variant(), Some(glib::VariantTy::STRING), |s, v| {
            let view = if v.str() == Some("list") { View::List } else { View::Grid };
            s.update(|c| c.view = view);
        });
        self.app.set_accels_for_action("win.view::grid", &["<Control>1"]);
        self.app.set_accels_for_action("win.view::list", &["<Control>2"]);
        self.add_stateful("sort", config.sort.name().to_variant(), Some(glib::VariantTy::STRING), |s, v| {
            let key = SortKey::from_name(v.str().unwrap_or("name"));
            s.update(|c| c.sort = key);
        });
        self.add_stateful("sort-descending", config.descending.to_variant(), None, |s, v| {
            let value = v.get::<bool>().unwrap_or(false);
            s.update(|c| c.descending = value);
        });
        self.add_stateful("folders-first", config.folders_first.to_variant(), None, |s, v| {
            let value = v.get::<bool>().unwrap_or(true);
            s.update(|c| c.folders_first = value);
        });

        self.add_file_actions();
    }

    fn add_file_actions(&self) {
        self.add_pane("open", &[], |w, pane| {
            let selected = pane.selected();
            let (folders, files): (Vec<_>, Vec<_>) = selected.iter().partition(|i| item::is_folder(i));
            let files: Vec<gio::File> = files.into_iter().filter_map(item::file).collect();
            if !files.is_empty() {
                pane.launch(&files);
            }
            let mut folders = folders.into_iter().filter_map(item::target);
            if files.is_empty() {
                if let Some(first) = folders.next() {
                    pane.open(first);
                }
            }
            for folder in folders {
                w.add_tab(folder, false);
            }
        });
        self.add_pane("open-tab", &[], |w, pane| {
            for folder in pane.selected().iter().filter(|i| item::is_folder(i)) {
                if let Some(target) = item::target(folder) {
                    w.add_tab(target, false);
                }
            }
        });
        self.add_pane("open-with", &[], |w, pane| {
            let selected = pane.selected();
            let Some(first) = selected.first() else { return };
            let content_type = item::content_type(first);
            let files = selected.iter().filter_map(item::file).collect();
            dialogs::open_with(&w.window, files, content_type);
        });
        self.add_pane("select-all", &[], |_, pane| pane.select_all());
        self.add_pane("copy", &[], |w, pane| {
            let files = pane.selected_files();
            if !files.is_empty() {
                clip::put(&w.window, &files, false);
                w.toast(&format!("{} Objekt(e) kopiert", files.len()));
            }
        });
        self.add_pane("cut", &[], |w, pane| {
            let files = pane.selected_files();
            if !files.is_empty() {
                clip::put(&w.window, &files, true);
                w.toast(&format!("{} Objekt(e) ausgeschnitten", files.len()));
            }
        });
        self.add_pane("paste", &[], |w, pane| w.paste(pane.location()));
        // From the menu of a single folder: paste into that folder.
        self.add_pane("paste-into", &[], |w, pane| {
            if let [only] = pane.selected().as_slice() {
                if let Some(folder) = item::file(only) {
                    w.paste(folder);
                }
            }
        });
        self.add_pane("duplicate", &[], |w, pane| {
            let files = pane.selected_files();
            if !files.is_empty() {
                w.transfer(Kind::Copy, files, pane.location(), false);
            }
        });
        for (name, kind) in [("drop-copy", Kind::Copy), ("drop-move", Kind::Move)] {
            let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING_ARRAY));
            let weak = self.me.clone();
            action.connect_activate(move |_, parameter| {
                let (Some(window), Some(uris)) = (
                    weak.upgrade(),
                    parameter.and_then(|p| p.get::<Vec<String>>()),
                ) else {
                    return;
                };
                let Some((dest, sources)) = uris.split_first() else { return };
                let files = sources.iter().map(|u| gio::File::for_uri(u)).collect();
                window.transfer(kind, files, gio::File::for_uri(dest), false);
            });
            self.window.add_action(&action);
        }
        self.add_pane("trash", &[], |w, pane| {
            let files = pane.selected_files();
            if files.is_empty() {
                return;
            }
            let next = pane.neighbour();
            if pane.in_trash() {
                w.delete(files, next);
            } else if w.settings.get().confirm_trash {
                let weak = w.me.clone();
                let body = format!("{} Objekt(e) in den Papierkorb verschieben?", files.len());
                dialogs::confirm(&w.window, "In den Papierkorb", &body, "Verschieben", move || {
                    if let Some(window) = weak.upgrade() {
                        window.trash(files.clone(), next.clone());
                    }
                });
            } else {
                w.trash(files, next);
            }
        });
        self.add_pane("delete", &[], |w, pane| {
            let files = pane.selected_files();
            if !files.is_empty() {
                w.delete(files, pane.neighbour());
            }
        });
        self.add_pane("rename", &[], |w, pane| {
            let selected = pane.selected();
            let [info] = selected.as_slice() else {
                if selected.len() > 1 {
                    w.toast("Bitte genau ein Objekt zum Umbenennen auswählen");
                }
                return;
            };
            let Some(file) = item::file(info) else { return };
            let name = info.name().to_string_lossy().into_owned();
            let (weak, pane) = (w.me.clone(), pane.clone());
            let initial = name.clone();
            dialogs::ask_name(&w.window, "Umbenennen", "Umbenennen", &initial, pane.location(), Some(name.clone()), move |new| {
                if new == name {
                    return;
                }
                match file.set_display_name(&new, gio::Cancellable::NONE) {
                    Ok(_) => pane.reveal(&new),
                    Err(err) => {
                        if let Some(window) = weak.upgrade() {
                            window.toast(err.message());
                        }
                    }
                }
            });
        });
        self.add_pane("new-folder", &["<Control><Shift>n"], |w, pane| {
            let dir = pane.location();
            let initial = item::free_name(&dir, "Neuer Ordner");
            let (weak, pane) = (w.me.clone(), pane.clone());
            dialogs::ask_name(&w.window, "Neuer Ordner", "Erstellen", &initial, dir.clone(), None, move |name| {
                match dir.child(&name).make_directory(gio::Cancellable::NONE) {
                    Ok(()) => pane.reveal(&name),
                    Err(err) => {
                        if let Some(window) = weak.upgrade() {
                            window.toast(err.message());
                        }
                    }
                }
            });
        });
        self.add_pane("new-file", &["<Control><Alt>n"], |w, pane| {
            let dir = pane.location();
            let initial = item::free_name(&dir, "Neue Datei.txt");
            let (weak, pane) = (w.me.clone(), pane.clone());
            dialogs::ask_name(&w.window, "Neue Datei", "Erstellen", &initial, dir.clone(), None, move |name| {
                match dir.child(&name).create(gio::FileCreateFlags::PRIVATE, gio::Cancellable::NONE) {
                    Ok(_) => pane.reveal(&name),
                    Err(err) => {
                        if let Some(window) = weak.upgrade() {
                            window.toast(err.message());
                        }
                    }
                }
            });
        });
        self.add_pane("properties", &[], |w, pane| {
            let mut files = pane.selected_files();
            if files.is_empty() {
                files.push(pane.location());
            }
            dialogs::properties(&w.window, files);
        });
        self.add_pane("terminal", &["F4"], |w, pane| {
            let selected = pane.selected();
            let dir = match selected.as_slice() {
                [only] if item::is_folder(only) => item::target(only),
                _ => None,
            }
            .unwrap_or_else(|| pane.location());
            w.open_terminal(&dir);
        });
        self.add_pane("copy-path", &["<Control><Shift>c"], |w, pane| {
            let mut files = pane.selected_files();
            if files.is_empty() {
                files.push(pane.location());
            }
            let text: Vec<String> = files.iter().map(|f| f.parse_name().to_string()).collect();
            clip::put_text(&w.window, &text.join("\n"));
            w.toast("Pfad kopiert");
        });
        self.add_pane("bookmark", &["<Control>b"], |w, pane| {
            let selected = pane.selected();
            let target = match selected.as_slice() {
                [only] if item::is_folder(only) => item::target(only),
                _ => None,
            }
            .unwrap_or_else(|| pane.location());
            sidebar::add_bookmark(&target);
            w.toast(&format!("„{}“ zu den Lesezeichen hinzugefügt", title(&target)));
        });
        self.add_pane("compress", &[], |w, pane| {
            let files = pane.selected_files();
            let Some(dir) = pane.location().path() else {
                w.toast("Archive lassen sich nur in lokalen Ordnern erstellen");
                return;
            };
            let names: Vec<String> = files
                .iter()
                .filter_map(|f| f.basename())
                .map(|n| n.to_string_lossy().into_owned())
                .collect();
            if names.is_empty() {
                return;
            }
            let stem = if names.len() == 1 { names[0].clone() } else { "Archiv".into() };
            let initial = item::free_name(&pane.location(), &format!("{stem}.zip"));
            let (weak, pane) = (w.me.clone(), pane.clone());
            dialogs::ask_name(&w.window, "Komprimieren (.zip, .tar.gz, .tar.xz, .7z)", "Erstellen", &initial, pane.location(), None, move |archive| {
                let Some(window) = weak.upgrade() else { return };
                let (weak, pane) = (window.me.clone(), pane.clone());
                window.ops.compress(dir.clone(), names.clone(), archive.clone(), move |result| {
                    match result {
                        Ok(()) => pane.reveal(&archive),
                        Err(message) => {
                            if let Some(window) = weak.upgrade() {
                                window.toast(&message);
                            }
                        }
                    }
                });
            });
        });
        self.add_pane("extract", &[], |w, pane| {
            let selected = pane.selected();
            let [info] = selected.as_slice() else { return };
            let (Some(archive), Some(dir)) = (item::file(info).and_then(|f| f.path()), pane.location().path()) else {
                w.toast("Archive lassen sich nur in lokalen Ordnern entpacken");
                return;
            };
            let name = info.name().to_string_lossy().into_owned();
            let stem = name
                .find(".tar.")
                .or_else(|| name.rfind('.').filter(|&i| i > 0))
                .map_or(name.as_str(), |i| &name[..i])
                .to_owned();
            let folder = item::free_name(&pane.location(), &stem);
            let (weak, pane) = (w.me.clone(), pane.clone());
            w.ops.extract(archive, dir.join(&folder), move |result| match result {
                Ok(()) => pane.reveal(&folder),
                Err(message) => {
                    if let Some(window) = weak.upgrade() {
                        window.toast(&message);
                    }
                }
            });
        });
        self.add_pane("restore", &[], |w, pane| {
            let items: Vec<(gio::File, std::path::PathBuf)> = pane
                .selected()
                .iter()
                .filter_map(|info| {
                    let original = info.attribute_byte_string("trash::orig-path")?;
                    Some((item::file(info)?, std::path::PathBuf::from(original.as_str())))
                })
                .collect();
            let weak = w.me.clone();
            w.ops.restore(items, move |progress| {
                if let Some(window) = weak.upgrade() {
                    window.report(progress, "wiederhergestellt");
                }
            });
        });
        self.add("undo", &[], |w| {
            let originals = w.last_trashed.take();
            if originals.is_empty() {
                w.toast("Nichts zum Rückgängigmachen");
                return;
            }
            w.undo_trash(originals);
        });
        self.add("empty-trash", &[], |w| {
            let weak = w.me.clone();
            dialogs::confirm(&w.window, "Papierkorb leeren?", "Alle Objekte im Papierkorb werden endgültig gelöscht.", "Leeren", move || {
                let Some(window) = weak.upgrade() else { return };
                let weak = window.me.clone();
                window.ops.empty_trash(move |progress| {
                    if let Some(window) = weak.upgrade() {
                        window.report(progress, "gelöscht");
                    }
                });
            });
        });
    }

}
