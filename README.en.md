[简体中文](README.md) | English

# MenuStage

A context menu manager for Windows. Pick what you right-click, and the middle of the window shows the real context menu: same items, same order, same separators as when you actually right-click. Toggle items right on the menu.

```text
┌───────────────────────────────────────────────────────┐
│ MenuStage Context Menu Manager                ─ □ ✕   │
│ [Common]  File types  Submenus  Settings      Refresh │
│ [File] Folder  Folder background  Desktop  Drive  …   │
├───────────────────────────────┬───────────────────────┤
│  [.txt] .jpg .pdf Choose file…│ Edit with Notepad     │
│    ┌──────────────────────┐   │ Enabled               │
│    │ Edit with Notepad ●━ │   │ File/Command/Location │
│    │ Open with         ●━ │   │ [Rename] [Change icon]│
│    │ ──────────────────── │   │ [Export] [Delete]     │
│    │ Cut           System │   │                       │
│    └──────────────────────┘   │                       │
│          + Add menu           │                       │
│    Menus not shown right now  │                       │
│    ┌──────────────────────┐   │                       │
│    │ Compress Disabled ━○ │   │                       │
│    └──────────────────────┘   │                       │
└───────────────────────────────┴───────────────────────┘
```

Works on Windows 10 1703 and later and Windows 11 (64-bit). Written in Rust with [GPUI](https://github.com/zed-industries/gpui).

## Features

- Reads the real menu from Windows and shows it as is; built-in items such as Cut and Copy are marked "System"
- Covers files, folders, folder background, desktop background, drives, This PC, Recycle Bin, libraries, shortcuts, UWP apps, exe programs and unknown file types
- Recognizes three sources: command menus, shell extension menus and Windows 11 modern menus
- Enable or disable items, and change their name, command, icon, position and extra properties
- Open the file location, file properties or registry location, and copy the GUID
- Export and delete. Backup before deleting is on by default, and backups can be restored in one click from the backup list in Settings
- Protects the "Open" menu so a mistake can't stop files from opening
- Light/dark mode and accent color follow Windows
- Manage New, Send to, Open with and Win+X, with move up/down inside New and within Win+X groups
- Drag a file, folder or drive into the window to see its context menu
- Ready-made menus: add "Open in Terminal", "Copy path", "Get hash", "Take ownership" and more in one click
- Add single commands or cascading menus, and edit their items, separators and order level by level
- Manage the right-drag menu, and block extensions everywhere by GUID
- Interface in Simplified Chinese and English, following Windows by default; switch in Settings, takes effect immediately
- Check for updates: checks once a day at startup, and new versions can be downloaded and installed from inside the program
- Detailed settings: toggle the menu options of WinRAR, 7-Zip, Bandizip and other software, plus a few related File Explorer settings

## Submenus and custom commands

Choose "Submenus" at the top, or select "New", "Send to" or "Open with" in the real menu and click "Manage items inside". The lists come from the registry or system folders; what actually appears also depends on the Windows version, the file type and the system cache.

- **New** — Associate the extension with a program before adding a format. You can create empty files or use a local template with the same extension (up to 1 MiB). The template is stored in the registry; nothing is downloaded. Renaming also changes the file type name shown in File Explorer. The order is written to the system's `Classes` cache, which Windows may reset. Turn on "Lock the New menu" below the list to stop Windows and other software from changing it. While locked you can still reorder in MenuStage, but newly installed software can't add items.
- **Send to, Win+X** — Turning a switch off hides the file. Shortcuts with a target program can have their command edited. Below "Send to" you can choose whether to show removable drives and whether to build the submenu in advance.
- **Win+X groups** — Move up/down works within a group. The details pane can move an item to another group or set it to run as administrator. Click a group name to hide the whole group, restore the Windows defaults or delete it. Create new groups below the list.
- **Open with** — Hiding applies to the program. Deleting removes only the current open command and keeps its other actions.
- **Custom menus** — Click "+ Add menu" below the menu; the right pane shows where it will be written. In the File scene it's added for the current extension. File and folder commands get `"%1"` and `"%V"` appended automatically, unless you already included a placeholder. Folder background and desktop background get no argument.
- **Cascading menus** — Select the parent and click "Manage items inside"; use the back button next to the path to go up a level. Renaming, toggling or changing the command of a shared command affects every menu that references it; deleting only removes the reference from this menu.
- **Copy from parent menu** — In a cascading menu, click "+ Add menu" → "Copy from parent menu", then search and select plain commands from the level above. Copies can be edited independently. Originals are kept by default; if you check "Disable originals after copying" and confirm, only originals that were copied successfully are disabled. Separators, cascading menus and dynamic extensions aren't offered.

## Right-drag and GUID block

Both are under "Submenus".

- **Right-drag** — The menu that appears when you drag files with the right mouse button and let go. The top shows built-in items that can't be turned off; below them, extensions are grouped by where they're registered (All objects, Folder, Directory, Drive). You can toggle and delete them, or add one by GUID. Each extension decides the text it shows in the menu; the names here come from the GUID dictionary and may differ.
- **GUID block** — Extensions listed here aren't loaded by File Explorer anywhere, including context menus and right-drag menus. Select an extension in the real menu and click "Block everywhere" to add it, or enter a GUID below the list. Disabling a Windows 11 modern menu also writes here, so those appear in the list too. The shortcut "Open" extension can't be blocked. Changes take effect after restarting File Explorer.

## Detailed settings

- **Software options** — Select an extension of WinRAR, 7-Zip, Bandizip, Honeyview, WPS Cloud, 360zip and others in the real menu, and the details pane lists that software's own menu options, such as cascading or which items to show. These options live in the software's own registry keys or config file, the same place its settings window changes.
- **File Explorer options** — At the bottom of Settings: remove the "Shortcut" suffix from new shortcuts, remove the "Copy" suffix when copying, the encrypt/decrypt menu, Start menu jump lists and more. Policies with too wide an impact, such as turning off the whole context menu or locking the taskbar or Start menu, are left out.
- The option rules come from ContextMenuManager's detailed edit dictionary and are filtered by your Windows version.

## Drag in files and ready-made menus

- **Drag in files** — Regular files, folders, drives, shortcuts and exe files switch to the matching scene, and the heading shows the item's name. Click "Back to sample" to return to the default sample. If you drag in several at once, only the first is used.
- **Ready-made menus** — Click "+ Ready-made menus" in a scene, and the right pane lists menus suited to the current item. Turn a switch on to add it, off to remove it. Menus whose required Windows components are missing aren't listed. Risky items such as forced shutdown, toggling virtualization, clearing the icon cache, changing the firewall and registering DLLs were left out.
- **Program location** — Menus that need administrator rights or a hidden console window are run by `MenuStage.exe` itself. If you move the program, these menus are marked as broken; click "Repair" to fix them. **Turn them off before deleting the program.**
- **Take ownership** — Replaces the original owner and can't be undone automatically. You'll be asked to confirm before running it on a folder, and drive roots and system folders are refused.

## Notes

- Menus are registered in the system registry, so MenuStage asks for administrator rights at startup. The real menu is read by a child process with normal rights, so elevation doesn't affect third-party extensions. To just look around, run `MenuStage.exe --readonly`: it doesn't ask for rights and makes no changes.
- If Windows refuses a change, MenuStage takes ownership of **that menu item's** registry key and retries. Other items aren't affected.
- Changes to Windows 11 modern menus take effect after restarting File Explorer; MenuStage reminds you.
- What's shown is the classic context menu, the one you get from "Show more options" on Windows 11.
- Settings and backups are stored in `%APPDATA%\MenuStage`.

## Check for updates

- MenuStage reads the latest Release on GitHub and compares version numbers. It checks at most once a day at startup; you can turn this off in Settings or click "Check for updates" manually. It uses the system proxy settings.
- When a new version is found, a bar appears at the bottom of the window where you can update, read the release notes or skip that version. Updating downloads the new program, checks its size and SHA-256 digest, replaces the current program and reopens it. If replacing fails, the original program is restored.
- To publish a new version: change the version in `Cargo.toml`, tag it `v<version>` (for example `v0.2.0`), and upload an asset named `MenuStage.exe`. Without that asset, MenuStage only opens the release page.

## Languages

- Choose Follow system, 简体中文 or English under "语言 / Language" in Settings. It takes effect immediately.
- Text from Windows itself in the menu (such as Cut, Properties and file type names) follows the Windows language and isn't affected by this setting. In the English interface, extensions without an English name in the GUID dictionary use the name the program registered.
- Translations use the gettext `.po` format, and the source text is the Chinese in the code. The built-in translation is `lang/en-US.po`. Put a file in the same format (for example `ja-JP.po`) in `%APPDATA%\MenuStage\lang` to add a language; a file with the same name overrides individual built-in entries. Use `msgid "@language"` for the language's display name.
- New interface text in code should be wrapped in `t!("中文")` or `t!("删除“{}”？", name)`, with a translation added to the `.po` file.

## Building

Requires the latest stable Rust and the Visual Studio Build Tools (with the Windows SDK).

```powershell
cargo test
cargo build --release
```

The program is built to `target\release\MenuStage.exe`. Tests only write to `HKCU\Software\MenuStageTest`, the temp folder and test backup files. You can also run `cargo test inspect_pages -- --ignored --nocapture` for a read-only check of the submenu pages on your machine.

## Credits and license

The feature design, the menu enable/disable rules and the GUID name dictionary come from BluePointLilac's [ContextMenuManager](https://github.com/BluePointLilac/ContextMenuManager) (GPL-3.0). Both programs disable menus the same way, so each recognizes menus the other disabled.

The text input and icon handling code is ported from [TileStart](https://github.com/GitNewIt/TileStart) (MIT).

This project is released under [GPL-3.0](LICENSE).
