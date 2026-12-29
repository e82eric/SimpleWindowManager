# SimpleWindowManager

## There are already two other tiling managers for Windows that are much better than this one.
- Workspacer
- Komorebi

(Most features and concepts are copied from these or DWM or I3)

## Overview
I wrote this application to target my specific workflow where 90% of windows come from a few different applications (browser, terminal, IDE, chat, email) and I want to have those windows auto layed out for me into tiles and workspaces so that I can quickly navigate between them using the keyboard.  All other windows I let float.

## Install
- You will need to compile the application to install it
  - Install the Rust MSVC toolchain (https://rustup.rs) and the Visual Studio Build Tools.
  - Unpack Zig 0.17 (https://ziglang.org/download) and put its folder on PATH, or have the environment variable `ZIG` name its `zig.exe`. The pickers' font library is built with it.
  - Make any configuration/customizations (see [User configuration](#user-configuration))
  - Run `.\build.ps1`
  - From an elevated PowerShell, run `.\install.ps1` to copy the build to `C:\Program Files\SimpleWindowManager`
  - Run `C:\Program Files\SimpleWindowManager\simple-window-manager-rs.exe` (the application requests elevation)
  - Run the installed copy rather than `target\release`: SWM runs as administrator, so it must start from a folder only administrators can write to. Otherwise any program running as you could replace the exe, or plant a DLL beside it, and get administrator rights the next time SWM starts.
  - Error logs are written to a `logs` folder beside the executable.

```powershell
cargo test
cargo build --release
& .\target\release\simple-window-manager-rs.exe
```

## Implementation
- Moving between workpsaces is implemented by moving the windows that are not assigned to a monitor to screen coordinates that are outside of display monitor.
  - This seems to provide the cleanest transitions but when the window manager is stopped the window remain positioned outside of the display and can be a pain move back onto the screen.
  - There are  a couple programs that have logic to guard against this (SSMS, Visual Studio, ConEmu),  these can be configured to fallback to using minimize un-minimize as the hide unhide method.  This works but the transitions are a little awkward. 

## Features
- Workspaces
  - Define up to 9 different workspaces along with rules about which windows will be managed by the workspace.  (Usually defined by the process name, window class, window title or any combination of those).  Windows matching these rules will automatically be layed out by the workspace in its current layout
- Layouts
  - Tile Layout
  - Monacle
  - Deck (hybrid of Tile and Monacle where the main position is fixed and the windows in the secondary position can be cycled through) 
- Scratch Windows
  - Simple short lived terminal application mapped to key bindings.
- Scratch Menus
  - A really simple generic menu/filter that can be used as a launcher, window switcher etc (similar to fzf)
- KeyBindings
  - Map keybindings to arbitrary commands

## Key Bindings
The default key bindings are defined in `default_user_config.rs`.

## Tile Layout

https://user-images.githubusercontent.com/811029/196359396-70a04129-12e9-4ff3-8ef4-2f8f8a10c90a.mp4

## Monacle Layout

https://user-images.githubusercontent.com/811029/196359466-7dc2b2d1-75a7-4eb8-8fd7-f9d18356ecd9.mp4

## Deck Layout

https://user-images.githubusercontent.com/811029/196359506-d070da87-9949-45de-a045-3a8254fdd4c0.mp4

### Multiple Workspaces

https://user-images.githubusercontent.com/811029/196359562-a419c46f-ecd6-43f6-9deb-5f10eb2f231d.mp4

## Menus
Below is an example workflow using the Programs Menu (Alt-P) to open VS Code and then using the same menu to open notepad, then  the List Processes Menu (Super-9) to kill the notepad process, and then the List Windows Menu (Alt-Space) to find the NeoVim window switch to that workspace.  The definitions for these windows are included in the sample config,  adding custom workflow using menus is intended to be easy using shell commands or custom c functions.

https://user-images.githubusercontent.com/811029/218302288-3829d11d-67af-411c-8c8d-f174193583b9.mp4

## Scratch Windows
Below is an example workflow using a scratch terminal defined as the NeoVim terminal with powershell running inside of it to quickly toggle the terminal generate a new guid and copy it into a editor

https://user-images.githubusercontent.com/811029/218302270-1b8a65aa-1bd2-44a8-b023-62557ad45c55.mp4

## Moving windows between workspaces

https://user-images.githubusercontent.com/811029/196359630-66a98674-c604-4a3a-959c-f85b0aed9d8c.mp4

## Multiple Monitors

https://user-images.githubusercontent.com/811029/196359680-c7d45b94-3edc-409f-97f8-715abe833925.mp4

## Mouse Support
There is some support for using the mouse.
- If you drag a managed window into another client space a drop overlay will be show and if dropped the window will be moved to that location.
- If you drag a unmanaged/float window while holding ALT (default modifier) you will be able to move the window to another client area.
- If you hold down the ALT (default modifier) and drag your mouse you will be able to resize the x offset of the workspace.

## UI and window-manager threads

The main thread owns the input hooks, bar windows, and menu orchestration.
`swm-window-manager` owns the runtime, window-event hooks, window positioning,
and the border and drop-preview windows. All menus use a SimpleWindowManager-owned egui tool window on the dedicated `swm-egui-window-menu` thread. Its window persists while hidden; its swap chain and textures do not. SWM no longer starts NFM's Skia picker runtime or its presentation thread.
The `swm-drawing` thread draws the bars, the menus and the border's pieces with wgpu on
one device, so no window's thread waits for that; a menu only waits for its first frame
before its window shows, for half a second at most.

The text of a menu's preview is drawn on the same device by npicker's line renderer, in
the JetBrains Mono that comes with Ghostty, as nterm draws a terminal's. The font is opened
when a menu first shows a preview, and each preview has a thread of its own for its text.
What draws it is Ghostty's font library, built with Zig from a fork of Ghostty that
Cargo.toml names. Its `build.rs` runs the `zig` of the environment variable `ZIG`, which
`build.local.ps1` can set (`$env:ZIG = 'C:\zig\zig.exe'`), or else the one on PATH, and
says so if there is none or it is of another version. The first build fetches the
library's packages.

Keyboard hooks recognize compiled bindings and make the swallow/pass-through
decision immediately. Window-manager actions use a bounded, nonblocking queue;
menu requests use a separate UI queue. A full worker queue therefore does not
prevent opening the commands menu. New shortcut presses that cannot be queued
pass through; already swallowed key presses retain matching suppression of
repeats and key-up events.

The worker publishes immutable snapshots for bar painting and menu data. The UI
keeps the last snapshot if publication is in progress, and never reads the
runtime lock. Workspace/client information can remain stale while the worker is
blocked, but the bar can still repaint and menus can open. Window-manager actions
still wait for the worker; this split does not make Win32 positioning calls
asynchronous or give them a timeout.

Mouse releases carry their original screen coordinates and gesture identity.
An old release cannot complete a newer drag. If a release cannot be queued,
the worker cancels drag state when it resumes. Menu-close messages carry an
explicit session identity so late cleanup cannot close a newer menu. Confirmed
window, program, and command selections execute even if another menu has opened.
Selection cleanup does not request focus restoration; cancellation does.

For manual validation, temporarily block a test application's UI thread and
trigger a workspace operation involving it. While the worker is stalled, verify
that the bar repaints, its launcher button opens the commands menu, and typing in another
responsive application works. After recovery, check workspace changes, dragging,
empty workspaces, and closing/reopening menus. Also test quitting during the
stall: shutdown waits at most 500 ms for the worker before allowing process exit.

Worker command traces include `sequence`, `command`, and `queue_delay_us` to
distinguish queued work from time spent executing it.

## egui window switcher

The `ShowPicker(&builtin_pickers::WINDOWS)` binding now opens `nfm-egui` (the default configuration
uses Alt+Space). SimpleWindowManager creates and owns the Win32 popup, its
swap chain and Win32 message loop directly. Windows keyboard, text/IME, pointer and
clipboard input is translated into egui events; neither eframe nor winit is used. NFM provides window
enumeration, immutable HWND payloads, background fuzzy search and the picker UI.
The popup is a tool window, so it is excluded from normal window management and
the picker itself. Opening refreshes the candidate list; closing keeps the
window and its egui context for the next opening, but not the swap chain and textures. Startup creates the popup without showing it or
taking focus. Window/process/filesystem sources are refreshed when their menus
open.

Type to filter, use Up/Down or Ctrl+N to navigate, and Enter/double-click to switch
to a window. Escape, Alt+F4 or losing focus dismisses the menu. Ctrl+C copies the
selected row. Selection uses the existing worker window command; cancellation
uses the existing session-checked focus-restoration path. Opening another menu
silently hides this one. NFM owns enumeration, picker interactions, and live DWM thumbnails for the selected window.

Rebuild and restart the window manager to try the updated binding.

The native smoke example exercises the host without installing hooks or starting
a second window manager. It briefly opens the popup and sends input only to that
window, checking the selected HWND, Escape, reopen, hide and shutdown. It requires
an interactive desktop with at least one application window:

```powershell
cargo run --example egui_window_menu_smoke --locked
```
## User configuration

Picker sizes can be overridden in your `configure()` function:

```rust
configuration.picker_result_rows = 7;
configuration.picker_preview_rows = 14;
```

These are the defaults for window, file, program, process, and command pickers.
Result counts are clamped to 1–100 and preview counts to 1–256; available screen
space can reduce the visible counts. Rebuild and restart after changing config.

The default build uses `default_user_config.rs`. To keep configuration in
dotfiles, copy that file and select it in a local wrapper settings file:

```powershell
Copy-Item build.local.ps1.example build.local.ps1
```

The ignored `build.local.ps1` contains:

```powershell
$SwmConfigRs = 'G:\src\dotfiles\simplewindowmanager\config.rs'
```

Edit that path if the dotfiles checkout is elsewhere. The wrapper exports it as
`SWM_CONFIG_RS` for the Cargo process.

Use the PowerShell wrapper to print the resolved path and effective
configuration as normal output before building:

```powershell
.\build.ps1
```


File previews come from npicker's `nfm-preview` resolver. Set
`configuration.file_preview_resolver` to change tool paths, the video frame
position or text highlighting (see `default_user_config.rs`).

The wrapper builds release by default; pass `-Dev` for a debug build, and
`-AsInvoker` for an SWM that does not ask for administrator rights when it
starts: it runs as whoever starts it, and cannot move the windows of programs
that run elevated. An
additional `-Timings` switch generates Cargo's build timing report at
`target/cargo-timings/cargo-timing.html`:

```powershell
.\build.ps1 -Timings
```

An explicit `SWM_CONFIG_RS` environment variable takes precedence over
`build.local.ps1`. If the
selected file delegates to the repository defaults, the delegated
`configure()` implementation is expanded in the output. Direct Cargo commands
do not load `build.local.ps1`; they use `SWM_CONFIG_RS` when set and otherwise
fall back to `default_user_config.rs`.

Relative `SWM_CONFIG_RS` paths are resolved from the repository root. Cargo watches both
the environment variable and selected file, so changing either triggers a
rebuild. The selected file must define:

```rust
pub fn configure(configuration: &mut simple_window_manager_rs::Configuration) {
    // User configuration.
}
```

Configuration is compiled into the executable and changes require rebuilding it.

Run those commands from the repository root. The manager requests elevation;
`build.rs` embeds the `requireAdministrator` manifest.

The Rust menus use shared crates from [npicker](https://github.com/e82eric/npicker),
pinned to `7b74d03` in Cargo.toml.
`nfm-win32` supplies Windows enumeration, process
actions, drive roots, and typed snapshots. `nfm-preview` supplies file-preview
routing, and `nfm-file-system` owns filesystem options
and scanning. SWM does not depend on `nfm-rust-win32host` or compile its legacy
picker runtime, view model, DLL entry points, or Skia menu renderer.
Neither `rust_nfm.dll` nor `LibNfm.dll` is required. The bar also uses egui, drawn
with wgpu on Direct3D 12; SWM has no Skia or OpenGL dependency. Each bar lays its frames
out on its Win32 window thread and leaves them to the `swm-drawing` thread, which owns the
wgpu device, one egui renderer for all windows, and each bar's swap chain and font atlas. Its existing pixel layout, workspace
click targets, 1500 ms status timer, and non-activating tool window remain intact.
Configured Windows fonts are loaded through GDI, with installed JetBrains Nerd
Fonts and egui's default fonts as fallbacks. Text and shadows may differ slightly
from the former Skia renderer.

The standalone restore helper is built at
`target\release\restore_moved_windows.exe`. Pass `--NoRestore` to
preview which off-screen windows and hidden taskbars it would restore.

The port intentionally targets Windows with the MSVC Rust toolchain. Its modules
retain the terminology and control flow of the original C implementation
(tagged `c-final`) while Win32 and
callback unsafety is isolated in `platform`.

## Bar mailboxes

A mailbox is a bar region filled by a producer that SWM runs on a thread of its
own. The producer publishes a count per state and a list of entries; the bar
shows each declared state with a count as its icon and count, and hides the
mailbox while every count is zero. Clicking it, or a key bound to
`Action::ShowMailbox(name)`, opens a drop-down listing the entries; Up/Down or
j/k select one, and clicking it or pressing Enter is sent back to the producer.
Clicking the mailbox again closes the drop-down, as does pressing anywhere else
on the bar, which also does what that press does (such as switching workspace).
Mailboxes sit left of the status segments, in the order they are added.

A mailbox is declared with a name, a producer and a style per state; declaring a
state again replaces its style in place:

```rust
use crate::mailbox::{Animation, Icon, StateStyle};
use nfm_egui::egui::Color32;

configuration
    .bar_mailbox("Agents", my_producer)
    .header("Agents:")
    .state(
        "waiting",
        StateStyle::icon(
            Icon::glyph("●", Color32::from_rgb(0xfb, 0x49, 0x34))
                .animation(Animation::Pulse { min: 0.4, period: 1.0 }),
        ),
    );
```

An icon is a glyph from the bar font, or a shape drawn by a function in your
config: `Icon::drawn(my_shape, color)` with
`fn my_shape(painter: &egui::Painter, area: egui::Rect, color: egui::Color32)`.
The bar applies the animation first, so the shape only fills `area` in `color`.
It runs on the bar thread on every frame while animated, so it must only draw.
Animations are `Scale` (grow and shrink), `Pulse` (fade) and `Frames` (step
through glyphs); the bar repaints quickly only while an animated state shows.

A producer of your own is a `fn(MailboxSender)`, or a closure holding its
settings, that loops: it calls `publish(MailboxState { counts, entries })`, which
repaints only on a change, and `wait_event(timeout)` for `Opened`, `Closed` and
`Activated { id, how }`, where `how` is `Click` or `Enter`. SWM keeps only the
latest publication. To show an entry, a producer passes any `PickerRequest` to
`show_picker(request)`; `document_picker::DocumentPicker` lists parts
of a styled document and previews the whole document at the selected part.
npicker's `nfm_markdown::DocumentWriter` writes such documents from lines and
markdown, and `StyledDocument::from_lines` has them shown.

The drop-down is SWM's: it opens below the mailbox or centered, closes on a
second press, and sends the producer those events. A mailbox gives it content of
its own with `picker`, a function from the entries about to be listed to a
`MailboxContent`:

```rust
use crate::mailbox::MailboxContent;

configuration.bar_mailbox("Agents", my_producer).picker(|_state| {
    MailboxContent::cards()
        // Another column on each card, placed by an NFM row template.
        .columns(
            &["Branch"],
            "Source:muted|Branch:accent|Time:right:muted;Title:title;Detail:muted",
            |entry| vec![entry.field("branch").unwrap_or_default().to_owned()],
        )
        // A command for the selected entry, in the command palette (Ctrl+Shift+/).
        .command("Copy branch", |entry, drop_down| {
            if let Some(branch) = entry.field("branch") {
                drop_down.copy(branch);
            }
        })
});
```

`MailboxEntry::fields` holds what a producer knows of an entry beyond what the
cards show, by name, for that content to use. A template can place the built-in
columns `Source`, `Title`, `Detail` and `Time` too; `MailboxContent::dot(color)`
is a value that a column styled `icon` shows as a dot.

## Extensions

Extensions are opt-in features in `src/extensions`, built and tested with SWM
and registered from the configuration with one call. An extension uses only
SWM's public API, the same API a configuration has, so one can be copied into a
configuration and changed there.

`extensions::claude` and `extensions::codex` each describe an agent's sessions
as a kind of entry for a mailbox folder: the shape of its badges on the bar
(Claude's spark, a ring for Codex) and the viewer for a session. The viewer is a
picker with a row per prompt, newest first, and the conversation in the preview
with the agent's markdown laid out and its code highlighted, centered on the
selected prompt, with copy mode and quick select. A line stands for each tool
call, command, file change and search. The sessions themselves reach the bar
through the agents' hooks (see [Agent hooks](#agent-hooks)), which write entries
with `"kind": "claude"` and `"kind": "codex"`.

```rust
use crate::extensions::{claude, codex, spool};

spool::register_with(
    configuration,
    spool::SpoolOptions::named("Agents")
        .kind(claude::kind(claude::ClaudeOptions::default()))
        .kind(codex::kind(codex::CodexOptions::default())),
);
```

`ClaudeOptions` and `CodexOptions` set the badge's color while running (`claude`,
`codex`), the preview's markdown
theme (npicker's `nfm_markdown::Theme`, with the bat theme for code; change what
`conversation::theme()` gives), the selected prompt's highlight, the
speakers' colors, `full_pane`, which opens the session filling the monitor up
to the bar (Ctrl+Shift+F switches back), and `show_attached`, which has each
session's card say whether its agent is still running. `claude::spark` draws Claude's spark for
`Icon::drawn` in a state's style.

Codex's session files are its own and their format is not documented. The viewer
reads the records it knows, as Codex has written them since July 2026, and passes
over the rest, so a Codex that changes them shows less rather than failing.
`extensions::conversation` is what both viewers write to, for a viewer of your
own.

`claude::grep_command` is `GrepClaudeSessions`, a command for the Commands
picker that searches every Claude Code conversation:

```rust
configuration.picker_command(claude::grep_command(claude::ClaudeOptions::default()));
```

Accepting its row asks for the text to find. Enter there lists each prompt and
reply containing it, ignoring ASCII case, newest conversation first, as the
search finds them; the query then fuzzy-finds among those. The preview shows
the whole message with the matching line marked, and Enter opens the message's
conversation. Esc goes back a step each time: from the conversation to the
matches, to the search text, to Commands. The matches' command palette
(Ctrl+Shift+/) has **Copy resume command**, which copies the PowerShell command
that resumes the selected match's conversation: it changes to the folder the
conversation was started in and runs `claude --resume` with its id.

`Configuration::picker_command` lists a command of your own the same way: a
`PickerCommand` has a name, the argument it asks for, and a function that is
given the argument as typed and returns the picker to show on top, or an error
to show beside the argument.

### Mailbox folders

`extensions::spool` fills a mailbox from entry files that other programs write
to a folder, so anything that can write a file can report to the bar: a build
wrapper, an agent's hooks, a scheduled task. SWM only reads the folder. It listens
for nothing, and runs nothing an entry names. (It connects out only for
[mailboxes of other machines](#mailboxes-of-other-machines), if you list any.)

```rust
use crate::extensions::spool;

// A mailbox of its own, with a style for each state below.
spool::register(configuration, "Builds");
// Or the producer and the drop-down's content alone, for a mailbox declared and
// styled by hand.
let options = spool::SpoolOptions::named("Agents");
configuration
    .bar_mailbox("Agents", spool::producer(options.clone()))
    .picker(spool::picker(&options))
    .header("Agents:")
    .state(spool::STOPPED, StateStyle::icon(Icon::glyph("■", Color32::GOLD)));
```

The folder is `%LOCALAPPDATA%\swm\mailbox\<name>` (`SpoolOptions::directory` names
another). Each entry is one file, `<id>.json`, where the id is letters, digits,
`.`, `_` and `-`:

```json
{ "state": "running", "source": "nterm", "title": "cargo build --release",
  "detail": "", "time": 1731200000,
  "pid": 1234, "started": "133754961234567890",
  "log": "C:\\path\\build.log", "kind": "codex" }
```

`spool::register_with(configuration, SpoolOptions { full_pane: true,
..SpoolOptions::named("Agents") })` is `register` with options: where the folder
is, how long finished entries are listed, and how logs
open.

Only `state` is required. `spool::register` styles `running`, `waiting`, `failed`,
`stopped` and `done`; a state the mailbox does not declare is listed but not
counted on the bar. `time` is seconds since 1970, and defaults to when the file was
written.

- **Writing.** Write a temporary file beside the entry and rename it over the
  entry, so SWM never reads half a file. Writers remove their own old entries;
  SWM never writes to the folder.
- **Work in progress.** An entry with a `pid` holds its state only while that
  process runs (`started`, the process's creation time as a FILETIME, guards
  against the pid being reused). When the process is gone the entry shows as
  `stopped`, so a build that was killed does not stay `running`. Entries for
  finished work leave `pid` out, and are listed for `SpoolOptions::keep_for`
  (2 days).
- **Only if it takes long.** An entry with `"delay": 5` is not listed until 5
  seconds after its `time`. A writer can then report every command it starts and
  remove the entry of one that ends sooner. If the entry's process ends before
  the entry was ever listed, it is not listed at all.
- **Kinds.** An entry can say which kind it is, `"kind": "codex"`, and the
  configuration can give a kind badges and a viewer of its own with
  `SpoolOptions::kind(spool::Kind::new("codex", shape, color).viewer(show))`.
  The kind's entries then have the states `codex-running`, `codex-waiting` and
  `codex-done`, which `register_with` declares in the kind's shape, and their
  logs open with `show`, a function from the log's path and a title to a picker.
  `failed` and `stopped` stay shared. An entry only names a kind: one the
  configuration did not give has the plain states and a text log.
- **Opening an entry** shows its `log` in a picker: text with a row per error and
  warning, or what its kind's viewer shows. An entry without a log has nothing
  to open.
- **A kind's own fields.** Any other text in an entry, such as
  `"branch": "main"`, is kept with it and means nothing to the folder: it is for
  the entry's kind. `Kind::command(name, run)` lists a command in the
  drop-down's command palette (Ctrl+Shift+/) while entries of the kind are
  listed, and runs `run` with the selected one. `Kind::note(note)` puts a short
  note on each of the kind's cards, after the source. Both are given the listed
  entry, whose `fields` hold that text.
- **Agents' sessions.** The Claude and Codex kinds use two such fields, which
  the agent hooks below write. `"resume": "claude --resume <id>"` is a command
  line that opens the session again: **Copy resume command** copies it, and SWM
  never runs it. `"attached": "40472:133754961234999999"` names the agent's
  process, by its ID and creation time: with
  `ClaudeOptions { show_attached: true, .. }` (and the same in `CodexOptions`)
  each session's card says whether it is `attached`, with a green dot and the
  process ID, or `not attached`.
- **Limits.** 200 entry files of at most 64 KiB, and the last 512 KiB of a log.
  The files are read as the desktop user rather than as elevated SWM, so an entry
  cannot have SWM read a file that user could not.

`mailbox\SwmMailbox.ps1` writes entries from PowerShell 7. Dot-source it at the
end of your profile and have the prompt report every build that takes 5 seconds
or more, with nothing to type:

```powershell
. C:\src\simplewindowmanager\mailbox\SwmMailbox.ps1
Enable-SwmMailboxPrompt                  # -Mailbox Builds -After 5
```

The entry is `running` while the command runs, then `done`, `failed` (with the
exit code, when a program gave one) or `stopped` after Ctrl+C.

Only a line that runs a command on a list is reported: `build*` (so
`.\build.ps1`), `msbuild`, `cargo`, `dotnet`, `npm`, `make` and other build tools,
wherever in the line they run (`cd x; cargo build`). `-Report` replaces that list.
A pattern is a command's name, or its name and first arguments (`git clone`), with
wildcards; `-Report '*'` reports every command. A second list keeps a line from
being reported even so, for programs you sit in rather than wait for: `nvim`,
`ssh`, `claude`, `cargo run` and the like, replaced by `-Ignore`. The lists are
`$SwmMailboxPromptReport` and `$SwmMailboxPromptIgnore` in the script.

It wraps the prompt and PSReadLine's line reader, whatever they already are, and
costs about 2 ms a command.

To report a command that is not on the list, or to also keep its output, wrap it
instead:

```powershell
mbx { .\build.ps1 }                                  # Invoke-SwmMailboxCommand
mbx -Title 'nterm release' -Log { cargo build --release }
```

That entry is `running` while the command runs, then `done`, or `failed` when it
throws or ends with an exit code. Ctrl+C reports `stopped`, and so does SWM itself
if the shell is killed. Without `-Log` the command writes straight to the
terminal, keeping its colors and progress display. With `-Log` its output also
goes to a file that opening the entry shows; most tools then print plainer output,
as they do into any pipe. `Set-SwmMailboxEntry` and `Remove-SwmMailboxEntry` write
entries for anything else.

#### Agent hooks

`mailbox\agent-hook.ps1` reports Claude Code and Codex sessions to the `Agents`
folder from their hooks: `running` after a prompt, `waiting` when the agent asks
for permission, `done` when the turn ends. It uses only the agents' documented hook input, and
one script serves both. It prints nothing and always exits 0; problems are
appended to `agent-hook.errors.txt` in the folder.

An entry names the agent's process, so the list can say the session is
attached, and the command that resumes it. `SessionStart` gives a session that
is opened again the process it is open in now, and `SessionEnd` takes it off a
finished one, which then has only its conversation to show.

Claude Code, in `~/.claude/settings.json`, with the same hook under
`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `PermissionRequest`, `Notification`, `Stop`
and `SessionEnd`:

```json
{ "hooks": { "Stop": [ { "hooks": [ {
  "type": "command", "async": true,
  "command": "pwsh.exe",
  "args": ["-NoProfile", "-File", "C:\\src\\simplewindowmanager\\mailbox\\agent-hook.ps1", "claude"]
} ] } ] } }
```

Codex, in `~/.codex/hooks.json`, with the same hook under `SessionStart`, `UserPromptSubmit`,
`PostToolUse`, `PermissionRequest`, `Stop`, `Interrupt` and `SessionEnd` (Codex
asks you to trust new hooks with `/hooks`):

```json
{ "hooks": { "Stop": [ { "hooks": [ {
  "type": "command",
  "command": "pwsh -NoProfile -File C:\\src\\simplewindowmanager\\mailbox\\agent-hook.ps1 codex"
} ] } ] } }
```

Each event starts PowerShell, about a quarter of a second; `async` keeps that
from delaying Claude. Claude Code has no hook for a turn stopped with Escape, so
the hook leaves that entry `running`; SWM reads the end of the session's
transcript instead, and lists a turn Claude Code recorded as interrupted as done,
with `Interrupted` as its detail. A kind of your own does the same with
`Kind::ended`, which is asked how the work in a running or waiting entry's log
ended, if it has.

#### Mailboxes of other machines

A mailbox can also list the folders of the same name on other Windows machines,
so agents and builds that run there show on this machine's bar. Each entry is
listed under its machine's name, `vm · claude · src/nterm`:

```rust
let remotes = spool::Remotes::new().machine("vm", "me@192.168.56.10");
spool::register_with(configuration, spool::SpoolOptions::named("Agents").remotes(&remotes));
spool::register_with(configuration, spool::SpoolOptions::named("Builds").remotes(&remotes));
```

`machine` takes the name to list the machine under and what `ssh` is given to
find it: `user@host`, or a `Host` of your ssh configuration. The same list given
to several mailboxes is one connection to each machine.

For each machine SWM keeps an `ssh` running, as the desktop user, that runs
`swm-mailbox.exe watch` there and reads what it prints: the entries of that
machine's folders, whether each one's process runs there, and its log as it
grows. SWM only connects out, and only to the machines listed. The `ssh` asks
nothing, as there is nowhere to answer, and forwards nothing: the machine must
take a key or an agent, not a password, and its host key must already be known,
so connect once by hand (`ssh me@host`) and accept it. `swm-mailbox watch`
listens for nothing and ends when the connection does. Nothing else is needed on
the other machine: not SWM, and no service.

Set a machine up from this one, after `build.ps1`, which builds
`swm-mailbox.exe` beside SWM:

```powershell
.\mailbox\Deploy-SwmMailbox.ps1 -Address me@192.168.56.10 -Hooks
```

It copies `swm-mailbox.exe` and the hook scripts to `%LOCALAPPDATA%\swm\bin`
there. With `-Hooks` it also adds Claude Code's hooks to that account's
`~/.claude/settings.json`, leaving the rest of the file as it is (the file as it
was is kept beside it as `settings.json.before-swm-hooks`); without, it says how
to. For builds, add the two lines it prints to that machine's PowerShell profile.
Run it again to update a machine, and with `-Remove` to take everything out
again. `Remotes::machine_with` names another place for `swm-mailbox.exe` there.

- **What a machine says is only text to show.** SWM never looks for a process
  an entry of another machine names, and never opens a path it names: an
  entry's log is the copy SWM keeps of what the machine sent of it, in
  `%LOCALAPPDATA%\swm\remote\<machine>\<mailbox>`. That is the end of the log,
  512 KiB of it at first, so a long conversation opens at its later part.
- **Not connected.** While a machine is not heard from, its entries stay as they
  were, and the running ones say `vm not connected since 14:02`: the work there
  may well be going on. SWM tries again after 5 seconds, then less often, up to
  once a minute. Why a connection ended is in SWM's error log, once each time
  a machine goes quiet, with the last lines `ssh` said.
- **Versions.** `swm-mailbox` says first which version its messages are. SWM
  lists nothing of a machine with another version and says in the error log
  which side to update.
- **To see what SWM sees**, `swm-mailbox show vm me@192.168.56.10` connects the
  same way from a terminal and prints what would be listed, or why nothing is.
- **Not yet.** A session's card says `not attached` for another machine's
  sessions, whatever is true there. Linux machines are not supported.

## Implemented surface

The Rust executable includes the native Win32 event and input hooks, live
window routing, all layouts, workspace/monitor movement, taskbar handling,
bars and status segments, focus border, drag/drop and resize handling,
minimize-to-hide cloaking, command/process/service/window/program/file menus,
the diagnostic buffers, and the single-instance lifecycle. NFM's picker control,
sources, and preview helpers are compile-time Cargo dependencies.

Services, float logs, client logs, error logs, and configuration state use a shared
structured egui picker. Existing log columns and error/configuration detail previews
are retained. Services expose State and Service columns. Structured `/` filters,
sorting, display selection, copying, and keybinding help use the shared picker.
Enter closes these read-only menus; Escape, Alt+F4, and focus loss dismiss them.
Closing restores focus through the same session-checked path as other menus.

Selecting another menu from Commands keeps the native popup visible and focused.
Each opening builds a fresh picker; all menu types share NFM's adapter, which
preserves typed payloads and each source's search behavior.
The last complete frame remains visible while the
main thread resolves the command. Ordinary commands and dismissal still close
the popup. Replacement resets the query and suppresses the accepting Enter event.

The `restore_moved_windows` binary moves off-screen windows back onto the
display and unhides hidden taskbars.

## egui filesystem menu

`ShowPicker(&builtin_pickers::FILE_SYSTEM)` uses the same persistent, undecorated egui window as the window
switcher. NFM streams filesystem snapshots into the shared egui picker while
scanning continues. The initial scan retains the existing five-level limit;
entering a directory searches its subtree. Closing or navigating cancels the old
scan and pending preview work.

Enter/double-click enters a directory or opens a selected file using the existing
program action. Ctrl+U goes to the parent (or back to the drive roots). Ctrl+P
toggles previews, Ctrl+PageUp/PageDown scrolls them, Ctrl+C copies the path, and
Escape dismisses the menu.

Previews use npicker's `nfm-preview` resolver: text and source files are
highlighted in process, `ffmpeg` decodes images, and `ffprobe` plus `ffmpeg`
find a frame at 25% of a video's duration. Directories show a sorted entry
list. `ffmpeg` and `ffprobe` must be on PATH for media. Images preserve their aspect
ratio and fit the preview area. Completed previews are cached during scrolling;
replacement previews retain the previous display until ready.
The native smoke example also checks filesystem typing and exact file selection
with previews enabled, without capturing the desktop.
## Registered pickers

Every menu is a `&'static PickerConfig`: a display name plus a source describing
what to list. `Action::ShowPicker(picker)` opens it from a keybinding or command.
The kinds SWM ships and its built-in pickers live in `builtin_pickers`:

| Static | Name | Source |
| --- | --- | --- |
| `WINDOWS` | `ListWindowsMenu` | `Windows` |
| `PROCESSES` | `ProcessListMenu` | `Processes` |
| `COMMANDS` | `ListKeyBindings` | `Commands` |
| `FILE_SYSTEM` | `FileSystemMenu` | `Files` (launches the selection) |
| `SERVICES`, `FLOAT_LOGS`, `CLIENT_LOGS`, `ERROR_LOGS`, `CONFIGURATION_STATE` | `ServiceListMenu`, `FloatLogsMenu`, `ClientLogsMenu`, `ErrorLogsMenu`, `ConfigurationStateMenu` | `Data` |

Bind a built-in with `Action::ShowPicker(&builtin_pickers::WINDOWS)`.
`register_picker` keeps a picker you define for the life of the process and returns
the reference to bind; `configuration.pickers` lists every picker. `Files`
pickers either launch the selection (`FileAction::Launch { elevated }`) or pass its
path to a callback (`FileAction::Callback`). `Data` pickers take a
`fn(&Configuration) -> DataTable` that builds read-only rows each time the
picker opens.

```rust
use simple_window_manager_rs::{
    builtin_pickers::{FileAction, Files},
    commands::Action,
    picker::PickerConfig,
};
use std::{io, path::PathBuf};

// SWM runs elevated; std::process::Command would start Rider elevated too.
fn open_solution(path: PathBuf) -> io::Result<()> {
    simple_window_manager_rs::process::start_program_as_explorer_user(
        r"C:\Tools\Rider\bin\rider64.exe",
        &[&path.to_string_lossy()],
    )
    .map_err(io::Error::other)
}

// Inside configure(configuration):
let solutions = configuration.register_picker(PickerConfig::new(
    "RiderSolutions",
    Files {
        options: nfm_file_system::FileSystemPickerOptions {
            roots: vec![r"C:\src".into(), r"G:\src".into()],
            files_only: true,
            search_string: Some(".sln$ ".into()),
            ..Default::default()
        },
        action: FileAction::Callback(open_solution),
    },
));
configuration.command_create("RiderSolutions", Action::ShowPicker(solutions));
```

New kinds implement the three traits in `picker`: `PickerSource` (runs on the UI
thread and captures data from the configuration), `PickerRequest` (builds the
control on the picker thread) and `PickerView` (draws it and returns an
`Outcome`). The host sizes the window from the view: a header row when
`has_header` says the source shows one, and the preview pane while NFM reports it
visible, resizing when Ctrl+P toggles it. An outcome is a cancellation, a
failure, an `Action` to run as a keybinding would (a `ShowPicker` action swaps
pickers without closing the window), or a `RuntimeCall`: picker-specific code
run with the window-manager runtime after the picker closes. A runtime call
blocks window management while it runs, so slow work belongs on its own thread.
The host, UI and worker know nothing about individual kinds.

Empty roots use NFM's drive list. File pickers use NFM's existing
filesystem picker, including directory navigation, previews, and cancellation.
`search_string` sets the editable initial query; it is not an enforced extension
restriction. NFM owns scanning and search without a separate SWM filtering source.
Callbacks run on SWM's worker after the menu closes;
spawn separate work for lengthy tasks. Returned errors appear in SWM's error log.

## egui programs menu

`builtin_pickers::program_launcher(name, directories, elevated)` builds a `Files` picker
for program launchers; the default configuration registers
`ProgramLauncherMenu_not_elevated` and `ProgramLauncherMenu_elevated` over the
Start Menu directories. Each streams file-only results with
the existing five-level scan limit. Previews are hidden initially,
keeping the compact desktop layout. Selection preserves the existing normal or
elevated program action; cancellation restores focus through the menu session.
The native smoke test verifies the selected path and elevation flag for both
launchers without executing the selected program.
## egui process menu

`ShowPicker(&builtin_pickers::PROCESSES)` uses the shared egui host and NFM's typed process snapshots.
The Name, PID, WorkingSet, PrivateBytes and CPU header follows the structured
query, with the existing structured filtering and Tab completion. Ctrl+P toggles
the details preview, initially hidden as in the Skia menu. Ctrl+R refreshes while
preserving the query; Ctrl+K terminates the selected PID and refreshes the list.
Enumeration and actions run on background workers, retaining the displayed rows
and preview during refresh. Errors and successful termination are shown in the
menu. Enter and Escape close it through the existing focus-restoration path.

Tests cover header rendering, structured PID filtering, preview toggling,
same-count CPU updates, refresh and termination of a disposable test process.
The native smoke test opens and dismisses the process menu without desktop capture.
The process query UI includes the Skia-style `/` completion menu. Use Up/Down
and Enter or Tab to build filters, sorts and display expressions; Escape dismisses
suggestions first. For example, `/:CPU>=10 /!Descending==CPU` filters and sorts,
and `/#Display==Name,PID,CPU` changes the header and displayed columns.
The commands menu now uses the owned egui host with the original Name, Type, KeyBinding, and Description columns. Structured `/` filters, sorting, and display selection remain available; accepting a row dispatches its configured command name.

Filesystem keyboard parity includes Ctrl+U (parent / drives), Ctrl+P (preview), Ctrl+Page Up/Down (preview scrolling), Ctrl+C (selected path), Ctrl+Shift+C (plain preview text), and Ctrl+Shift+/ (scrollable keybinding help). Escape dismisses help before closing the menu. Query cursor movement, selection, deletion, and paste use the egui text editor.

Command sources are built synchronously from the small in-memory command list on each opening. Existing sessions retain their own immutable snapshots.

Filesystem directory transitions retain the same egui control and its presented rows/preview while the replacement scan begins. Old selections are disabled until replacement results arrive; incomplete empty snapshots do not clear the display. Completed empty directories clear the retained content.

The native egui host presents without waiting for vsync, matching Ghostty. Opening frames discard stale input but still render the picker, avoiding a deliberately blank frame. Repaint requests wake the Win32 message loop directly, including while hidden; there is no hidden-window sleep. A separate native popup still requires window visibility and focus transitions. The host never registers raw input, attaches input queues, or injects modifier events into Windows. SWM's global keyboard hook remains unchanged.

The egui windows picker displays a live DWM thumbnail of the selected window. Ctrl+P or Ctrl+Space toggles preview. Thumbnails preserve aspect ratio, follow DPI and layout changes, and are released when hidden, help opens, the selected window disappears, or the menu closes. SWM owns DWM handles; the shared NFM control only supplies preview bounds.

The egui workflows use NFM's `SharedPicker` for cross-type source replacement.
SWM no longer maintains its own menu item enum, source mapper, or native-source
adapters. NFM preserves transitions and supplies previews and workflow actions;
SWM handles native hosting, presentation, and selection outcomes.

### Picker monitor

SWM's monitor roles are configured with zero-based indices (defaults: primary 0,
secondary 1):

```rust
configuration.primary_monitor = 1;
configuration.secondary_monitor = 0;
```

Primary controls initial monitor selection and default picker placement. Secondary
is used by the default `MoveWorkspaceToMonitor(workspace, configuration.secondary_monitor)` bindings and
`MoveSecondaryFocusedToMain`. Secondary actions do nothing when the target is
missing or hidden. `MoveWorkspaceToMonitor(workspace, monitor)` still targets an
explicit index. These roles do not change Windows' primary display.
Set the monitor roles before registering bindings, since each workspace-move
binding captures its destination index when created.

All pickers (windows, processes, programs, files, commands, services, and data/log
menus) share `Configuration.picker_monitor`. In your Rust configuration:

```rust
use crate::config::PickerMonitor;
configuration.picker_monitor = PickerMonitor::Fixed(1); // Second SWM monitor
// Or follow SWM's focused monitor whenever a picker opens:
// configuration.picker_monitor = PickerMonitor::Focused;
```

The default is `Primary`, which follows `Configuration.primary_monitor`. Indices refer to SWM's zero-based monitor list, not
Windows display numbers. Hidden, missing, or unusable targets fall back to the
first visible monitor. Rebuild and restart SWM after changing the Rust config.
