//! A file manager window: sidebar, tabs (one `Pane` each), path bar,
//! search, status bar, the progress of file operations and every action
//! with its keyboard shortcut.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use aco_common::tr;
use adw::prelude::*;
use gtk::{gio, glib};

use crate::archive;
use crate::dialogs;
use crate::item;
use crate::ops::{Conflict, Kind, Ops, Progress};
use crate::pane::{Change, Pane};
use crate::pathbar::PathBar;
use crate::settings::{Config, Shared, SortKey, View, MAX_ZOOM};
use crate::sidebar::{self, Sidebar};
use crate::clip;

thread_local! {
    /// Open windows; a window removes itself when it closes.
    static WINDOWS: RefCell<Vec<Rc<Window>>> = RefCell::default();
}

pub struct Window {
    pub window: adw::ApplicationWindow,
    app: adw::Application,
    settings: Shared,
    tabs: adw::TabView,
    panes: RefCell<Vec<(adw::TabPage, Rc<Pane>)>>,
    pathbar: Rc<PathBar>,
    sidebar: Rc<Sidebar>,
    split: adw::OverlaySplitView,
    back: gtk::Button,
    forward: gtk::Button,
    up: gtk::Button,
    view_button: gtk::Button,
    search_bar: gtk::SearchBar,
    search_entry: gtk::SearchEntry,
    recursive: gtk::ToggleButton,
    status: gtk::Label,
    free: gtk::Label,
    ops: Rc<Ops>,
    /// Originals of the last "move to trash", for Ctrl+Z.
    last_trashed: RefCell<Vec<std::path::PathBuf>>,
    me: Weak<Window>,
}

/// The folder a new window starts in.
pub fn start_folder(config: &Config) -> gio::File {
    let start = config.start_folder.trim();
    if !start.is_empty() {
        if let Some(file) = crate::pathbar::parse(start) {
            return file;
        }
    }
    gio::File::for_path(glib::home_dir())
}

/// The window with the focus, if any.
pub fn active(app: &adw::Application) -> Option<Rc<Window>> {
    let active = app.active_window()?;
    WINDOWS.with_borrow(|windows| {
        windows
            .iter()
            .find(|w| w.window.upcast_ref::<gtk::Window>() == &active)
            .cloned()
    })
}

impl Window {
    /// A new window with one tab per location; `select` names a file to
    /// select in the first tab.
    pub fn open(app: &adw::Application, settings: &Shared, locations: &[gio::File], select: Option<String>) -> Rc<Self> {
        let window = Self::build(app, settings);
        let first = locations
            .first()
            .cloned()
            .unwrap_or_else(|| start_folder(&settings.get()));
        window.add_tab(first, true);
        for location in locations.iter().skip(1) {
            window.add_tab(location.clone(), false);
        }
        if let (Some(name), Some(pane)) = (select, window.pane()) {
            pane.reveal(&name);
        }
        window.window.present();
        WINDOWS.with_borrow_mut(|windows| windows.push(window.clone()));
        window
    }

    fn build(app: &adw::Application, settings: &Shared) -> Rc<Self> {
        let config = settings.get();
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title(tr!("Files"))
            .default_width(1100)
            .default_height(700)
            .width_request(360)
            .height_request(300)
            .build();
        window.add_css_class("aco-files");
        window.add_css_class("aco-workspace");

        let tabs = adw::TabView::new();
        let tab_bar = adw::TabBar::builder().view(&tabs).autohide(true).build();
        let ops = Ops::new();
        let back = aco_common::icon_button("go-previous-symbolic", &tr!("Back (Alt+Left)"));
        let forward = aco_common::icon_button("go-next-symbolic", &tr!("Forward (Alt+Right)"));
        back.set_action_name(Some("win.back"));
        forward.set_action_name(Some("win.forward"));
        let up = aco_common::icon_button("go-up-symbolic", &tr!("Parent folder (Alt+Up)"));
        up.set_action_name(Some("win.up"));
        let edit_location =
            aco_common::icon_button("document-edit-symbolic", &tr!("Type an address (Ctrl+L)"));
        edit_location.set_action_name(Some("win.location"));
        let view_button = aco_common::icon_button("view-list-symbolic", &tr!("Switch the view (Ctrl+1 / Ctrl+2)"));
        view_button.set_action_name(Some("win.toggle-view"));
        let search_toggle = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text(tr!("Search (Ctrl+F)"))
            .build();
        let menu = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&primary_menu())
            .primary(true)
            .tooltip_text(tr!("Main menu"))
            .build();

        let split = adw::OverlaySplitView::builder()
            .show_sidebar(config.show_sidebar)
            .min_sidebar_width(200.0)
            .max_sidebar_width(260.0)
            .build();
        let sidebar_toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text(tr!("Sidebar (F9)"))
            .build();
        split
            .bind_property("show-sidebar", &sidebar_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();

        let me_cell: Rc<RefCell<Weak<Window>>> = Rc::default();
        let navigate = {
            let me = me_cell.clone();
            move |file: gio::File| {
                if let Some(pane) = me.borrow().upgrade().and_then(|w| w.pane()) {
                    pane.open(file);
                }
            }
        };
        let pathbar = PathBar::new(navigate.clone());
        let sidebar = Sidebar::new(navigate);

        // One slim bar: navigation, the path (it fills the middle), then search,
        // view, new and the menu.
        let header = adw::HeaderBar::builder()
            .css_classes(["aco-titlebar", "aco-files-header"])
            .centering_policy(adw::CenteringPolicy::Loose)
            .build();
        let new_items = gio::Menu::new();
        new_items.append(Some(&tr!("New folder …")), Some("win.new-folder"));
        new_items.append(Some(&tr!("New empty file …")), Some("win.new-file"));
        new_items.append(Some(&tr!("New tab")), Some("win.new-tab"));
        let create = gtk::MenuButton::builder()
            .icon_name("list-add-symbolic")
            .tooltip_text(tr!("New folder, file or tab"))
            .menu_model(&new_items)
            .build();
        let address = gtk::Box::new(gtk::Orientation::Horizontal, 2);
        address.add_css_class("aco-address");
        address.set_hexpand(true);
        address.append(&pathbar.root);
        address.append(&edit_location);
        let navigation = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        navigation.append(&back);
        navigation.append(&forward);
        navigation.append(&up);
        header.pack_start(&sidebar_toggle);
        header.pack_start(&navigation);
        header.set_title_widget(Some(&address));
        header.pack_end(&menu);
        header.pack_end(&create);
        header.pack_end(&view_button);
        header.pack_end(&search_toggle);

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text(tr!("Filter this folder"))
            .hexpand(true)
            .build();
        let recursive = gtk::ToggleButton::builder()
            .label(tr!("Subfolders"))
            .tooltip_text(tr!("Also search all subfolders"))
            .build();
        let search_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        search_box.append(&search_entry);
        search_box.append(&recursive);
        let search_bar = gtk::SearchBar::builder().child(&search_box).build();
        search_bar.connect_entry(&search_entry);
        search_bar.set_key_capture_widget(Some(&window));
        search_bar
            .bind_property("search-mode-enabled", &search_toggle, "active")
            .bidirectional()
            .sync_create()
            .build();

        let status = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .build();
        let free = gtk::Label::new(None);
        for label in [&status, &free] {
            label.add_css_class("caption");
            label.add_css_class("dim-label");
        }
        let status_bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        status_bar.add_css_class("aco-statusbar");
        status_bar.append(&status);
        status_bar.append(&free);
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bottom.append(&ops.root);
        bottom.append(&status_bar);

        let content = adw::ToolbarView::new();
        content.add_top_bar(&tab_bar);
        content.add_top_bar(&search_bar);
        content.set_content(Some(&tabs));
        content.add_bottom_bar(&bottom);

        split.set_sidebar(Some(&sidebar.root));
        split.set_content(Some(&content));
        let layout = adw::ToolbarView::new();
        layout.add_top_bar(&header);
        layout.set_content(Some(&aco_common::toast_overlay(&split)));
        window.set_content(Some(&layout));

        // Narrow windows: the sidebar floats over the content.
        if let Ok(condition) = adw::BreakpointCondition::parse("max-width: 640sp") {
            let breakpoint = adw::Breakpoint::new(condition);
            breakpoint.add_setter(&split, "collapsed", Some(&true.to_value()));
            window.add_breakpoint(breakpoint);
        }

        let this = Rc::new_cyclic(|me: &Weak<Window>| Window {
            window,
            app: app.clone(),
            settings: settings.clone(),
            tabs,
            panes: RefCell::default(),
            pathbar,
            sidebar,
            split,
            back,
            forward,
            up,
            view_button,
            search_bar,
            search_entry,
            recursive,
            status,
            free,
            ops,
            last_trashed: RefCell::default(),
            me: me.clone(),
        });
        me_cell.replace(Rc::downgrade(&this));
        this.connect_signals();
        this.add_actions(&config);
        this.add_file_shortcuts();
        this.apply(&config);
        let weak = Rc::downgrade(&this);
        settings.connect(move |config| match weak.upgrade() {
            Some(window) => {
                window.apply(config);
                true
            }
            None => false,
        });
        this
    }

    /// File shortcuts in the bubble phase: text fields handle Ctrl+C/V/X and
    /// Delete themselves first, every other key reaches the files.
    fn add_file_shortcuts(&self) {
        let shortcuts = gtk::ShortcutController::new();
        shortcuts.set_propagation_phase(gtk::PropagationPhase::Bubble);
        for (trigger, action) in [
            ("<Control>c", "win.copy"),
            ("<Control>x", "win.cut"),
            ("<Control>v", "win.paste"),
            ("<Control>d", "win.duplicate"),
            ("<Control>a", "win.select-all"),
            ("<Control>z", "win.undo"),
            ("KP_Delete", "win.trash"),
            ("Delete", "win.trash"),
            ("<Shift>Delete", "win.delete"),
            ("F2", "win.rename"),
            ("<Alt>Return", "win.properties"),
            ("BackSpace", "win.up"),
            ("Menu", "win.context-menu"),
            ("<Shift>F10", "win.context-menu"),
        ] {
            shortcuts.add_shortcut(gtk::Shortcut::new(
                gtk::ShortcutTrigger::parse_string(trigger),
                Some(gtk::NamedAction::new(action)),
            ));
        }
        self.window.add_controller(shortcuts);
    }

    fn connect_signals(self: &Rc<Self>) {
        let weak = self.me.clone();
        self.tabs.connect_selected_page_notify(move |_| {
            if let Some(window) = weak.upgrade() {
                window.search_entry.set_text("");
                window.search_bar.set_search_mode(false);
                window.refresh(true);
            }
        });
        let weak = self.me.clone();
        self.tabs.connect_page_detached(move |tabs, page, _| {
            let Some(window) = weak.upgrade() else { return };
            window.panes.borrow_mut().retain(|(p, _)| p != page);
            if tabs.n_pages() == 0 {
                window.window.close();
            }
        });
        let weak = self.me.clone();
        let search = move || {
            if let Some(window) = weak.upgrade() {
                if let Some(pane) = window.pane() {
                    pane.set_query(&window.search_entry.text(), window.recursive.is_active());
                }
            }
        };
        let s = search.clone();
        self.search_entry.connect_search_changed(move |_| s());
        self.recursive.connect_toggled(move |_| search());
        let weak = self.me.clone();
        self.search_entry.connect_stop_search(move |entry| {
            entry.set_text("");
            if let Some(window) = weak.upgrade() {
                window.search_bar.set_search_mode(false);
                if let Some(pane) = window.pane() {
                    pane.focus();
                }
            }
        });
        let weak = self.me.clone();
        self.window.connect_close_request(move |closing| {
            let Some(window) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            // A running copy or move finishes in the background: the window
            // hides and closes once its operations are done (the hidden window
            // keeps the app running).
            if window.ops.is_busy() {
                closing.set_visible(false);
                let weak = window.me.clone();
                window.ops.when_idle(move || {
                    if let Some(window) = weak.upgrade() {
                        window.window.close();
                    }
                });
                return glib::Propagation::Stop;
            }
            WINDOWS.with_borrow_mut(|windows| windows.retain(|w| !Rc::ptr_eq(w, &window)));
            glib::Propagation::Proceed
        });
    }

    fn apply(&self, config: &Config) {
        let (icon, tip) = match config.view {
            View::Grid => ("view-list-symbolic", "Listenansicht (Strg+2)"),
            View::List => ("view-grid-symbolic", "Rasteransicht (Strg+1)"),
        };
        self.view_button.set_icon_name(icon);
        self.view_button.set_tooltip_text(Some(tip));
        let set = |name: &str, value: glib::Variant| {
            if let Some(action) = self.window.lookup_action(name).and_downcast::<gio::SimpleAction>() {
                if action.state().as_ref() != Some(&value) {
                    action.set_state(&value);
                }
            }
        };
        set("show-hidden", config.show_hidden.to_variant());
        set("view", config.view.name().to_variant());
        set("sort", config.sort.name().to_variant());
        set("sort-descending", config.descending.to_variant());
        set("folders-first", config.folders_first.to_variant());
    }

    // ---- tabs and panes ---------------------------------------------------

    pub fn pane(&self) -> Option<Rc<Pane>> {
        let page = self.tabs.selected_page()?;
        self.panes
            .borrow()
            .iter()
            .find(|(p, _)| *p == page)
            .map(|(_, pane)| pane.clone())
    }

    pub fn add_tab(self: &Rc<Self>, location: gio::File, select: bool) -> Rc<Pane> {
        let pane = Pane::new(&self.settings, location);
        let page = self.tabs.append(&pane.root);
        page.set_icon(Some(&gio::ThemedIcon::new("folder-symbolic")));
        self.panes.borrow_mut().push((page.clone(), pane.clone()));
        let weak = self.me.clone();
        let page_weak = page.downgrade();
        pane.connect_changed(move |pane, change| {
            let (Some(window), Some(page)) = (weak.upgrade(), page_weak.upgrade()) else {
                return;
            };
            if change == Change::Location {
                page.set_title(&title(&pane.location()));
            }
            if window.tabs.selected_page().as_ref() == Some(&page) {
                window.refresh(change == Change::Location);
            }
        });
        page.set_title(&title(&pane.location()));
        if select {
            self.tabs.set_selected_page(&page);
        }
        self.refresh(true);
        pane
    }

    /// Header, status bar and sidebar for the current pane.
    fn refresh(&self, location_changed: bool) {
        let Some(pane) = self.pane() else { return };
        let location = pane.location();
        self.back.set_sensitive(pane.can_go_back());
        self.forward.set_sensitive(pane.can_go_forward());
        self.up.set_sensitive(location.parent().is_some());
        if location_changed {
            self.pathbar.set_location(&location);
            self.sidebar.select(&location);
            self.window.set_title(Some(&tr!("{} – Files", title(&location))));
            self.update_free_space(&location);
        }
        let (folders, files, selected, bytes) = pane.counts();
        let mut text = if pane.is_searching() {
            counted("{} match", "{} matches", u64::from(folders + files))
        } else {
            format!("{}, {}", counted("{} folder", "{} folders", u64::from(folders)), counted("{} file", "{} files", u64::from(files)))
        };
        if selected > 0 {
            text.push_str(&tr!(" · {} selected", selected));
            if bytes > 0 {
                text.push_str(&format!(" ({})", glib::format_size(bytes)));
            }
        }
        self.status.set_text(&text);
    }

    fn update_free_space(&self, location: &gio::File) {
        let label = self.free.clone();
        label.set_text("");
        let location = location.clone();
        glib::spawn_future_local(async move {
            if let Ok(info) = location
                .query_filesystem_info_future("filesystem::free", glib::Priority::LOW)
                .await
            {
                if info.has_attribute("filesystem::free") {
                    let free = info.attribute_uint64("filesystem::free");
                    label.set_text(&tr!("{} free", glib::format_size(free)));
                }
            }
        });
    }

    fn toast(&self, text: &str) {
        aco_common::toast(&self.tabs, text);
    }

    /// The local folder and the names of the selection, for packing.
    fn archive_input(&self, pane: &Rc<Pane>) -> Option<(std::path::PathBuf, Vec<String>)> {
        let Some(dir) = pane.location().path() else {
            self.toast(&tr!("Archives can only be created in local folders"));
            return None;
        };
        let names: Vec<String> = pane
            .selected_files()
            .iter()
            .filter_map(|f| f.basename())
            .map(|n| n.to_string_lossy().into_owned())
            .collect();
        (!names.is_empty()).then_some((dir, names))
    }

    fn compress(&self, pane: &Rc<Pane>, dir: std::path::PathBuf, names: Vec<String>, name: String, format: archive::Format) {
        let (weak, pane) = (self.me.clone(), pane.clone());
        let shown = name.clone();
        self.ops.compress(dir, names, name, format, move |result| match result {
            Ok(()) => pane.reveal(&shown),
            Err(message) => {
                if let Some(window) = weak.upgrade() {
                    window.toast(&message);
                }
            }
        });
    }

    /// Unpack the selected archives into the local folder `into`.
    fn extract_selected(&self, pane: &Rc<Pane>, into: std::path::PathBuf) {
        let here = pane.location().path().as_deref() == Some(into.as_path());
        for info in pane.selected().iter().filter(|i| item::is_archive(i)) {
            let Some(source) = item::file(info).and_then(|f| f.path()) else {
                self.toast(&tr!("Archives can only be unpacked in local folders"));
                continue;
            };
            let (weak, pane, into) = (self.me.clone(), pane.clone(), into.clone());
            self.ops.extract(source, into.clone(), move |result| {
                let Some(window) = weak.upgrade() else { return };
                match result {
                    Ok(name) if here => pane.reveal(&name),
                    Ok(name) => window.toast(&tr!("Unpacked to {}", item::location_text(&gio::File::for_path(into.join(name))))),
                    Err(message) => window.toast(&message),
                }
            });
        }
    }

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

    /// An action with a text parameter (`win.name::value` in menus), run with the current pane.
    fn add_with_text(&self, name: &str, run: impl Fn(&Rc<Window>, &Rc<Pane>, String) + 'static) {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let weak = self.me.clone();
        action.connect_activate(move |_, parameter| {
            let (Some(window), Some(value)) = (weak.upgrade(), parameter.and_then(|p| p.get::<String>())) else {
                return;
            };
            if let Some(pane) = window.pane() {
                run(&window, &pane, value);
            }
        });
        self.window.add_action(&action);
    }

    /// Ask for a folder (for "Move to", "Copy to", "Unpack to").
    fn choose_folder(&self, title: &str, accept: &str, start: &gio::File, chosen: impl FnOnce(gio::File) + 'static) {
        let dialog = gtk::FileDialog::builder()
            .title(title)
            .accept_label(accept)
            .modal(true)
            .initial_folder(start)
            .build();
        dialog.select_folder(Some(&self.window), gio::Cancellable::NONE, move |result| {
            if let Ok(folder) = result {
                chosen(folder);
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

    fn add_actions(&self, config: &Config) {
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
                .application_name(tr!("Files"))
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
                w.toast(&counted("{} item copied to the clipboard", "{} items copied to the clipboard", files.len() as u64));
            }
        });
        self.add_pane("cut", &[], |w, pane| {
            let files = pane.selected_files();
            if !files.is_empty() {
                clip::put(&w.window, &files, true);
                w.toast(&counted("{} item cut", "{} items cut", files.len() as u64));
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
                let body = counted("Move {} item to the trash?", "Move {} items to the trash?", files.len() as u64);
                dialogs::confirm(&w.window, &tr!("Move to the trash"), &body, &tr!("Move"), move || {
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
                    w.toast(&tr!("Select exactly one item to rename"));
                }
                return;
            };
            let Some(file) = item::file(info) else { return };
            let name = info.name().to_string_lossy().into_owned();
            let (weak, pane) = (w.me.clone(), pane.clone());
            let initial = name.clone();
            dialogs::ask_name(&w.window, &tr!("Rename"), &tr!("Rename"), &initial, pane.location(), Some(name.clone()), move |new| {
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
            let initial = item::free_name(&dir, &tr!("New folder"));
            let (weak, pane) = (w.me.clone(), pane.clone());
            dialogs::ask_name(&w.window, &tr!("New folder"), &tr!("Create"), &initial, dir.clone(), None, move |name| {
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
            let initial = item::free_name(&dir, &tr!("New file.txt"));
            let (weak, pane) = (w.me.clone(), pane.clone());
            dialogs::ask_name(&w.window, &tr!("New file"), &tr!("Create"), &initial, dir.clone(), None, move |name| {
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
            w.toast(&tr!("Path copied"));
        });
        self.add_pane("bookmark", &["<Control>b"], |w, pane| {
            let selected = pane.selected();
            let target = match selected.as_slice() {
                [only] if item::is_folder(only) => item::target(only),
                _ => None,
            }
            .unwrap_or_else(|| pane.location());
            sidebar::add_bookmark(&target);
            w.toast(&tr!("“{}” added to the bookmarks", title(&target)));
        });
        self.add_pane("compress", &[], |w, pane| {
            let Some((dir, names)) = w.archive_input(pane) else { return };
            let initial = archive::free_name(&dir, &format!("{}.zip", archive_stem(&dir, &names)));
            let (weak, pane) = (w.me.clone(), pane.clone());
            let title = tr!("Compress (.zip, .tar.gz, .tar.xz, .tar.zst, .7z)");
            dialogs::ask_name(&w.window, &title, &tr!("Create"), &initial, pane.location(), None, move |name| {
                let Some(window) = weak.upgrade() else { return };
                let (name, format) = match archive::Format::from_name(&name) {
                    Some(format) => (name, format),
                    None => (format!("{name}.zip"), archive::Format::Zip),
                };
                window.compress(&pane, dir.clone(), names.clone(), name, format);
            });
        });
        // The Compress submenu: "Project.zip", "Project.tar.gz", … without asking.
        self.add_with_text("compress-as", |w, pane, id| {
            let (Some((dir, names)), Some(format)) = (w.archive_input(pane), archive::Format::from_id(&id)) else {
                return;
            };
            let name = archive::free_name(&dir, &format!("{}.{}", archive_stem(&dir, &names), format.id()));
            w.compress(pane, dir, names, name, format);
        });
        self.add_pane("extract", &[], |w, pane| {
            if let Some(dir) = pane.location().path() {
                w.extract_selected(pane, dir);
            } else {
                w.toast(&tr!("Archives can only be unpacked in local folders"));
            }
        });
        self.add_pane("extract-to", &[], |w, pane| {
            let (weak, pane2) = (w.me.clone(), pane.clone());
            w.choose_folder(&tr!("Unpack to"), &tr!("Unpack here"), &pane.location(), move |folder| {
                match (weak.upgrade(), folder.path()) {
                    (Some(window), Some(dir)) => window.extract_selected(&pane2, dir),
                    (Some(window), None) => window.toast(&tr!("Archives can only be unpacked in local folders")),
                    _ => {}
                }
            });
        });
        for (name, kind, title, accept) in [
            ("move-to", Kind::Move, tr!("Move to"), tr!("Move here")),
            ("copy-to", Kind::Copy, tr!("Copy to"), tr!("Copy here")),
        ] {
            self.add_pane(name, &[], move |w, pane| {
                let files = pane.selected_files();
                if files.is_empty() {
                    return;
                }
                let weak = w.me.clone();
                w.choose_folder(&title, &accept, &pane.location(), move |folder| {
                    if let Some(window) = weak.upgrade() {
                        window.transfer(kind, files.clone(), folder, false);
                    }
                });
            });
        }
        // "Open with ▸ <app>" from the item menu.
        self.add_with_text("open-with-app", |w, pane, id| {
            let Some(app) = gio::AppInfo::all().into_iter().find(|a| a.id().as_deref() == Some(id.as_str())) else {
                return;
            };
            let files = pane.selected_files();
            let context = WidgetExt::display(&w.window).app_launch_context();
            if let Err(err) = app.launch(&files, Some(&context)) {
                w.toast(err.message());
            }
        });
        // "New ▸ <template>" from the folder menu (files in ~/Templates).
        self.add_with_text("new-from-template", |w, pane, template| {
            let source = gio::File::for_path(&template);
            let Some(dir) = pane.location().path() else { return };
            let name = source.basename().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let name = archive::free_name(&dir, &name);
            match source.copy(&gio::File::for_path(dir.join(&name)), gio::FileCopyFlags::NONE, gio::Cancellable::NONE, None) {
                Ok(()) => pane.reveal(&name),
                Err(err) => w.toast(err.message()),
            }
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
                    window.report(progress, Done::Restored);
                }
            });
        });
        self.add("undo", &[], |w| {
            let originals = w.last_trashed.take();
            if originals.is_empty() {
                w.toast(&tr!("Nothing to undo"));
                return;
            }
            w.undo_trash(originals);
        });
        self.add("empty-trash", &[], |w| {
            let weak = w.me.clone();
            dialogs::confirm(&w.window, &tr!("Empty the trash?"), &tr!("Everything in the trash is deleted permanently."), &tr!("Empty"), move || {
                let Some(window) = weak.upgrade() else { return };
                let weak = window.me.clone();
                window.ops.empty_trash(move |progress| {
                    if let Some(window) = weak.upgrade() {
                        window.report(progress, Done::Deleted);
                    }
                });
            });
        });
    }

    // ---- operations ---------------------------------------------------------

    fn paste(&self, dest: gio::File) {
        let weak = self.me.clone();
        glib::spawn_future_local(async move {
            let Some(window) = weak.upgrade() else { return };
            match clip::take(&window.window).await {
                Some((files, cut)) => {
                    let kind = if cut { Kind::Move } else { Kind::Copy };
                    window.transfer(kind, files, dest, cut);
                }
                None => window.toast(&tr!("The clipboard holds no files")),
            }
        });
    }

    /// Copy or move, asking first when names already exist in `dest`.
    fn transfer(&self, kind: Kind, files: Vec<gio::File>, dest: gio::File, from_cut: bool) {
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
                    window.report(progress, if kind == Kind::Copy { Done::Copied } else { Done::Moved });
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

    fn trash(&self, files: Vec<gio::File>, next: Option<String>) {
        let weak = self.me.clone();
        self.ops.trash(files, move |progress| {
            let Some(window) = weak.upgrade() else { return };
            window.select_next(next);
            if !progress.errors.is_empty() {
                window.report(progress, Done::Trashed);
                return;
            }
            let toast = adw::Toast::builder()
                .title(done_text(Done::Trashed, progress.items))
                .button_label(tr!("Undo"))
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

    fn undo_trash(&self, originals: Vec<std::path::PathBuf>) {
        let weak = self.me.clone();
        self.ops.undo_trash(originals, move |progress| {
            if let Some(window) = weak.upgrade() {
                window.report(progress, Done::Restored);
            }
        });
    }

    fn delete(&self, files: Vec<gio::File>, next: Option<String>) {
        let body = if files.len() == 1 {
            tr!(
                "“{}” is deleted permanently and cannot be restored.",
                files[0].basename().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
            )
        } else {
            tr!("{} items are deleted permanently and cannot be restored.", files.len())
        };
        let weak = self.me.clone();
        dialogs::confirm(&self.window, &tr!("Delete permanently?"), &body, &tr!("Delete"), move || {
            let Some(window) = weak.upgrade() else { return };
            let weak = window.me.clone();
            let next = next.clone();
            window.ops.delete(files.clone(), move |progress| {
                if let Some(window) = weak.upgrade() {
                    window.select_next(next);
                    window.report(progress, Done::Deleted);
                }
            });
        });
    }

    /// A toast with the result of an operation.
    fn report(&self, progress: &Progress, done: Done) {
        let text = match progress.errors.as_slice() {
            [] => done_text(done, progress.items),
            [only] => only.clone(),
            [first, rest @ ..] => tr!("{} (and {} more errors)", first, rest.len()),
        };
        self.toast(&text);
    }

    /// The terminal from the settings in `dir` (started without a shell).
    fn open_terminal(&self, dir: &gio::File) {
        let Some(path) = dir.path() else {
            self.toast(&tr!("A terminal can only be opened in local folders"));
            return;
        };
        let command = self.settings.get().terminal;
        let argv = match glib::shell_parse_argv(&command) {
            Ok(argv) if !argv.is_empty() => argv,
            _ => {
                self.toast(&tr!("The terminal command in the preferences is not valid"));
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

    pub fn present(&self) {
        self.window.present();
    }
}

fn title(location: &gio::File) -> String {
    if location.equal(&gio::File::for_path(glib::home_dir())) {
        return tr!("Home");
    }
    match location.uri_scheme().as_deref() {
        Some("trash") if location.parent().is_none() => return tr!("Trash"),
        Some("recent") => return tr!("Recent"),
        Some("network") => return tr!("Network"),
        _ => {}
    }
    location
        .basename()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| n != "/")
        .unwrap_or_else(|| {
            if location.is_native() {
                tr!("Computer")
            } else {
                location.uri().to_string()
            }
        })
}

/// What an operation did, for its result message.
#[derive(Clone, Copy)]
enum Done {
    Copied,
    Moved,
    Trashed,
    Restored,
    Deleted,
}

/// "1 file", "3 files" (translated with plural forms).
fn counted(one: &str, many: &str, n: u64) -> String {
    aco_common::i18n::fill(&aco_common::i18n::ntr(one, many, n), &[&n])
}

fn done_text(done: Done, n: u32) -> String {
    match done {
        Done::Copied => counted("{} item copied", "{} items copied", u64::from(n)),
        Done::Moved => counted("{} item moved", "{} items moved", u64::from(n)),
        Done::Trashed => counted("{} item moved to the trash", "{} items moved to the trash", u64::from(n)),
        Done::Restored => counted("{} item restored", "{} items restored", u64::from(n)),
        Done::Deleted => counted("{} item deleted", "{} items deleted", u64::from(n)),
    }
}

/// The archive's name without ending: one file "notes" (from notes.txt), one
/// folder its name, several items the name of the folder they are in.
fn archive_stem(dir: &std::path::Path, names: &[String]) -> String {
    match names {
        [one] if dir.join(one).is_dir() => one.clone(),
        [one] => std::path::Path::new(one)
            .file_stem()
            .map_or_else(|| one.clone(), |s| s.to_string_lossy().into_owned()),
        _ => dir
            .file_name()
            .map_or_else(|| tr!("Archive"), |n| n.to_string_lossy().into_owned()),
    }
}

fn primary_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    section.append(Some(&tr!("New window")), Some("win.new-window"));
    section.append(Some(&tr!("New tab")), Some("win.new-tab"));
    menu.append_section(None, &section);

    let view = gio::Menu::new();
    view.append(Some(&tr!("Grid")), Some("win.view::grid"));
    view.append(Some(&tr!("List")), Some("win.view::list"));
    view.append(Some(&tr!("Show hidden files")), Some("win.show-hidden"));
    menu.append_section(None, &view);
    menu.append_submenu(Some(&tr!("Sort by")), &crate::pane::sort_menu());

    let more = gio::Menu::new();
    more.append(Some(&tr!("Connect to server …")), Some("win.connect"));
    more.append(Some(&tr!("Preferences")), Some("win.preferences"));
    more.append(Some(&tr!("About Files")), Some("win.about"));
    menu.append_section(None, &more);
    menu
}
