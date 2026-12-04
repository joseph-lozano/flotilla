# Rune spike

Could Flotilla's desktop app move from GPUI (through `gpui-kit` 0.8.1) to
[Rune](https://github.com/anomalyco/rune), Anomaly's GPU-rendered Rust UI framework (the one
OpenCode's new desktop client is built on)? This crate is a first look: the **Add a project**
dialog (`flotilla-app/src/add_project.rs`) ported to Rune, with a fake server thread and the
same states (loading, loaded, filtered, picked, failed).

```sh
cd crates/flotilla-rune-spike
cargo test                                   # a scripted pick-then-add, headless
cargo run                                    # the window; repos arrive after 0.8 s
cargo run -- --snap out.png --scene picked --settle --size 760x520
cargo run -- --tree tree.json --scene loaded # element + accessibility tree
```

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
plain `struct State`, a `fn view(&State, &mut Cx<State>) -> El`, and handlers that take
`&mut State`. Nothing needs notifying: `view` re-runs after any handler or `AppHandle::update`.
The spike leaves out the setup-scripts half of the dialog, so its length isn't a fair comparison.
Still, the `cx.listener` / `cx.new(InputState)` plumbing goes away, and the GPUI and Rune trees
read about the same row for row.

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
| `flotilla-theme.json` (`ThemeSet`, Day / Night) | `Kit::from_palette` (used here) or a full `Kit` from the JSON | The palette mapping needs care. The picked row above wants a softer fill and darker text |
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
  stick-to-bottom virtual list, macOS and Windows builds (only Linux was built here), and bundle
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
