# HN-TUI

A terminal-based [Hacker News](https://news.ycombinator.com/) reader built with Rust.


## Features

- Browse up to 30 stories per feed from **Top, New, Best, Ask, Show, and Jobs**
- Read threaded comments and original text posts. Replies load on demand in groups of ten
- Open story links directly in your **default browser**
- **Concurrent** story fetching for fast load times
- Clean, scrollable TUI powered by [Ratatui](https://github.com/ratatui/ratatui)

At 110 columns or wider, pause on a story for 300 ms to preview the discussion. Narrower terminals show one pane at a time. Each feed keeps its own selection and scroll position.

Opening an article or focusing its discussion marks a story as read. Previews leave it unread. Muted titles show visited stories and `+12` means the comment count has increased by 12 since your visit. History stores story IDs and counts in `$XDG_STATE_HOME/hn_tui/history.json` (default `~/.local/state/hn_tui/history.json` on Linux).

## Keybindings

| Key       | Action                        |
|-----------|-------------------------------|
| `↑` / `↓`, `k` / `j` | Navigate stories or scroll comments |
| `1`–`6`, `←` / `→` | Switch feeds |
| `Tab`, `h` / `l` | Toggle focus, focus stories / discussion |
| `f` | Toggle full-screen discussion |
| `Enter`   | Focus discussion, fold/unfold replies, load more or retry on the highlighted line     |
| `g` / `G`, `Home` / `End` | Jump to start or end |
| `Ctrl+u` / `Ctrl+d` | Move half a page up or down |
| `w` | Open the HN discussion in your browser |
| `y` | Copy article URL or HN post link in terminals with OSC 52 clipboard support |
| `?` | Toggle shortcut help. Scroll with arrows and close with `Esc` |
| `o`       | Open story URL in browser     |
| `/` | Filter this feed by title, domain or author. Press `Enter` to apply |
| `Esc` | Back to stories or clear the filter |
| `r`       | Refresh or retry the current view |
| `q`       | Quit                          |

Click a feed tab or story to select it. In a narrow terminal, clicking a story opens the discussion. Click a comment to toggle its replies or use the wheel to move in the pane under the pointer.

## Tech Stack

- **[Ratatui](https://crates.io/crates/ratatui)** + **[Crossterm](https://crates.io/crates/crossterm)** — TUI rendering & terminal control
- **[Tokio](https://crates.io/crates/tokio)** — Async runtime
- **[Reqwest](https://crates.io/crates/reqwest)** — HTTP client for the [HN API](https://github.com/HackerNews/API)
- **[Serde](https://crates.io/crates/serde)** — JSON deserialization

## Getting Started

### Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) (edition 2024)

### Run

```bash
git clone https://github.com/Skip06/HN-TUI.git
cd HN-TUI
cargo run
```
OR
```bash
cargo install hn_tui
hn_tui
```

## License

MIT
