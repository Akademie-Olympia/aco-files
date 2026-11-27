//! The path in the header bar: one button per folder level, or a text field
//! for typing a location (Ctrl+L), which also takes network addresses.

use std::cell::RefCell;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, gio, glib};

use crate::item;

type Navigate = Rc<dyn Fn(gio::File)>;

pub struct PathBar {
    pub root: gtk::Stack,
    buttons: gtk::Box,
    scroller: gtk::ScrolledWindow,
    entry: gtk::Entry,
    location: RefCell<Option<gio::File>>,
    navigate: Navigate,
}

impl PathBar {
    pub fn new(navigate: impl Fn(gio::File) + 'static) -> Rc<Self> {
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        buttons.add_css_class("pathbar");
        let scroller = gtk::ScrolledWindow::builder()
            .vscrollbar_policy(gtk::PolicyType::Never)
            .hscrollbar_policy(gtk::PolicyType::External)
            .child(&buttons)
            .build();
        scroller.hadjustment().connect_page_size_notify(scroll_to_current);
        let entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("Ort, z. B. ~/Dokumente, /etc, smb://server/freigabe, sftp://host/")
            .input_purpose(gtk::InputPurpose::Url)
            .build();
        let root = gtk::Stack::builder()
            .hhomogeneous(false)
            .hexpand(true)
            .build();
        root.add_named(&scroller, Some("buttons"));
        root.add_named(&entry, Some("entry"));
        let bar = Rc::new(Self {
            root,
            buttons,
            scroller,
            entry,
            location: RefCell::default(),
            navigate: Rc::new(navigate),
        });
        bar.connect_entry();
        bar
    }

    fn connect_entry(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.entry.connect_activate(move |entry| {
            let Some(bar) = weak.upgrade() else { return };
            if let Some(file) = parse(&entry.text()) {
                (bar.navigate)(file);
            }
            bar.show_buttons();
        });
        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            if key == gdk::Key::Escape {
                if let Some(bar) = weak.upgrade() {
                    bar.show_buttons();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.entry.add_controller(keys);
        let focus = gtk::EventControllerFocus::new();
        let weak = Rc::downgrade(self);
        focus.connect_leave(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.show_buttons();
            }
        });
        self.entry.add_controller(focus);
    }

    fn show_buttons(&self) {
        self.root.set_visible_child_name("buttons");
        // Measure the breadcrumb contents before revealing the current folder.
        self.scroller.add_tick_callback(move |scroller, _| {
            let adjustment = scroller.hadjustment();
            glib::idle_add_local_once(move || scroll_to_current(&adjustment));
            glib::ControlFlow::Break
        });
    }

    /// Switch to the text field with the current location selected.
    pub fn edit(&self) {
        let text = self
            .location
            .borrow()
            .as_ref()
            .map(item::location_text)
            .unwrap_or_default();
        self.entry.set_text(&text);
        self.root.set_visible_child_name("entry");
        self.entry.grab_focus();
        self.entry.select_region(0, -1);
    }

    pub fn set_location(&self, file: &gio::File) {
        self.location.replace(Some(file.clone()));
        while let Some(child) = self.buttons.first_child() {
            self.buttons.remove(&child);
        }
        let home = gio::File::for_path(glib::home_dir());
        let mut levels = Vec::new();
        let mut current = Some(file.clone());
        while let Some(level) = current {
            let at_home = level.equal(&home);
            current = if at_home { None } else { level.parent() };
            levels.push((level, at_home));
        }
        levels.reverse();
        let last = levels.len().saturating_sub(1);
        for (index, (level, at_home)) in levels.into_iter().enumerate() {
            if index > 0 {
                let separator = gtk::Label::new(Some("/"));
                separator.add_css_class("dim-label");
                self.buttons.append(&separator);
            }
            let button = gtk::Button::new();
            button.add_css_class("flat");
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            if at_home {
                content.append(&gtk::Image::from_icon_name("user-home-symbolic"));
            }
            let label = level_label(&level, at_home);
            if !label.is_empty() {
                content.append(&gtk::Label::new(Some(&label)));
            }
            button.set_child(Some(&content));
            if index == last {
                button.add_css_class("current");
            }
            let navigate = self.navigate.clone();
            button.connect_clicked(move |_| navigate(level.clone()));
            self.buttons.append(&button);
        }
        self.show_buttons();
    }
}

fn scroll_to_current(adjustment: &gtk::Adjustment) {
    adjustment.set_value(adjustment.upper() - adjustment.page_size());
}

fn level_label(file: &gio::File, at_home: bool) -> String {
    if at_home {
        return "Persönlicher Ordner".into();
    }
    if file.parent().is_none() {
        return match file.uri_scheme().as_deref() {
            Some("file") => "Rechner".into(),
            Some("trash") => "Papierkorb".into(),
            Some("recent") => "Zuletzt verwendet".into(),
            Some("network") => "Netzwerk".into(),
            _ => glib::Uri::parse(&file.uri(), glib::UriFlags::NONE)
                .ok()
                .and_then(|uri| uri.host().map(|h| h.to_string()))
                .unwrap_or_else(|| file.uri().to_string()),
        };
    }
    file.basename()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// "~", "~/x", absolute paths and URIs (smb://, sftp://, ...).
pub fn parse(text: &str) -> Option<gio::File> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if text == "~" {
        return Some(gio::File::for_path(glib::home_dir()));
    }
    if let Some(rest) = text.strip_prefix("~/") {
        return Some(gio::File::for_path(glib::home_dir().join(rest)));
    }
    Some(gio::File::for_parse_name(text))
}
