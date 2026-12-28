# q-scp

**English** · [简体中文](README.zh-CN.md)

q-scp is a dual-pane SFTP file manager for Linux, built with Rust, CPUI and Tokio. Browse local files on the left and SSH servers on the right. Keep several servers connected in separate tabs and copy files or directories between your computer and the active server.

**Current release candidate** · `0.3.0-rc.4` · Linux x86_64 · glibc 2.43 or later

## Installation and quick start

The following guides are in Chinese.

- [User guide](docs/user-guide.md) covers Arch Linux and CachyOS packages, installation without root, removal and your first connection.
- [Known issues](docs/known-issues.md) lists dependency versions and limitations on authentication, transfers and recovery.
- [Release verification](docs/release.md) describes packaging and isolated tests, with commands to reproduce them.

### Install or update on Arch Linux and CachyOS

From the repository root, run the following command after building the Arch package with `python3 scripts/package.py --arch`. If the package already exists, skip the build.

```fish
sudo pacman -U target/dist/0.3.0-rc.4/q-scp-0.3.0rc4-1-x86_64.pkg.tar.zst
```

The output directory uses the release version `0.3.0-rc.4`. The Arch package filename uses `0.3.0rc4-1`. If you downloaded the package separately, run `sudo pacman -U ./q-scp-0.3.0rc4-1-x86_64.pkg.tar.zst` from the download directory.

### Start q-scp

After installation, launch q-scp from the application menu. Run `q-scp --check` to check dependencies or `q-scp --demo` to try both panes with temporary local files.

To run from source, use a Linux graphical session with a Rust toolchain, an OpenSSH client and a font that supports Chinese characters. Run the following command from the repository root.

```fish
cargo run --locked
```

## Interface language

The default is Simplified Chinese. In the right pane, open **主页** (Home) → **设置 / Settings**, select **English** under **语言 / Language**, then click **保存 / Save**. The interface changes immediately and remembers your choice. To switch back, choose **Home → Settings → 简体中文 → Save**. Existing connections and transfers stay active.

## Connect to a server

1. In the right pane, enter an SSH alias, hostname or `user@host`. Leave the port blank to use the OpenSSH configuration or specify a port from 1 to 65535. Usernames and aliases accept letters, digits, dots, underscores and hyphens. Hosts can also be IPv4 or unbracketed IPv6 addresses.
2. Press **Enter** or click **Connect**. OpenSSH reads your local configuration for keys, agents and jump hosts. Set up noninteractive public-key login first. Unlock passphrase-protected keys and load them into your agent. q-scp has no password or verification-code prompt.
3. Check the resolved user, host and port in the right pane. The SFTP server supplies the login directory. Double-click a directory or press **Enter** to open it. **Backspace** goes up one level, **Alt+Left/Right** moves through history and **Tab** switches lists.
4. You can submit another remote path while a directory is loading. For large directories, the first 64 visible entries appear before the full list is sorted. Select All applies only to loaded entries. After a disconnect the previous list is inactive. Reconnecting reloads the last path. If it is unavailable, click **Home** to return to the login directory.

q-scp runs SSH in a separate process and enforces strict host-key checks for the destination. It never accepts new keys or updates trust records automatically. Before your first connection, verify the fingerprint through a trusted independent channel and register the key with OpenSSH. If a key changes, check with the administrator. Configure host verification and noninteractive authentication for jump hosts and custom proxies separately.

## Server home and preferences

- **Quick connections** let you enter an alias or address without saving a server card.
- **Saved servers** are available under **Home**. Click **Add** to enter a display name, address, optional port, group and starting directory. Click a card to connect or its pencil icon to edit or remove it. Search by name, address or group.
- **SSH import** reads `~/.ssh/config` when you click **Import SSH**. Select the aliases you want and confirm. The importer saves only explicit `Host` names. It skips wildcard and negated entries, supports regular include files under `~/.ssh` and handles common patterns such as `config.d/*.conf`. It does not execute directives, modify SSH configuration or copy credentials or proxy settings. OpenSSH applies the current settings at connection time. For complex rules, enter the alias directly.
- **Connection tabs** stay online when you return to Home. Click another card to connect, or select an existing tab or connected card to return to its directory. Background tabs keep receiving responses and retain their history, selection and scroll position. Opening the same address and port reuses its connection. **Disconnect** affects only the current server. Direct server-to-server copies are unavailable.
- **Starting directories** accept absolute paths, `~` and `~/subdirectory`. In **Home → Settings**, the local starting directory takes precedence over the last location. For a new remote connection, q-scp uses the first configured location in this order — the server card's **Open on connection** setting, the remote default, the last location, then the SFTP login directory. Switching tabs leaves the directory unchanged. An inaccessible path shows an error until you choose another location or click **Home**.
- **Fonts** default to Noto Sans, Noto Sans CJK SC and the system sans-serif fallback, in that order. Enter an installed font family in Settings and restart to apply it. Clear the field to restore defaults. On Arch Linux or CachyOS, install `noto-fonts` and `noto-fonts-cjk`. Check font matching with `fc-match 'Noto Sans CJK SC'`.

Preferences live in `$XDG_CONFIG_HOME/q-scp/servers.json`, normally `~/.config/q-scp/servers.json`. The directory uses mode `0700` and the file uses `0600`. The application checks for external changes before replacing the file atomically. Close q-scp before editing it by hand.

```json
{
  "language": "en",
  "local_start": "~/work",
  "remote_start": "/data",
  "font_family": "",
  "servers": [
    {"name": "Compute node", "target": {"host": "ws3", "port": ""}, "group": "Cluster", "start": "~/jobs"}
  ]
}
```

## Paths, completion and favorites

- Press **Ctrl+L** to select the current address, or click **×** in either address bar to clear it. Type or paste an absolute path, a relative path, `~` or `~/directory`. Press **Enter** or click **Go**. Paths are never executed as shell commands.
- **Paste a local or remote file path** to open its parent directory and scroll to the selected file. For a regular file whose name starts with a dot, q-scp also turns on hidden files. Press **F5** to upload from the left pane or download from the right pane into the directory open on the opposite side.
- Type a directory prefix and press **Tab** to accept the first suggestion, or click a suggestion. Press **Enter** to navigate or **Esc** to cancel. Completion uses the current listing and the last queried parent first. Remote queries start after about 200 ms of inactivity. Suggestions exclude regular files and symbolic links.
- Click **Favorites** beside a pane title to save the current directory, open or remove a favorite, or clear that pane's back and forward history. In narrow windows, look for a bookmark or star icon.
- q-scp stores favorites, the last directory, hidden-file visibility, scroll position and two history stacks of up to 128 entries each, separately for the local pane and each server. It prefills the last successful address and port without connecting. After login, it matches saved records against the connection settings and resolved user, host and port.
- If restoration fails, click **Home** to return to your local home or SFTP login directory. Filenames retain their original bytes. Use the list for names the address bar cannot represent exactly.

## SFTP support

Browsing, uploads and downloads use SFTP over SSH. The server only needs to allow SFTP. q-scp does not probe for a remote shell or other transfer tools. The list marks symbolic links separately and does not follow them on double-click. Missing type or size information appears as unknown.

Upgrades ignore the old transfer-method preference and keep servers, favorites, defaults and navigation history. Choosing to overwrite transfers the entire file again, even when size and modification time match. Review legacy staging records before deciding whether to retry.

The unreleased macOS ARM64 and Windows 11 x64 ports use the same SFTP policy. See [M8 filesystem validation](docs/validation.md#m8) and [M9 desktop validation](docs/validation.md#m9) for macOS progress.

## Upload and download

1. Open the destination directory and select files or directories in the other pane. Use **Ctrl**, **Shift** or **Ctrl+A** for multiple selections. You can also select the source first and use **Ctrl+L** in the destination pane to reach a deep path.
2. Check the direction and destination at the bottom. Click **Upload →** or **← Download**, or press **F5** in the source list. The destination is the **open directory in the opposite pane**. Selecting a subdirectory there leaves the destination unchanged. Finish any address edit with **Enter** or cancel it with **Esc**.
3. Each top-level selection creates a task. Collapse the task area to keep browsing. Open **Details** to inspect the source, actual destination, attempts and errors. Directory copies preserve the top-level name, empty directories and hidden contents. Source files remain in place.
4. When switching servers, you can keep transfers running. Each task retains the server and paths it had when queued. When closing the window, you can wait for completion, cancel tasks and exit, or return to the application.

### Drag and drop

Drag a selected item to copy the whole selection, or an unselected item to copy just that item. Drop on blank space in the opposite list or on its address bar to use the open directory. Drop on a highlighted directory row to copy directly into that subdirectory. The bottom bar previews the destination.

Regular files, links, the parent button and the source pane reject drops. Press **Esc** to cancel. Navigation or connection changes invalidate a drag. Drag and drop uses the same queue and conflict rules as the buttons and **F5**.

| Task state | Available actions |
|---|---|
| Name conflict | Skip, keep both or overwrite regular files. Merge, keep both or skip directories. For mismatched types or a destination link, skip or keep both. Keeping both adds a number automatically. |
| Similar conflicts in a batch | Apply the choice to conflicts of the same type in this batch only. Merging directories does not authorize overwriting files inside them. |
| Cancelling | Wait for in-flight operations to finish. Committed files remain. Retrying a cancelled directory scans it again and prompts for conflicts. |
| Failed or partially complete | Resolve permissions, disk space or source changes, then click **Retry**. Fully scanned directories retry only failed children. Interrupted scans restart for unfinished directories. |
| Review required | The server may already have completed the operation. Click **Review** to reread final and temporary file attributes. Inspect the contents before retrying. Review neither removes temporary files nor resumes transfers. Size alone cannot establish success. |

### Recovery after an unexpected exit

Open **Interrupted** (Interrupted tasks) at the top to inspect endpoints, full paths and the last recorded temporary items, even while offline. Reconnect to the original server manually. Choose **Restart transfer** to restart a transfer, or **Review first** to review a legacy staging directory first. If top-level source attributes changed, the first attempt stops for review. For directories, merge and inspect existing items individually. Previous overwrite choices do not carry over.

**Recovery starts a new transfer.** Recorded progress is for inspection only. q-scp leaves old temporary files untouched. **Remove record only** removes only the local task record. Committed files remain and subsequent transfers prompt again for conflicts.

On Linux, state lives under `$XDG_STATE_HOME/q-scp/`, falling back to `~/.local/state/q-scp/` when no absolute path is set. The directory must be private to the current user (`0700`). Navigation and task records (`0600`) contain hosts, usernames, paths and file attributes. They exclude keys, passphrases, agent data and authentication exchanges. A warning appears if the directory is unavailable or locked by another instance. Demo mode leaves these records untouched.

### Transfer limits

- Each active SFTP v3 task uses a separate SSH connection. Up to two tasks per server and four overall can run at once. Tasks waiting for conflict decisions retain their connections. Pending operations never start automatically after a restart.
- Regular files are staged in exclusively created, randomly named files in the destination directory. Uploads require permission to create readable and writable temporary files, set private permissions and query attributes. On servers offering the POSIX rename extension, committing new files requires hard links and overwriting requires POSIX rename. If safe commit is unavailable, the task fails and leaves the old file intact.
- q-scp tries to preserve ordinary permission bits and modification times for files. New directories start with private permissions. Recursion is limited to 128 levels. Representable relative links within the selected tree retain their link text. Top-level links, absolute links, potentially escaping links and special files are skipped. Transfers never recurse through links or write through symbolic-link parents.
- If both endpoints share storage, check for overlap and prevent concurrent changes to the destination tree. q-scp rejects apparent self-copies and destinations inside a source directory. SFTP lacks the concurrency protections of local Linux directory handles.
- Transfers check lengths and recheck source attributes. By default, q-scp does not reread the destination to compute a digest. Verify critical data independently. Byte-level resume is unavailable.

## Desktop shortcuts in development builds

Linux and Windows use **Menu** in the upper-right corner. macOS uses the system File menu. Menu actions follow the same directions as the center buttons. Finish path edits with **Enter** or **Esc**. Restart a drag if the window size or display scale changes.

| Action | macOS ARM64 | Linux / Windows x64 |
|---|---|---|
| Edit the active path | ⌘L | Ctrl+L |
| Select all in a list or text field | ⌘A | Ctrl+A |
| Refresh | ⌘R | Ctrl+R |
| Toggle hidden files | ⌘⇧. | Ctrl+H |
| Close the active connection tab | ⌘W | Ctrl+W |
| Copy from the current list to the opposite pane | F5 or menu | F5 or menu |

On macOS, **⌘H** hides the application. Reopen an idle window from the Dock. **⌘Q** prompts for a decision when tasks are active. Mac defaults to SF Pro and PingFang. Windows defaults to Segoe UI and Microsoft YaHei UI. Custom fonts take precedence after restart.

See [M9 validation](docs/validation.md#m9) for Mac development builds and hardware checks. Windows currently supports browsing only. Transfer buttons, menu actions and drag and drop are disabled.

## Local copy demo (M1)

```fish
cargo run --locked -- --demo
```

Both panes use local directories. By default, q-scp creates samples in a private temporary directory and removes them on normal exit. Directory handles restrict access to the demo roots. Nested roots, symbolic links and mount crossings are rejected. Each top-level item receives its final name only after the copy completes. Existing items are preserved.

1. Press **Ctrl+A** in the left pane to select `Project_A` and `input.toml`.
2. Press **Tab** to switch to the right pane, then **Ctrl+L**. Paste `/data/jobs/01/02/03/04/05/06/07/08` and press **Enter**.
3. Click **Upload →** or press **Tab** to return to the left pane and press **F5**. Open the copied `Project_A` and press **Ctrl+H** to see `.hidden`.
4. In the right pane, use **Ctrl+L** to open `/`. Select `output.log` and click **← Download** to copy it into the current local directory.

To inspect files after exit, supply two existing, independent local directories. This fish example creates a fresh pair and **keeps the files after exit**.

```fish
set demo (mktemp -d)
mkdir "$demo/local" "$demo/server"
echo example > "$demo/local/input.toml"
cargo run --locked -- --demo "$demo/local" "$demo/server"
ls -la "$demo/server"
```

Each pane treats its own test root as `/`. Relative paths, double-click, **Enter**, **Backspace**, **Alt+Left/Right**, **Ctrl+R** and **Ctrl/Shift** selection work in the demo. Pending address edits block copying. Press **Esc** to cancel an edit. The direction buttons always use the opposite pane's open directory.

### Local demo limits

- Use private, nonoverlapping directories. Avoid bind mounts and concurrent changes. Browsing cannot follow links or cross mounts. Links and special files cause the corresponding top-level copy to fail. Maximum recursion depth is 128.
- The demo runs one batch at a time. It stages each top-level item in a temporary directory at the destination and commits without overwriting. Conflicts leave existing items in place and the batch continues. Files and directories use private permissions. The demo does not preserve timestamps or permissions. Wait for copying to finish before closing the window. Cancellation, recovery and conflict choices are unavailable.
- Filenames retain their original bytes. Escaped text in the list is for display only. Use the list to navigate names containing control characters or invalid UTF-8.
- The demo bypasses the SFTP queue. Launch q-scp normally to test real transfers.

See the [development plan](docs/DEVELOPMENT_PLAN.md) and [validation records](docs/validation.md).
