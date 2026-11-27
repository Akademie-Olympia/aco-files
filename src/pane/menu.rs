//! Context menus of a folder view and dropping files into it.

use adw::prelude::*;
use gtk::{gdk, gio, graphene};

use super::Pane;
use crate::item;

impl Pane {
    // ---- menus and drag and drop -------------------------------------------

    /// The context menu at (x, y) of `widget`: for the selection, or for the
    /// folder itself when nothing is selected.
    pub fn popup(&self, widget: &gtk::Widget, x: f64, y: f64) {
        let point = widget
            .compute_point(&self.root, &graphene::Point::new(x as f32, y as f32))
            .unwrap_or_else(|| graphene::Point::new(x as f32, y as f32));
        self.menu.set_menu_model(Some(&self.context_menu()));
        self.menu
            .set_pointing_to(Some(&gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1)));
        self.menu.popup();
    }

    /// The context menu from the keyboard (Menu key, Shift+F10).
    pub fn popup_at_selection(&self) {
        let width = self.root.width() as f64;
        self.popup(self.root.upcast_ref(), width / 3.0, 48.0);
    }

    fn context_menu(&self) -> gio::Menu {
        let menu = gio::Menu::new();
        let section = |items: &[(&str, &str)]| {
            let part = gio::Menu::new();
            for (label, action) in items {
                part.append(Some(label), Some(action));
            }
            part
        };
        let selected = self.selected();
        if self.in_trash() {
            if selected.is_empty() {
                menu.append_section(None, &section(&[("Papierkorb leeren", "win.empty-trash")]));
            } else {
                menu.append_section(
                    None,
                    &section(&[
                        ("Wiederherstellen", "win.restore"),
                        ("Endgültig löschen", "win.delete"),
                    ]),
                );
                menu.append_section(None, &section(&[("Eigenschaften", "win.properties")]));
            }
            return menu;
        }
        if selected.is_empty() {
            menu.append_section(
                None,
                &section(&[
                    ("Neuer Ordner …", "win.new-folder"),
                    ("Neue Datei …", "win.new-file"),
                    ("Einfügen", "win.paste"),
                ]),
            );
            menu.append_section(
                None,
                &section(&[
                    ("Alles auswählen", "win.select-all"),
                    ("Versteckte Dateien anzeigen", "win.show-hidden"),
                    ("Zu Lesezeichen hinzufügen", "win.bookmark"),
                ]),
            );
            menu.append_section(
                None,
                &section(&[
                    ("Terminal hier öffnen", "win.terminal"),
                    ("Aktualisieren", "win.reload"),
                    ("Eigenschaften", "win.properties"),
                ]),
            );
            return menu;
        }
        let folder = selected.len() == 1 && item::is_folder(&selected[0]);
        let mut open = vec![("Öffnen", "win.open")];
        if folder {
            open.push(("In neuem Tab öffnen", "win.open-tab"));
        } else {
            open.push(("Öffnen mit …", "win.open-with"));
        }
        menu.append_section(None, &section(&open));
        let mut clipboard = vec![
            ("Ausschneiden", "win.cut"),
            ("Kopieren", "win.copy"),
        ];
        if folder {
            clipboard.push(("In diesen Ordner einfügen", "win.paste-into"));
        }
        clipboard.push(("Duplizieren", "win.duplicate"));
        menu.append_section(None, &section(&clipboard));
        let mut edit = vec![("Umbenennen …", "win.rename")];
        edit.push(("In den Papierkorb", "win.trash"));
        edit.push(("Endgültig löschen", "win.delete"));
        menu.append_section(None, &section(&edit));
        let mut archive = vec![("Komprimieren …", "win.compress")];
        if selected.len() == 1 && item::is_archive(&selected[0]) {
            archive.push(("Hier entpacken", "win.extract"));
        }
        menu.append_section(None, &section(&archive));
        let mut more = vec![("Pfad kopieren", "win.copy-path")];
        if folder {
            more.push(("Terminal hier öffnen", "win.terminal"));
        }
        more.push(("Eigenschaften", "win.properties"));
        menu.append_section(None, &section(&more));
        menu
    }

    /// Files dropped into `dest`: hand them to the window's operations.
    pub(super) fn dropped(&self, files: Vec<gio::File>, dest: gio::File, action: gdk::DragAction) -> bool {
        if files.is_empty() || files.iter().all(|f| f.parent().is_some_and(|p| p.equal(&dest))) {
            return false;
        }
        let action = if action == gdk::DragAction::MOVE {
            "win.drop-move"
        } else {
            "win.drop-copy"
        };
        let uris: Vec<String> = files.iter().map(|f| f.uri().to_string()).collect();
        let mut arguments = vec![dest.uri().to_string()];
        arguments.extend(uris);
        self.root
            .activate_action(action, Some(&arguments.to_variant()))
            .is_ok()
    }
}
