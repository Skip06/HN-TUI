# Repository Guidelines

## Project Structure

HN-TUI is a single Rust 2024 binary crate for browsing Hacker News in a terminal. The interface is drawn with Ratatui and uses no external assets.

- `src/main.rs` starts the Tokio runtime and hands control to `App::run`.
- `src/app.rs` owns the event loop, keyboard handling, story selection, and transitions between the story list and comments.
- `src/api.rs` contains the HTTP client, story and comment models, and helpers such as `strip_html`.
- `src/ui.rs` renders both screens and handles layout, text wrapping, and visible key hints. When changing a keybinding, update its handler, the on-screen hint, and the key table in `README.md` together.

## Build and Development Commands

- `cargo build --locked` builds the debug binary using the committed dependency versions.
- `cargo run` launches the reader. Use an interactive terminal with network access to load stories and comments.
- `cargo fmt --check` checks formatting. Run `cargo fmt` to apply fixes.
- `cargo test` runs the Rust test harness.

## Coding Style

Use rustfmt defaults, including four-space indentation. Use `snake_case` for modules and functions and `UpperCamelCase` for types and enum variants. Keep fetching in `HnClient` and screen-specific rendering in `ui.rs`.

## Testing Guidelines

The repository has no automated tests or coverage threshold yet. Place unit tests beside the function under test in a `#[cfg(test)]` module. Use behavior-based names such as `strip_html_decodes_ampersands`.

For navigation changes, run `cargo run`, select a story with the arrow keys, press Enter to read comments, then press Esc and verify the same story is selected. Press Q (lowercase `q`) to quit.

## Commits and Pull Requests

History uses short summaries, sometimes prefixed with `feat:`. Keep each subject focused on one change. In a pull request, describe the user-visible effect and how you verified it. Link a related issue when applicable and include a terminal screenshot for layout changes.
