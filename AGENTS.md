# AGENTS.md

Single Rust terminal editor crate (`hyperion_text_editor`, edition 2024). The actual binary is named **`hy`** (`[[bin]]` in `Cargo.toml`) and release assets are named `hy-<target>.(tar.gz|zip)`. Keep `version` in `Cargo.toml` in sync with release tags (`hy --version` reports the `Cargo.toml` version).

## Commands

- Build: `cargo build` / `cargo build --release`
- Test: `cargo test` (inline unit tests without a TTY, plus Unix-only E2E tests in `tests/pty_e2e.rs` that run `CARGO_BIN_EXE_hy` inside `libc::openpty`)
- Single test: `cargo test editor::tests::insert_tab_adds_spaces_and_moves_cursor` or `cargo test --test pty_e2e`
- E2E PTY tests (`#![cfg(unix)]`, `libc` Unix dev-dependency only): isolate cwd/`HOME`/`HYPERION_CONFIG` in a unique temp dir; `PtySession` sends bytes, waits with `wait_for` (ANSI-stripped output after a byte mark) instead of fixed sleeps, and `Drop` kills/reaps `hy` and deletes the temp dir. Beware `strip_ansi` inserts a space per CSI sequence, and `render_message` truncates to 80 columns — don't assert long strings across styled spans or full absolute paths.
- No rustfmt/clippy config and no test CI workflow; `.github/workflows/release.yml` only cross-builds and uploads `hy-<target>.(tar.gz|zip)` on tags `v*` / GitHub releases.
- `cargo test` and `cargo build` must pass with no warnings (per `CONTRIBUTING.md`).

## Contribution workflow

- Development happens on `develop`; `main` only holds released versions. Branch from `develop` and open PRs against `develop`, not `main`.

## Architecture

- `src/main.rs`: event loop, global key dispatch, file-picker loop, panic hook, tests for key dispatch. All modules are declared here (binary crate, no `lib.rs`), so unit tests live in inline `#[cfg(test)] mod tests`.
- `src/editor.rs`: per-tab `Editor` state (cursor, viewport, undo/redo, selection, clipboard, dirty flag, search state). Most editing operations live here.
- `src/buffer.rs`: `TextBuffer` backed by `ropey::Rope`.
- `src/tabs.rs`: `Tabs` collection; each tab owns its own `Editor` (cursor, buffer, dirty state, undo), while `Tabs` holds the shared `AppConfig`.
- `src/terminal.rs`: raw-mode init/cleanup, keybinding predicates (`keys::*`), user-visible message strings (`messages::*`), event reading, prompt input.
- `src/ui.rs`, `src/syntax.rs`, `src/search.rs`, `src/picker.rs`: rendering, line tokenizer/extension detection, search, fuzzy file picker.
- `src/config.rs`: TOML config discovery (`HYPERION_CONFIG`, `./.hyperion.toml`, `./hyperion.toml`, XDG, `~/.config/hyperion/config.toml`) and `AppConfig` (loaded once via `AppConfig::load()`). `Tabs` loads `AppConfig` once and shares it with every `Editor` via `Editor::with_config` (new tabs don't hit disk). `Editor::new` (test-only) / `Tabs::new` read real cwd/home/env; use `with_config` + `AppConfig::from_toml_str` in tests that shouldn't touch disk or ambient config.

## Conventions and gotchas

- User-facing strings, status messages, comments, README, and CONTRIBUTING are in **Spanish**; keep new user-visible text in Spanish.
- Terminal cleanup: `main` installs a panic hook that calls `terminal::cleanup()`. Any new non-panic early exit must still restore the terminal.
- Rendering and event dispatch are separated so tests can drive `Editor`/`route_key`/`dispatch_non_interactive_key` without entering raw mode. `route_key` returns a `KeyAction` (`Continue`, `Quit`, `OpenPicker`, `Prompt(PromptKind)`); `handle_key` executes prompts (`request_input`) and the file picker (`run_file_picker`) in the real loop. Prefer keeping logic in testable `Editor`/helper methods rather than inline in the `main` loop.
- Unit tests for file/config behavior create unique temp dirs via a timestamp under `std::env::temp_dir()`; follow that pattern instead of fixed paths.
- Columns: `cursor_x`, search matches, selection, and tokens are **char indices**; `offset_col`, `LineViewport.start_col`, and screen X are **visual columns** (`\t` expands to `tab_size` tab stops). Convert with `ui::visual_col_for_char` / `ui::char_col_for_visual` and never emit raw `\t` when rendering; keep `\t` intact in the buffer so files (e.g. Makefiles) save unchanged.
- Prompts: `request_input` returns `Option<String>` (`None` on Esc/Ctrl+C/read error) and must stay testable via `request_input_with`. Cancellation handling lives in pure `apply_prompt_result` (`src/main.rs`), which must not apply partial input.
- Legacy terminals cannot distinguish `Ctrl+Shift+<letter>` from `Ctrl+<letter>` (both send byte `0x01..=0x1A`; `hy` does not enable Kitty keyboard protocol). Universal bindings are `Ctrl+Y` (redo), `Ctrl+Alt+R` (`\x1b\x12`, replace all) and `Ctrl+Alt+C` (`\x1b\x03`, copy line); `Ctrl+Shift+*` are also accepted when reported. Keep `!ALT` in `is_replace_current`/`is_copy_selection` so `Ctrl+Alt` variants never fall through to the plain `Ctrl` actions.
