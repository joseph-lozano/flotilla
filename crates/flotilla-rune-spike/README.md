# Rune spike

Could Flotilla's desktop app move from GPUI (through `gpui-kit` 0.8.1) to
[Rune](https://github.com/anomalyco/rune), Anomaly's GPU-rendered Rust UI framework (the one
OpenCode's new desktop client is built on)? This crate is a first look: the **Add a project**
dialog (`flotilla-app/src/add_project.rs`) ported to Rune whole, over a stand-in for Flotilla's
server that runs on its own threads.

It does everything the GPUI dialog does: gh's states (checking, not signed in, Check again), last
time's list while a fresh one loads ("Refreshing…", "Couldn't refresh"), pages as they arrive,
filtering, taken repos, the pick surviving a fresh list, suggested setup scripts (add, edit,
"From scratch only", remove), Enter to pick then add, Escape and Cancel, errors in place, and a
toast once it's added. It also uses what Rune adds: the dialog and its scrim spring in and out,
rows slide and fade as the filter changes and as a fresh list arrives, the pick's details and
each script row grow open, busy buttons carry a spinner, and Up and Down move the pick from the
search field, scrolling it into view.

Behind it is Flotilla's window as GPUI draws it: the threads sidebar, with the traffic lights in a
title band Rune leaves to the app (`App::titlebar`), and Settings, where Add project opens from.
Its Appearance control works (System, Light, Dark) and cross-fades the window's colours.

```sh
cd crates/flotilla-rune-spike
cargo test                                   # the dialog's rules, and a pick-then-add by clicks
cargo run                                    # the window, on Flotilla Dev's server if it's running
SPIKE_FAKE=1 cargo run                       # the window, over the stand-in server
SPIKE_FAKE=1 SPIKE_FAIL_REPOS=1 cargo run    # the first repo list fails, to try Try again
cargo test -- --ignored                      # reads Flotilla Dev's projects, gh and repos
cargo run -- --list-scenes                   # checking-gh, loading, loaded, picked, adding, …
cargo run -- --snap out.png --scene picked --settle --size 1180x780
cargo run -- --snap out.png --scene acme-suggested --settle --size 1180x780 --scale 1
cargo run -- --tree tree.json --scene loaded # element + accessibility tree
```

With Flotilla Dev running, the window uses its server, through the socket beside its database
(`~/Library/Application Support/Flotilla Dev/run/server.sock`), as the CLI does: your gh account,
your repos, real suggestions, and its projects (taken in the list, and in Settings). Adding a
project adds it to Flotilla Dev for real, and starts its setup. `FLOTILLA_SERVER=/path/to/server.sock`
picks another server on this machine. Settings says which server the window is on.

The stand-in server: gh signs in after 0.7 s; the list comes in two pages (0.5 s, 1.1 s), and
opening the dialog again shows last time's list while a fresh one loads; suggestions take 0.65 s
(`zed-industries/zed`'s fail, `anomalyco/opencode` has `.agents/setup`); adding takes 1.1 s, and
`acme/flotilla-website` fails to show the error in place. `--snap`, `--tree` and `--script` are in
debug builds only (or with Rune's `tooling` feature).

It's its own workspace, pinned to Rune `dev` @ `9c9dfaf`, for two reasons:

- **Rune needs Rust 1.99** (`result_option_map_or_default`). Flotilla's CI and release use
  `stable`, which is 1.97 on this machine. `rust-toolchain.toml` here pins 1.99.1.
- **Rune's patches reach GPUI too.** Cargo only takes `[patch.crates-io]` from the workspace root,
  and Rune patches `wgpu-hal`, `naga` and `accesskit_unix`. GPUI uses the same versions (wgpu 30.0.1,
  accesskit_unix 0.22.1). With the patches in Flotilla's root, `flotilla-app` still compiles
  (checked). Nobody has run GPUI on Rune's wgpu-hal, though, so in a side-by-side migration GPUI
  would draw on a fork it was never tested with.

## What the port looks like

GPUI's `Entity<AddProjectView>` + `Context` + `cx.listener` + `cx.emit` + `cx.notify` becomes a
plain `struct AddProject` the app owns, a view function over it, and handlers that take
`&mut App`. Nothing needs notifying: `view` re-runs after any handler or `AppHandle::update`.
Where GPUI emits an `AddProjectEvent` for the app to turn into a request, the Rune version pushes
the request onto an outbox that the app's `poll` sends. The state, its methods and its rules are
the GPUI view's nearly line for line (`src/add_project.rs`: 705 lines before its tests, against
GPUI's 683, which include 60 lines of snapshot hooks Rune doesn't need). Each script row's
`Entity<InputState>` becomes a plain `TextEdit` in the state. gpui-component's controls, as the
dialog uses them, are `src/ui.rs` (350 lines).

What took thought:

- **Dialog placement.** rune-kit's `Dialog` centres itself, so a dialog whose height changes
  (filtering, the pick's details) moves at both edges. The spike builds its own layer from the
  same parts (scrim, `modal`, `elevate`, the overlay spring) and puts it near the top, as GPUI's
  dialogs are.
- **Theme.** `Kit::from_palette` alone gave a pink light mode. `src/theme.rs` seeds it from
  Flotilla Day and Night and then sets the tokens the dialog shows to the theme's own colours.
  A full migration would map all of `flotilla-theme.json` this way.
- **Controls.** rune-kit's buttons, fields and checkbox carry OpenCode's look (filled fields,
  sheen and shadows on buttons, a fainter disabled state), and its `TextInput` paints the caret
  in the text's colour. `src/ui.rs` builds gpui-component's from Rune's primitives (`row`,
  `text_input`, `hover_fill`, `focus_ring`, `box_shadow`): about 350 lines for the three. A
  migration would grow this into the app's own small kit, as gpui-component is today.
- **Borders.** A Rune border takes no layout space (GPUI's does, border-box), so a bordered
  thing's padding is one point more than gpui-component's to put its content in the same place.
- **Focus.** `El::autofocus` names what a modal focuses when it opens; a field that shows later
  (the search, once gh signs in) or a row added later takes it through `Tx::focus`. A button
  that takes focus from the keyboard only (`keyboard_focus_only`) and leaves it where it was
  on a click (`preserve_focus_on_press`) is gpui-component's button.
- **Dismissal.** The modal is the full-window layer, so the scrim hears its own clicks and can
  leave the title bar's 34 points alone, as gpui-component does.
- **Tooltips.** `Cx::help_look` restyles every `El::help` tooltip in one place.
- **Busy buttons.** A spinner before the label (`ui::Button::loading`).

## Parity with GPUI

Compared state by state with `flotilla-app --features snapshot` under Xvfb at 1180×780, light
and dark: GPUI driven by its snapshot script (plus a few local, uncommitted steps to inject
suggestions, errors and taken repos), the spike by its `acme-*` scenes (GPUI's own three repos)
and `--script`, both windows by `xdotool`. With the same typeface (DejaVu Sans, set by hand),
every box lands within a pixel of GPUI's; the differences left:

- **Typeface.** GPUI uses `.SystemUIFont` (SF on macOS, fontconfig's sans on Linux); Rune
  draws its bundled Inter and has no system UI family (`Family::SystemMono` exists, a
  `SystemSans` doesn't). Text is the same size but a little narrower, so a label's button is too.
- **Extras kept:** springs on the dialog, scrim and rows (GPUI slides the dialog down over
  250 ms); a spinner on busy buttons (GPUI dims them and shows one only where the button has an
  icon); Up and Down move the pick from the search field (they do nothing in GPUI).
- **Where GPUI is wrong, the spike isn't:**
  - With no cached list, a failed first fetch shows "No repos on this GitHub account" and
    "Couldn't refresh" instead of the error and Try again (the server's empty cache reads as a
    list). The spike takes an empty cache as none.
  - Enter adds the project even with Cancel focused. Here a focused button takes its own Enter;
    elsewhere Enter adds, as in GPUI.
  - The content's scroll area cuts the top off the search field's focus ring.
  - The toast draws under Settings' scrim (Settings is a dialog in GPUI). In the spike Settings
    is part of the window behind the dialog, so the toast is on top.
- **Placement:** a tooltip is centred on its element; GPUI hangs a `div`'s at the pointer.
- **Linux only:** GPUI draws subpixel (coloured) text antialiasing here, Rune greyscale; under
  Xvfb with no window manager the window has no focus until clicked, so the search field's
  ring shows only then.

The backend fits as it is. Today `backend.rs` pushes `ServerMsg`s into a `smol` channel that a
`cx.spawn_in` loop drains. Under Rune a thread drains it and calls
`handle.update(|s, _| s.on_msg(msg))`. `AppHandle` is `Send + Clone`.

## Where each part of the app would go

| Flotilla uses (GPUI / gpui-kit) | Rune | Note |
|---|---|---|
| 13 `Render` views, 63 `Entity`s, 87 `emit`s, 194 `notify`s | One `S`, view functions over parts of it, `memo` for heavy subtrees | The biggest rewrite: `app.rs` and `thread_view.rs` hold their logic against `Context<Self>` |
| `smol` + `cx.spawn` / `background_spawn` | `task::spawn` / `task::serve`, `AppHandle::update`, `Latest<T>`, `Tx::wake_after` | Straightforward |
| `Button`, `Icon`, `Tooltip`, `Checkbox`, `Switch`, `Radio`, `Select`, `Spinner`, `DatePicker`, `TimeField` | rune-kit has each | |
| `Dialog`, `Popover`, `PopupMenu`, `context_menu`, toasts | `Dialog`, `Popover`, `Menu`, `context_menu`, `ToastRegion` | |
| `Textarea` composer (auto-grow, submit on enter, IME) + mention menu via `capture_action` | `TextArea::plain()` on `TextEdit` (IME on all three OSes, undo), `on_key`, `PopupList` ("for a composer's @-mention") | `Mark::Pill` could make mentions real chips. `graphemes.rs` may not be needed |
| `Command` palette, `SearchableList` | None built in: `Dialog` + `TextInput` + `PopupList`/`Combobox` + `rune_kit::search` | `palette.rs`'s ranking logic carries over |
| `TextView::markdown`, selectable, custom code-block corner | `rune_kit::Markdown` (feature `markdown`): GFM, selectable, streaming | Code-block action hook not checked yet. Also gains syntax highlighting (80 languages) and a `DiffView` Flotilla doesn't have today |
| `MessageScroller` (virtual list, follow tail, splice, keep place when older pages load) | `virtual_rows`, `ScrollSpec::stick_bottom()`, `scroll_anchor`, `GrowthSpec` | The riskiest view; prototype it next |
| 21 `actions!` + 20 key bindings + key contexts | No action/keymap system: `Chord` matched in `on_key` / `on_key_capture`, `App::menu_item` with key equivalents | A small keymap module to write |
| `cx.set_menus` | `App::menu_item` (macOS, Windows; none on Linux, as with GPUI) | |
| System notifications | `rune-notify` (macOS, Windows toast, freedesktop) | The objc2 permission code may become unnecessary |
| Dock badge (objc2), Linux launcher count (zbus) | `Taskbar::badge` (macOS, Windows; no-op on Linux) | Keep the zbus code |
| `open_url` | `Tx::open_url`: **only http, https, mailto** | `notify::settings_url()` (`x-apple.systempreferences:`) needs objc2's `NSWorkspace` instead |
| `on_open_urls` (`flotilla://`), `instance.rs` | `App::on_open_url`, `rune::single_instance` | `instance.rs` might go |
| `prompt_for_paths`, file drop on the composer | `native-file-dialog` / `Tx::open_files`, `El::on_drop_files` | |
| QR `canvas` + `paint_quad`, usage ring `PathBuilder` | `ImageCache::rgba`, or `Shape` / `Path` | |
| `flotilla-theme.json` (`ThemeSet`, Day / Night) | `Kit::from_palette` (used here) or a full `Kit` from the JSON | `src/theme.rs` maps the tokens this dialog uses |
| `snapshot` feature: 971 lines + about 70 `cfg` hooks, x11rb / Metal capture | Built in: `--snap`, `--tree`, `--script`, `scenes`, `Runtime` for tests, all headless | **Biggest win**: no X server or Metal needed, and real UI tests become possible |

## Risks

- **Pre-release, fast-moving.** No releases: you pin a `dev` rev, the CHANGELOG's one `dev`
  section runs to about 8,000 lines, and 184 change fragments are waiting. Expect breakage on
  each bump, and nine patched crates to keep in step (`scripts/check_rune_pins.py`).
- **No outside pull requests.** The README says they don't take them: you file an issue and
  their agents fix it. Fixes on your schedule would mean forking.
- **Toolchain.** Rust 1.99 at the latest rev. CI's `stable` has to keep up with whatever Rune
  uses.
- **Patched graph.** While GPUI and Rune share a workspace, GPUI runs on Rune's wgpu-hal.
- **Not checked yet:** the markdown code-block action hook, how large threads perform under a
  stick-to-bottom virtual list, Windows builds (Linux and macOS build and run), and bundle
  size.

## Rough size

- **About 15% carries over untouched (around 4.5k lines):** `backend`, `subagents`, `listing`,
  `device`, `fmt`, `drafts`, `instance`, `appimage`, `thread_menu`, most of `notify`.
- **About 30% is logic to re-home:** `app.rs` and `thread_view.rs` state machines, plus the
  test modules.
- **About 50% is view code to rewrite (around 15k lines),** and `snapshot.rs` goes away.

If it goes ahead, a sensible order:

1. The thread view, as a second spike: markdown, a streaming tail, older pages loading.
2. Settings and dialogs.
3. The sidebar and shell.
4. Cut over, then delete gpui-kit.
