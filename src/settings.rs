//! Settings of the file manager, stored in ~/.config/aco-files/settings.ini.
//!
//! One `Settings` object is shared by every window; changing a value saves the
//! file and tells all open panes, so a change applies everywhere at once.

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use gtk::glib;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Grid,
    List,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SortKey {
    Name,
    Size,
    Type,
    Modified,
}

/// Which files get preview images.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Thumbnails {
    /// Only files on this computer (no network traffic for previews).
    Local,
    All,
    Off,
}

#[derive(Clone, Debug)]
pub struct Config {
    pub show_hidden: bool,
    pub view: View,
    pub sort: SortKey,
    pub descending: bool,
    pub folders_first: bool,
    pub single_click: bool,
    pub confirm_trash: bool,
    pub thumbnails: Thumbnails,
    /// 0 (small) to 3 (large).
    pub zoom: u32,
    /// Terminal started by "Open terminal here" (a program name, no shell).
    pub terminal: String,
    /// Folder of a new window; empty means the home folder.
    pub start_folder: String,
    pub show_sidebar: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            show_hidden: false,
            view: View::Grid,
            sort: SortKey::Name,
            descending: false,
            folders_first: true,
            single_click: false,
            confirm_trash: false,
            thumbnails: Thumbnails::Local,
            zoom: 1,
            terminal: "kitty".into(),
            start_folder: String::new(),
            show_sidebar: true,
        }
    }
}

pub const MAX_ZOOM: u32 = 3;
const GROUP: &str = "files";

impl Config {
    fn path() -> PathBuf {
        glib::user_config_dir().join("aco-files").join("settings.ini")
    }

    fn load() -> Self {
        let mut config = Self::default();
        let file = glib::KeyFile::new();
        if file
            .load_from_file(Self::path(), glib::KeyFileFlags::NONE)
            .is_err()
        {
            return config;
        }
        let flag = |key: &str, value: &mut bool| {
            if let Ok(v) = file.boolean(GROUP, key) {
                *value = v;
            }
        };
        flag("show-hidden", &mut config.show_hidden);
        flag("descending", &mut config.descending);
        flag("folders-first", &mut config.folders_first);
        flag("single-click", &mut config.single_click);
        flag("confirm-trash", &mut config.confirm_trash);
        flag("show-sidebar", &mut config.show_sidebar);
        let text = |key: &str| file.string(GROUP, key).ok().map(|s| s.to_string());
        config.view = match text("view").as_deref() {
            Some("list") => View::List,
            _ => View::Grid,
        };
        config.sort = match text("sort").as_deref() {
            Some("size") => SortKey::Size,
            Some("type") => SortKey::Type,
            Some("modified") => SortKey::Modified,
            _ => SortKey::Name,
        };
        config.thumbnails = match text("thumbnails").as_deref() {
            Some("all") => Thumbnails::All,
            Some("off") => Thumbnails::Off,
            _ => Thumbnails::Local,
        };
        if let Ok(zoom) = file.integer(GROUP, "zoom") {
            config.zoom = (zoom.max(0) as u32).min(MAX_ZOOM);
        }
        if let Some(terminal) = text("terminal").filter(|t| !t.trim().is_empty()) {
            config.terminal = terminal.trim().to_owned();
        }
        if let Some(start) = text("start-folder") {
            config.start_folder = start;
        }
        config
    }

    fn save(&self) {
        let file = glib::KeyFile::new();
        file.set_boolean(GROUP, "show-hidden", self.show_hidden);
        file.set_string(GROUP, "view", self.view.name());
        file.set_string(GROUP, "sort", self.sort.name());
        file.set_boolean(GROUP, "descending", self.descending);
        file.set_boolean(GROUP, "folders-first", self.folders_first);
        file.set_boolean(GROUP, "single-click", self.single_click);
        file.set_boolean(GROUP, "confirm-trash", self.confirm_trash);
        file.set_string(GROUP, "thumbnails", self.thumbnails.name());
        file.set_integer(GROUP, "zoom", self.zoom as i32);
        file.set_string(GROUP, "terminal", &self.terminal);
        file.set_string(GROUP, "start-folder", &self.start_folder);
        file.set_boolean(GROUP, "show-sidebar", self.show_sidebar);
        let path = Self::path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Err(err) = file.save_to_file(&path) {
            eprintln!("aco-files: cannot save {}: {err}", path.display());
        }
    }

    /// Icon size of the grid view in pixels.
    pub fn grid_icon_size(&self) -> i32 {
        [48, 64, 96, 128][self.zoom.min(MAX_ZOOM) as usize]
    }

    /// Icon size of the list view in pixels.
    pub fn list_icon_size(&self) -> i32 {
        [16, 24, 32, 48][self.zoom.min(MAX_ZOOM) as usize]
    }
}

impl View {
    pub fn name(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::List => "list",
        }
    }
}

impl SortKey {
    pub fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Size => "size",
            Self::Type => "type",
            Self::Modified => "modified",
        }
    }

    pub fn from_name(name: &str) -> Self {
        match name {
            "size" => Self::Size,
            "type" => Self::Type,
            "modified" => Self::Modified,
            _ => Self::Name,
        }
    }
}

impl Thumbnails {
    pub fn name(self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::All => "all",
            Self::Off => "off",
        }
    }
}

type Listener = Box<dyn Fn(&Config) -> bool>;

pub struct Settings {
    config: RefCell<Config>,
    listeners: RefCell<Vec<Listener>>,
}

pub type Shared = Rc<Settings>;

impl Settings {
    pub fn load() -> Shared {
        Rc::new(Self {
            config: RefCell::new(Config::load()),
            listeners: RefCell::default(),
        })
    }

    /// A copy of the current values.
    pub fn get(&self) -> Config {
        self.config.borrow().clone()
    }

    /// Change values, save them and tell every listener.
    pub fn update(&self, change: impl FnOnce(&mut Config)) {
        change(&mut self.config.borrow_mut());
        let config = self.get();
        config.save();
        let mut listeners = std::mem::take(&mut *self.listeners.borrow_mut());
        listeners.retain(|listener| listener(&config));
        let mut current = self.listeners.borrow_mut();
        listeners.append(&mut current);
        *current = listeners;
    }

    /// Call `listener` after every change; it returns false once its owner is gone.
    pub fn connect(&self, listener: impl Fn(&Config) -> bool + 'static) {
        self.listeners.borrow_mut().push(Box::new(listener));
    }
}
