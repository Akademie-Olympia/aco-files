# ACO Dateien (`aco-files`)

The file manager of the ACO desktop: native Rust with GTK 4 and libadwaita, so it follows the ACO theme (profile,
light/dark, accent) through aco-gtk4 without code of its own. Every file access goes through GIO, so local disks,
USB drives, phones and network shares (GVfs) behave the same. Nothing runs through a shell.

## Features

- **Views:** grid with previews and list with name, size, type and date; sort by name, size, type or date,
  folders first; four icon sizes (Ctrl+Plus/Minus). Large folders load piece by piece and update live.
- **Navigation:** a dedicated address bar with back, forward, up and editable breadcrumbs; a **Neu** menu
  for folders, files and tabs; typed locations (Ctrl+L: `~/x`, `/etc`, `smb://…`, `sftp://…`),
  back/forward/up (also mouse buttons), sidebar with places, bookmarks (shared with GTK file dialogs), drives
  with mount/eject and network.
- **Search:** typing filters the folder at once; Ctrl+F searches all subfolders on a worker thread (breadth first,
  cancellable, symlinks not followed).
- **Files:** copy, cut, paste (also with Nautilus/Dolphin), drag and drop (Shift moves), duplicate, rename, new
  folder/file, trash with undo (also Ctrl+Z, read straight from the trash folders), delete for good, restore and empty trash, pack and unpack archives (bsdtar:
  .zip, .tar.*, .7z, .rar, .iso), properties with size, permissions and an "executable" switch, open with
  any app (optionally as default), open terminal here, copy path. Long operations show one progress bar with
  cancel; existing names ask: replace, skip or keep both.
- **Network:** "connect to server" for smb, sftp, ftp, dav and nfs; credentials are asked through GVfs and can
  be kept in the keyring. Needs the matching `gvfs-*` package.
- **Previews:** pictures are scaled on worker threads and cached in the shared freedesktop thumbnail cache
  (private, 0600); by default only for local files.
- **Integration:** `org.freedesktop.FileManager1` on D-Bus ("show in folder" from browsers and other apps).

## Settings

Main menu → Einstellungen (Ctrl+,), stored in `~/.config/aco-files/settings.ini`: default view, sorting, folders
first, hidden files (Ctrl+H), icon size, single click, confirm trash, previews (local/all/off), terminal command,
start folder.

## Keys

| Keys | Action |
| --- | --- |
| Ctrl+T / Ctrl+W / Ctrl+N | new tab / close tab / new window |
| Alt+Left / Alt+Right / Alt+Up, Backspace | back / forward / up |
| Ctrl+L | type a location |
| Ctrl+F, typing | search subfolders / filter |
| Ctrl+H | hidden files |
| Ctrl+1 / Ctrl+2 | grid / list |
| Ctrl+C / Ctrl+X / Ctrl+V / Ctrl+D | copy / cut / paste / duplicate |
| F2 / Delete / Shift+Delete / Ctrl+Z | rename / trash / delete for good / undo trash |
| Ctrl+Shift+N / Ctrl+Alt+N | new folder / new file |
| Alt+Return / F4 / Ctrl+Shift+C | properties / terminal / copy path |
| Ctrl+B / Ctrl+Shift+K | bookmark / connect to server |
| F5 / F9 / Ctrl+, | reload / sidebar / settings |

## Build

```bash
aco-files [FOLDER|FILE…]          # folders open as tabs; a file opens its folder with it selected
cargo build --release             # needs gtk4, libadwaita (the normal Arch packages)
```

Shared parts come from [aco-common](https://github.com/Akademie-Olympia/aco-common). Package:
`aco-arch-dotfiles-files` (`packaging/arch/PKGBUILD`, base desktop). [MIT licence](LICENSE).
