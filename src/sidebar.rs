//! The sidebar: places, bookmarks, drives and network.
//!
//! Drives come from `gio::VolumeMonitor` (USB sticks, disks, phones, mounted
//! network shares) and update by themselves. Bookmarks are the GTK bookmarks
//! file, shared with every GTK file dialog.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use aco_common::tr;
use adw::prelude::*;
use gtk::{gio, glib};

#[derive(Clone)]
enum Target {
    File(gio::File),
    Volume(gio::Volume),
    Connect,
}

type Open = Rc<dyn Fn(gio::File)>;

pub struct Sidebar {
    pub root: gtk::ScrolledWindow,
    lists: Vec<gtk::ListBox>,
    places: gtk::ListBox,
    bookmarks: gtk::ListBox,
    bookmarks_title: gtk::Label,
    devices: gtk::ListBox,
    devices_title: gtk::Label,
    network: gtk::ListBox,
    rows: RefCell<Vec<(gtk::ListBoxRow, Target)>>,
    monitor: gio::VolumeMonitor,
    open: Open,
    _bookmark_monitor: Option<gio::FileMonitor>,
}

pub fn bookmarks_file() -> PathBuf {
    glib::user_config_dir().join("gtk-3.0").join("bookmarks")
}

/// Bookmarks as (URI, label).
pub fn read_bookmarks() -> Vec<(String, Option<String>)> {
    std::fs::read_to_string(bookmarks_file())
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| match line.split_once(' ') {
            Some((uri, label)) => (uri.to_owned(), Some(label.to_owned())),
            None => (line.to_owned(), None),
        })
        .collect()
}

fn write_bookmarks(entries: &[(String, Option<String>)]) {
    let text: String = entries
        .iter()
        .map(|(uri, label)| match label {
            Some(label) => format!("{uri} {label}\n"),
            None => format!("{uri}\n"),
        })
        .collect();
    let path = bookmarks_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(path, text);
}

pub fn add_bookmark(file: &gio::File) {
    let mut entries = read_bookmarks();
    let uri = file.uri().to_string();
    if !entries.iter().any(|(u, _)| *u == uri) {
        entries.push((uri, None));
        write_bookmarks(&entries);
    }
}

fn remove_bookmark(uri: &str) {
    let mut entries = read_bookmarks();
    entries.retain(|(u, _)| u != uri);
    write_bookmarks(&entries);
}

fn section(title: &str) -> gtk::Label {
    let label = gtk::Label::builder().label(title).xalign(0.0).build();
    label.add_css_class("heading");
    label.add_css_class("dim-label");
    label.add_css_class("aco-nav-heading");
    label
}

fn list() -> gtk::ListBox {
    let list = gtk::ListBox::new();
    list.add_css_class("aco-navigation");
    list.set_selection_mode(gtk::SelectionMode::Single);
    list
}

impl Sidebar {
    pub fn new(open: impl Fn(gio::File) + 'static) -> Rc<Self> {
        let (places, bookmarks, devices, network) = (list(), list(), list(), list());
        let (bookmarks_title, devices_title) = (section(&tr!("Bookmarks")), section(&tr!("Drives")));
        let content = gtk::Box::new(gtk::Orientation::Vertical, 4);
        content.append(&section(&tr!("Places")));
        content.append(&places);
        content.append(&bookmarks_title);
        content.append(&bookmarks);
        content.append(&devices_title);
        content.append(&devices);
        content.append(&section(&tr!("Network")));
        content.append(&network);
        let root = gtk::ScrolledWindow::builder()
            .css_classes(["aco-rail"])
            .hscrollbar_policy(gtk::PolicyType::Never)
            .child(&content)
            .vexpand(true)
            .build();

        let watcher = gio::File::for_path(bookmarks_file())
            .monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
            .ok();
        let sidebar = Rc::new(Self {
            root,
            lists: vec![places.clone(), bookmarks.clone(), devices.clone(), network.clone()],
            places,
            bookmarks,
            bookmarks_title,
            devices,
            devices_title,
            network,
            rows: RefCell::default(),
            monitor: gio::VolumeMonitor::get(),
            open: Rc::new(open),
            _bookmark_monitor: watcher.clone(),
        });
        for list in &sidebar.lists {
            let weak = Rc::downgrade(&sidebar);
            list.connect_row_activated(move |_, row| {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.activated(row);
                }
            });
        }
        if let Some(watcher) = watcher {
            let weak = Rc::downgrade(&sidebar);
            watcher.connect_changed(move |_, _, _, _| {
                if let Some(sidebar) = weak.upgrade() {
                    sidebar.fill_bookmarks();
                }
            });
        }
        let weak = Rc::downgrade(&sidebar);
        let refresh = move || {
            if let Some(sidebar) = weak.upgrade() {
                sidebar.fill_devices();
            }
        };
        let r = refresh.clone();
        sidebar.monitor.connect_mount_added(move |_, _| r());
        let r = refresh.clone();
        sidebar.monitor.connect_mount_removed(move |_, _| r());
        let r = refresh.clone();
        sidebar.monitor.connect_mount_changed(move |_, _| r());
        let r = refresh.clone();
        sidebar.monitor.connect_volume_added(move |_, _| r());
        let r = refresh.clone();
        sidebar.monitor.connect_volume_removed(move |_, _| r());
        sidebar.monitor.connect_volume_changed(move |_, _| refresh());

        sidebar.fill_places();
        sidebar.fill_bookmarks();
        sidebar.fill_devices();
        sidebar.fill_network();
        sidebar
    }

    fn row(&self, list: &gtk::ListBox, icon: &gio::Icon, label: &str, tooltip: Option<&str>, target: Target) -> gtk::Box {
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        content.append(&gtk::Image::from_gicon(icon));
        let text = gtk::Label::builder()
            .label(label)
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        content.append(&text);
        let row = gtk::ListBoxRow::builder().child(&content).build();
        row.set_tooltip_text(tooltip);
        list.append(&row);
        self.rows.borrow_mut().push((row, target));
        content
    }

    fn clear(&self, list: &gtk::ListBox) {
        self.rows
            .borrow_mut()
            .retain(|(row, _)| row.parent().as_ref() != Some(list.upcast_ref()));
        list.remove_all();
    }

    fn fill_places(&self) {
        let themed = |name: &str| -> gio::Icon { gio::ThemedIcon::new(name).upcast() };
        let home = glib::home_dir();
        self.row(
            &self.places,
            &themed("user-home-symbolic"),
            &tr!("Home"),
            Some(&home.display().to_string()),
            Target::File(gio::File::for_path(&home)),
        );
        let folders = [
            (glib::UserDirectory::Desktop, "user-desktop-symbolic"),
            (glib::UserDirectory::Documents, "folder-documents-symbolic"),
            (glib::UserDirectory::Downloads, "folder-download-symbolic"),
            (glib::UserDirectory::Music, "folder-music-symbolic"),
            (glib::UserDirectory::Pictures, "folder-pictures-symbolic"),
            (glib::UserDirectory::Videos, "folder-videos-symbolic"),
        ];
        for (kind, icon) in folders {
            let Some(path) = glib::user_special_dir(kind) else { continue };
            if path == home || !path.is_dir() {
                continue;
            }
            let label = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            self.row(&self.places, &themed(icon), &label, Some(&path.display().to_string()), Target::File(gio::File::for_path(&path)));
        }
        let schemes = gio::Vfs::default().supported_uri_schemes();
        let supports = |scheme: &str| schemes.iter().any(|s| s == scheme);
        if supports("recent") {
            self.row(&self.places, &themed("document-open-recent-symbolic"), &tr!("Recent"), None, Target::File(gio::File::for_uri("recent:///")));
        }
        if supports("trash") {
            self.row(&self.places, &themed("user-trash-symbolic"), &tr!("Trash"), None, Target::File(gio::File::for_uri("trash:///")));
        }
        self.row(&self.places, &themed("drive-harddisk-symbolic"), &tr!("Computer"), Some("/"), Target::File(gio::File::for_path("/")));
    }

    fn fill_bookmarks(self: &Rc<Self>) {
        self.clear(&self.bookmarks);
        let entries = read_bookmarks();
        self.bookmarks_title.set_visible(!entries.is_empty());
        self.bookmarks.set_visible(!entries.is_empty());
        for (uri, label) in entries {
            let file = gio::File::for_uri(&uri);
            let label = label.unwrap_or_else(|| {
                file.basename()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| uri.clone())
            });
            let icon: gio::Icon = if file.is_native() {
                gio::ThemedIcon::new("folder-symbolic").upcast()
            } else {
                gio::ThemedIcon::new("folder-remote-symbolic").upcast()
            };
            let content = self.row(&self.bookmarks, &icon, &label, Some(&file.parse_name()), Target::File(file));
            let remove = aco_common::icon_button("list-remove-symbolic", &tr!("Remove bookmark"));
            remove.add_css_class("flat");
            remove.add_css_class("sidebar-button");
            remove.connect_clicked(move |_| remove_bookmark(&uri));
            content.append(&remove);
        }
    }

    fn fill_devices(self: &Rc<Self>) {
        self.clear(&self.devices);
        let mut count = 0;
        for mount in self.monitor.mounts() {
            if mount.is_shadowed() {
                continue;
            }
            let root = mount.root();
            let content = self.row(&self.devices, &mount.symbolic_icon(), &mount.name(), Some(&root.parse_name()), Target::File(root));
            if mount.can_eject() || mount.can_unmount() {
                let eject = aco_common::icon_button("media-eject-symbolic", &tr!("Eject"));
                eject.add_css_class("flat");
                eject.add_css_class("sidebar-button");
                let window = self.root.clone();
                eject.connect_clicked(move |_| unmount(&mount, &window));
                content.append(&eject);
            }
            count += 1;
        }
        for volume in self.monitor.volumes() {
            if volume.get_mount().is_some() || !volume.can_mount() {
                continue;
            }
            self.row(&self.devices, &volume.symbolic_icon(), &volume.name(), None, Target::Volume(volume));
            count += 1;
        }
        self.devices_title.set_visible(count > 0);
        self.devices.set_visible(count > 0);
    }

    fn fill_network(&self) {
        let schemes = gio::Vfs::default().supported_uri_schemes();
        if schemes.iter().any(|s| s == "network") {
            self.row(
                &self.network,
                &gio::ThemedIcon::new("network-workgroup-symbolic").upcast(),
                &tr!("Browse the network"),
                None,
                Target::File(gio::File::for_uri("network:///")),
            );
        }
        self.row(
            &self.network,
            &gio::ThemedIcon::new("network-server-symbolic").upcast(),
            &tr!("Connect to server …"),
            Some(&tr!("smb://, sftp://, ftp://, dav:// (Ctrl+Shift+K)")),
            Target::Connect,
        );
    }

    fn activated(&self, row: &gtk::ListBoxRow) {
        let target = self
            .rows
            .borrow()
            .iter()
            .find(|(r, _)| r == row)
            .map(|(_, t)| t.clone());
        match target {
            Some(Target::File(file)) => (self.open)(file),
            Some(Target::Volume(volume)) => self.mount(volume),
            Some(Target::Connect) => {
                let _ = self.root.activate_action("win.connect", None);
            }
            None => {}
        }
    }

    fn mount(&self, volume: gio::Volume) {
        let window = self.root.root().and_downcast::<gtk::Window>();
        let operation = gtk::MountOperation::new(window.as_ref());
        let open = self.open.clone();
        let widget = self.root.clone();
        volume.clone().mount(
            gio::MountMountFlags::NONE,
            Some(&operation),
            gio::Cancellable::NONE,
            move |result| match result {
                Ok(()) => {
                    if let Some(mount) = volume.get_mount() {
                        open(mount.root());
                    }
                }
                Err(err) => aco_common::toast(&widget, err.message()),
            },
        );
    }

    /// Highlight the row of `location` (or none).
    pub fn select(&self, location: &gio::File) {
        let rows = self.rows.borrow();
        let found = rows.iter().find(|(_, target)| matches!(target, Target::File(f) if f.equal(location)));
        for list in &self.lists {
            list.unselect_all();
        }
        if let Some((row, _)) = found {
            if let Some(list) = row.parent().and_downcast::<gtk::ListBox>() {
                list.select_row(Some(row));
            }
        }
    }
}

fn unmount(mount: &gio::Mount, widget: &gtk::ScrolledWindow) {
    let window = widget.root().and_downcast::<gtk::Window>();
    let operation = gtk::MountOperation::new(window.as_ref());
    let widget = widget.clone();
    let done = move |result: Result<(), glib::Error>| match result {
        Ok(()) => aco_common::toast(&widget, &tr!("Can be removed safely")),
        Err(err) => aco_common::toast(&widget, err.message()),
    };
    if mount.can_eject() {
        mount.eject_with_operation(gio::MountUnmountFlags::NONE, Some(&operation), gio::Cancellable::NONE, done);
    } else {
        mount.unmount_with_operation(gio::MountUnmountFlags::NONE, Some(&operation), gio::Cancellable::NONE, done);
    }
}
