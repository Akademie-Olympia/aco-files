//! `org.freedesktop.FileManager1` on the session bus: other apps (browsers,
//! download managers, editors) use it for "show in folder". Only the running
//! instance holds the name; if another file manager has it, nothing happens.

use gtk::gio;

const NAME: &str = "org.freedesktop.FileManager1";
const PATH: &str = "/org/freedesktop/FileManager1";
const XML: &str = r#"<node>
  <interface name="org.freedesktop.FileManager1">
    <method name="ShowFolders"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItems"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
    <method name="ShowItemProperties"><arg type="as" name="URIs" direction="in"/><arg type="s" name="StartupId" direction="in"/></method>
  </interface>
</node>"#;

pub enum Request {
    /// Open these folders.
    Folders(Vec<gio::File>),
    /// Open the folders containing these files and select them.
    Items(Vec<gio::File>),
    Properties(Vec<gio::File>),
}

pub fn publish(handle: impl Fn(Request) + 'static) {
    let Ok(connection) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    let Ok(node) = gio::DBusNodeInfo::for_xml(XML) else { return };
    let Some(interface) = node.lookup_interface(NAME) else { return };
    let registered = connection
        .register_object(PATH, &interface)
        .method_call(move |_, _, _, _, method, parameters, invocation| {
            let uris: Vec<String> = parameters
                .child_value(0)
                .get::<Vec<String>>()
                .unwrap_or_default();
            let files = uris.iter().map(|u| gio::File::for_uri(u)).collect();
            match method {
                "ShowFolders" => handle(Request::Folders(files)),
                "ShowItems" => handle(Request::Items(files)),
                "ShowItemProperties" => handle(Request::Properties(files)),
                _ => {}
            }
            invocation.return_value(None);
        })
        .build();
    if registered.is_ok() {
        let _ = gio::bus_own_name_on_connection(
            &connection,
            NAME,
            gio::BusNameOwnerFlags::NONE,
            |_, _| {},
            |_, _| {},
        );
    }
}
