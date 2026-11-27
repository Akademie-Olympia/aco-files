//! A file manager window: sidebar, tabs (one `Pane` each), path bar,
//! search, status bar, the progress of file operations and every action
//! with its keyboard shortcut.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{gio, glib};

mod actions;
mod fileops;

use crate::ops::Ops;
use crate::pane::{Change, Pane};
use crate::pathbar::PathBar;
use crate::settings::{Config, Shared, View};
use crate::sidebar::Sidebar;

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
            .title("Dateien")
            .default_width(1100)
            .default_height(700)
            .width_request(360)
            .height_request(300)
            .build();
        window.add_css_class("aco-files");

        let tabs = adw::TabView::new();
        let tab_bar = adw::TabBar::builder().view(&tabs).autohide(true).build();
        let ops = Ops::new();
        let back = aco_common::icon_button("go-previous-symbolic", "Zurück (Alt+Links)");
        let forward = aco_common::icon_button("go-next-symbolic", "Vor (Alt+Rechts)");
        back.set_action_name(Some("win.back"));
        forward.set_action_name(Some("win.forward"));
        let view_button = aco_common::icon_button("view-list-symbolic", "Ansicht wechseln (Strg+1 / Strg+2)");
        view_button.set_action_name(Some("win.toggle-view"));
        let search_toggle = gtk::ToggleButton::builder()
            .icon_name("system-search-symbolic")
            .tooltip_text("Suchen (Strg+F)")
            .build();
        let menu = gtk::MenuButton::builder()
            .icon_name("open-menu-symbolic")
            .menu_model(&primary_menu())
            .primary(true)
            .tooltip_text("Hauptmenü")
            .build();

        let split = adw::OverlaySplitView::builder()
            .show_sidebar(config.show_sidebar)
            .min_sidebar_width(200.0)
            .max_sidebar_width(260.0)
            .build();
        let sidebar_toggle = gtk::ToggleButton::builder()
            .icon_name("sidebar-show-symbolic")
            .tooltip_text("Seitenleiste (F9)")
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

        let header = adw::HeaderBar::new();
        header.pack_start(&sidebar_toggle);
        header.pack_start(&back);
        header.pack_start(&forward);
        header.set_title_widget(Some(&pathbar.root));
        header.pack_end(&menu);
        header.pack_end(&view_button);
        header.pack_end(&search_toggle);

        let search_entry = gtk::SearchEntry::builder()
            .placeholder_text("In diesem Ordner filtern")
            .hexpand(true)
            .build();
        let recursive = gtk::ToggleButton::builder()
            .label("Unterordner")
            .tooltip_text("Auch alle Unterordner durchsuchen")
            .build();
        let search_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        search_box.set_width_request(420);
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
        status_bar.add_css_class("statusbar");
        status_bar.append(&status);
        status_bar.append(&free);
        let bottom = gtk::Box::new(gtk::Orientation::Vertical, 0);
        bottom.append(&ops.root);
        bottom.append(&status_bar);

        let content = adw::ToolbarView::new();
        content.add_top_bar(&header);
        content.add_top_bar(&tab_bar);
        content.add_top_bar(&search_bar);
        content.set_content(Some(&tabs));
        content.add_bottom_bar(&bottom);

        let sidebar_view = adw::ToolbarView::new();
        let sidebar_header = adw::HeaderBar::builder()
            .show_end_title_buttons(false)
            .title_widget(&adw::WindowTitle::new("Dateien", ""))
            .build();
        sidebar_view.add_top_bar(&sidebar_header);
        sidebar_view.set_content(Some(&sidebar.root));
        split.set_sidebar(Some(&sidebar_view));
        split.set_content(Some(&content));
        window.set_content(Some(&aco_common::toast_overlay(&split)));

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
        if location_changed {
            self.pathbar.set_location(&location);
            self.sidebar.select(&location);
            self.window.set_title(Some(&format!("{} – Dateien", title(&location))));
            self.update_free_space(&location);
        }
        let (folders, files, selected, bytes) = pane.counts();
        let mut text = if pane.is_searching() {
            format!("{} Treffer", folders + files)
        } else {
            format!("{folders} Ordner, {files} Dateien")
        };
        if selected > 0 {
            text.push_str(&format!(" · {selected} ausgewählt"));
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
                    label.set_text(&format!("{} frei", glib::format_size(free)));
                }
            }
        });
    }

    fn toast(&self, text: &str) {
        aco_common::toast(&self.tabs, text);
    }

    pub fn present(&self) {
        self.window.present();
    }
}

pub(super) fn title(location: &gio::File) -> String {
    if location.equal(&gio::File::for_path(glib::home_dir())) {
        return "Persönlicher Ordner".into();
    }
    match location.uri_scheme().as_deref() {
        Some("trash") if location.parent().is_none() => return "Papierkorb".into(),
        Some("recent") => return "Zuletzt verwendet".into(),
        Some("network") => return "Netzwerk".into(),
        _ => {}
    }
    location
        .basename()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| n != "/")
        .unwrap_or_else(|| {
            if location.is_native() {
                "Rechner".into()
            } else {
                location.uri().to_string()
            }
        })
}

fn primary_menu() -> gio::Menu {
    let menu = gio::Menu::new();
    let section = gio::Menu::new();
    section.append(Some("Neues Fenster"), Some("win.new-window"));
    section.append(Some("Neuer Tab"), Some("win.new-tab"));
    menu.append_section(None, &section);

    let view = gio::Menu::new();
    view.append(Some("Raster"), Some("win.view::grid"));
    view.append(Some("Liste"), Some("win.view::list"));
    view.append(Some("Versteckte Dateien anzeigen"), Some("win.show-hidden"));
    menu.append_section(None, &view);

    let sort = gio::Menu::new();
    for (label, key) in [("Name", "name"), ("Größe", "size"), ("Typ", "type"), ("Änderungsdatum", "modified")] {
        sort.append(Some(label), Some(&format!("win.sort::{key}")));
    }
    let order = gio::Menu::new();
    order.append(Some("Absteigend"), Some("win.sort-descending"));
    order.append(Some("Ordner zuerst"), Some("win.folders-first"));
    sort.append_section(None, &order);
    menu.append_submenu(Some("Sortieren"), &sort);

    let more = gio::Menu::new();
    more.append(Some("Mit Server verbinden …"), Some("win.connect"));
    more.append(Some("Einstellungen"), Some("win.preferences"));
    more.append(Some("Über Dateien"), Some("win.about"));
    menu.append_section(None, &more);
    menu
}
