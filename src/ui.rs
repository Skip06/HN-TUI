use crate::api::{strip_html, time_ago};
use crate::app::Action;
use crate::app::{App, FEEDS, Screen};
use ratatui::{
    Frame,
    layout::{Constraint, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{
        Block, Borders, List, ListItem, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    },
};

struct Palette {
    accent: Color,
    primary: Color,
    text: Color,
    muted: Color,
    rule: Color,
    selected: Color,
    author: Color,
}

static THEME: std::sync::LazyLock<Palette> = std::sync::LazyLock::new(|| {
    let background = std::env::var("COLORFGBG").unwrap_or_default();
    if matches!(background.rsplit(';').next(), Some("7" | "15")) {
        Palette {
            accent: Color::Rgb(177, 65, 0),
            primary: Color::Rgb(38, 34, 31),
            text: Color::Rgb(54, 50, 46),
            muted: Color::Rgb(94, 88, 84),
            rule: Color::Rgb(196, 190, 184),
            selected: Color::Rgb(255, 234, 214),
            author: Color::Rgb(137, 80, 14),
        }
    } else {
        Palette {
            accent: Color::Rgb(255, 102, 0),
            primary: Color::Rgb(230, 225, 217),
            text: Color::Rgb(212, 212, 212),
            muted: Color::Rgb(146, 146, 146),
            rule: Color::Rgb(56, 56, 56),
            selected: Color::Rgb(48, 32, 20),
            author: Color::Rgb(229, 181, 103),
        }
    }
});

#[derive(Default)]
pub struct Targets {
    pub tabs: [Rect; FEEDS.len()],
    pub stories: Rect,
    pub comments: Rect,
}

pub fn render(frame: &mut Frame, app: &mut App) {
    app.targets = Targets::default();
    let [header, body, footer] = Layout::vertical([
        Constraint::Length(2),
        Constraint::Min(0),
        Constraint::Length(2),
    ])
    .areas(frame.area());
    app.split = body.width >= 110 && !app.fullscreen;
    draw_header(frame, app, header);
    if app.split {
        let [left, divider, right] = Layout::horizontal([
            Constraint::Percentage(40),
            Constraint::Length(1),
            Constraint::Fill(1),
        ])
        .areas(body);
        frame.render_widget(
            Block::default()
                .borders(Borders::LEFT)
                .border_style(Style::default().fg(THEME.rule)),
            divider,
        );
        draw_stories(frame, app, left);
        draw_comments(frame, app, right);
    } else if app.screen == Screen::Story {
        draw_stories(frame, app, body);
    } else {
        draw_comments(frame, app, body);
    }
    let can_open = app.story().is_some_and(|s| s.url.is_some());
    let keys = if app.editing {
        hints(
            footer.width,
            &[("enter", "apply", true), ("esc", "clear", true)],
        )
    } else if let Some(message) = app.notice {
        Line::styled(format!(" {message}"), Style::default().fg(THEME.accent))
    } else if app.screen == Screen::Story {
        hints(
            footer.width,
            &[
                ("j/k", "move", true),
                ("?", "help", true),
                ("enter", "comments", true),
                ("o", "open", can_open),
                ("/", "filter", true),
                ("1–6", "feeds", true),
                ("r", "refresh", true),
                ("q", "quit", true),
            ],
        )
    } else {
        hints(
            footer.width,
            &[
                ("j/k", "scroll", true),
                ("?", "help", true),
                ("enter", "replies", true),
                ("esc", "stories", true),
                ("f", "full", true),
                ("o", "open", can_open),
                ("r", "refresh", true),
                ("q", "quit", true),
            ],
        )
    };
    frame.render_widget(ruled(Paragraph::new(keys), Borders::TOP), footer);
    if let Some(scroll) = &mut app.help {
        draw_help(frame, scroll);
    }
}

fn draw_help(frame: &mut Frame, scroll: &mut u16) {
    let shortcuts = [
        ("j/k  ↓/↑", "Move through stories or discussion"),
        ("1–6  ←/→", "Switch feeds"),
        ("Tab  h/l", "Switch panes or focus left/right"),
        ("Enter", "Focus discussion, fold replies, load or retry"),
        ("f", "Toggle full-screen discussion"),
        ("g/G  Home/End", "First or last item"),
        ("Ctrl+u/d", "Half page up or down"),
        ("/", "Filter title, domain or author · Enter applies"),
        ("o", "Open article in browser"),
        ("w", "Open discussion on Hacker News"),
        ("y", "Copy article or HN link via OSC 52"),
        ("r", "Refresh or retry"),
        ("Esc", "Back to stories or clear filter"),
        ("?", "Show or close shortcuts"),
        ("Mouse", "Click feeds, stories or replies · wheel to move"),
        ("q", "Quit"),
    ];
    let area = frame.area();
    let width = area.width.min(66);
    let mut lines = vec![];
    for (key, description) in shortcuts {
        let indent = if width < 38 { 2 } else { 16 };
        let key = Span::styled(
            format!(" {key}"),
            Style::default()
                .fg(THEME.accent)
                .add_modifier(Modifier::BOLD),
        );
        let mut line = Line::from(key);
        if width < 38 {
            lines.push(line);
            line = Line::default();
        }
        for part in wrap_text(
            description,
            (width as usize).saturating_sub(indent + 3).max(1),
        ) {
            line.push_span(" ".repeat(indent.saturating_sub(line.width())));
            line.push_span(Span::styled(part, Style::default().fg(THEME.text)));
            lines.push(std::mem::take(&mut line));
        }
    }
    let height = area.height.min(lines.len() as u16 + 2);
    *scroll = (*scroll).min((lines.len() as u16 + 2).saturating_sub(height));
    let panel = Rect::new(
        (area.width - width) / 2,
        (area.height - height) / 2,
        width,
        height,
    );
    let block = Block::bordered()
        .title(" Shortcuts ")
        .title_bottom(" ↑↓ scroll · Esc close ")
        .border_style(Style::default().fg(THEME.accent));
    frame.render_widget(ratatui::widgets::Clear, panel);
    frame.render_widget(
        Paragraph::new(lines).block(block).scroll((*scroll, 0)),
        panel,
    );
}

fn draw_header(frame: &mut Frame, app: &mut App, area: Rect) {
    let mut tabs = vec![Span::styled(
        " HN ",
        Style::default()
            .fg(Color::Black)
            .bg(Color::Rgb(255, 102, 0))
            .add_modifier(Modifier::BOLD),
    )];
    let compact = area.width < 40;
    for (i, label) in FEEDS.iter().enumerate() {
        if area.width < 33 && i != app.active {
            continue;
        }
        let style = if i == app.active {
            Style::default()
                .fg(THEME.accent)
                .add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
        } else {
            Style::default().fg(THEME.muted)
        };
        tabs.push(Span::raw(if compact { " " } else { "  " }));
        let start = tabs.iter().map(Span::width).sum::<usize>() as u16;
        app.targets.tabs[i] = Rect::new(area.x + start, area.y, label.len() as u16, 1);
        tabs.push(Span::styled(*label, style));
    }
    let feed = app.feed();
    let status = feed
        .refreshed
        .map(|time| {
            let mins = time.elapsed().as_secs() / 60;
            if mins == 0 {
                "↻ just now ".to_owned()
            } else {
                format!("↻ {mins}m ago ")
            }
        })
        .unwrap_or_default();
    let right = if area.width >= 56 {
        vec![Span::styled(status, Style::default().fg(THEME.muted))]
    } else {
        vec![]
    };
    let header = spread(tabs, right, area.width as usize);
    frame.render_widget(ruled(Paragraph::new(header), Borders::BOTTOM), area);
}

fn draw_stories(frame: &mut Frame, app: &mut App, mut list: Rect) {
    let feed = app.feed();
    if feed.loading.is_some() || feed.error.is_some() {
        let status = if feed.loading.is_some() {
            format!(" {} Loading stories…", spinner(app))
        } else {
            format!(" {} · r retry", feed.error.as_deref().unwrap_or_default())
        };
        frame.render_widget(
            Paragraph::new(status).style(Style::default().fg(THEME.accent)),
            list,
        );
        list.y += 1;
        list.height = list.height.saturating_sub(1);
    }
    if app.editing || !feed.query.is_empty() {
        let suffix = if app.editing { "▏" } else { "" };
        let count = app.visible_stories().count();
        let query = format!(" / {}{suffix}  ·  {count} matches", feed.query);
        frame.render_widget(Line::styled(query, Style::default().fg(THEME.accent)), list);
        list.y += 1;
        list.height = list.height.saturating_sub(1);
    }
    app.targets.stories = list;
    let visible = (list.height as usize / 2).max(1);
    app.keep_visible(visible);
    let feed = app.feed();
    if app.story().is_none() && feed.loading.is_none() && feed.error.is_none() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                if feed.query.is_empty() {
                    "  No stories loaded."
                } else {
                    "  No matches · esc clear"
                },
                Style::default().fg(THEME.muted),
            ))),
            list,
        );
    } else {
        let title_width = (list.width as usize).saturating_sub(7);
        let items: Vec<ListItem> = app
            .visible_stories()
            .enumerate()
            .skip(feed.offset)
            .take(visible)
            .map(|(index, story)| {
                story_row(
                    index,
                    story,
                    index == feed.selected,
                    app.screen == Screen::Story,
                    app.history.previous(story.id),
                    title_width,
                )
            })
            .collect();
        frame.render_widget(List::new(items), list);
    }
}

fn story_row(
    index: usize,
    story: &crate::api::Story,
    selected: bool,
    focused: bool,
    previous: Option<i32>,
    title_width: usize,
) -> ListItem<'static> {
    let marker = if selected && focused {
        "▸"
    } else if selected {
        "·"
    } else {
        " "
    };
    let marker_style = Style::default().fg(if selected { THEME.accent } else { THEME.muted });
    let rank_style = Style::default().fg(if selected { THEME.accent } else { THEME.muted });
    let title_style = if previous.is_some() {
        Style::default().fg(THEME.muted)
    } else if selected {
        Style::default()
            .fg(THEME.primary)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(THEME.text)
    };

    let delta = previous
        .map(|count| story.descendants.unwrap_or(0).saturating_sub(count))
        .unwrap_or(0);
    let badge = if delta > 0 {
        format!(" +{delta}")
    } else {
        String::new()
    };
    let title = Line::from(vec![
        Span::styled(format!(" {marker} "), marker_style),
        Span::styled(format!("{:02}  ", index + 1), rank_style),
        Span::styled(
            truncate(&story.title, title_width.saturating_sub(badge.len())),
            title_style,
        ),
        Span::styled(badge, Style::default().fg(THEME.accent)),
    ]);

    let score = story.score.unwrap_or(0);
    let source = story.domain();
    let comments = story.descendants.unwrap_or(0);
    let age = ago(story.time);
    let meta = if title_width < 48 {
        format!(
            "{} · {score} pts · {comments}c · {age}",
            truncate(source, title_width.saturating_sub(24).max(8))
        )
    } else {
        format!("{source} · {score} pts · {comments} comments · {age}")
    };
    let meta = Line::from(vec![
        Span::raw("       "),
        Span::styled(
            truncate(&meta, title_width),
            Style::default().fg(THEME.muted),
        ),
    ]);
    let mut item = ListItem::new(vec![title, meta]);
    if selected {
        item = item.style(Style::default().bg(THEME.selected));
    }
    item
}

fn draw_comments(frame: &mut Frame, app: &mut App, area: Rect) {
    let Some(selected) = app.story() else {
        return;
    };
    let root = selected.id;
    let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).split(area);

    let width = (chunks[0].width as usize).saturating_sub(4);
    let title = truncate(&selected.title, width);
    let mut parts = vec![
        format!("{} pts", selected.score.unwrap_or(0)),
        selected.by.clone().unwrap_or_else(|| "unknown".to_string()),
        ago(selected.time),
        format!("{} comments", selected.descendants.unwrap_or(0)),
    ];
    if selected.url.is_some() && !selected.domain().is_empty() {
        parts.push(selected.domain().to_owned());
    }
    let meta = truncate(&parts.join(" · "), width);

    let header =
        Text::from(vec![
            Line::from(vec![
                Span::styled(
                    if app.branches.get(&root).is_some_and(|branch| {
                        branch.refreshing.is_some() || branch.loading.is_some()
                    }) {
                        format!(" {} ", spinner(app))
                    } else if app.screen == Screen::Comments {
                        " ▸ ".to_owned()
                    } else {
                        "   ".to_owned()
                    },
                    Style::default()
                        .fg(THEME.accent)
                        .add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    title,
                    Style::default()
                        .fg(THEME.primary)
                        .add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from(Span::styled(
                format!("   {meta}"),
                Style::default().fg(THEME.muted),
            )),
        ]);
    frame.render_widget(ruled(Paragraph::new(header), Borders::BOTTOM), chunks[0]);

    let [body, bar] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(1)]).areas(chunks[1]);
    app.targets.comments = body;
    let minute = app.started.elapsed().as_secs() / 60;
    if app.view.root != Some(root)
        || app.view.width != body.width
        || app.view.dirty
        || app.view.minute != minute
    {
        let mut anchors = Vec::new();
        let lines = discussion_lines(app, body.width as usize, &mut anchors);
        if app.view.root == Some(root) {
            app.cursor = app.view.restore_cursor(app.cursor, &anchors);
        }
        app.view = DiscussionView {
            root: Some(root),
            minute,
            width: body.width,
            dirty: false,
            lines,
            anchors,
        };
    }
    let lines = &app.view.lines;
    let height = (body.height as usize).max(1);
    app.comment_viewport = height;
    app.cursor = app.cursor.min(lines.len().saturating_sub(1));
    // Scroll the selection into view while keeping a little reading context below it.
    let margin = (height / 4).min(3);
    app.comment_offset = app
        .comment_offset
        .clamp((app.cursor + 1 + margin).saturating_sub(height), app.cursor)
        .min(lines.len().saturating_sub(height));
    if lines.len() > height {
        let mut state = ScrollbarState::new(lines.len() - height + 1)
            .position(app.comment_offset)
            .viewport_content_length(height);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(THEME.accent))
                .track_symbol(Some("│"))
                .track_style(Style::default().fg(THEME.rule)),
            bar,
            &mut state,
        );
    }
    for (row, (line, _)) in lines
        .iter()
        .skip(app.comment_offset)
        .take(height)
        .enumerate()
    {
        let mut line = line.clone();
        let marker = if app.screen == Screen::Comments && app.comment_offset + row == app.cursor {
            line.style = Style::default().bg(THEME.selected);
            Span::styled("▸", Style::default().fg(THEME.accent))
        } else {
            Span::raw(" ")
        };
        line.spans.insert(0, marker);
        frame.render_widget(line, Rect::new(body.x, body.y + row as u16, body.width, 1));
    }
}

type DiscussionLine = (Line<'static>, Option<Action>);

#[derive(Default)]
pub struct DiscussionView {
    root: Option<i32>,
    minute: u64,
    width: u16,
    dirty: bool,
    lines: Vec<DiscussionLine>,
    anchors: Vec<(i32, usize)>,
}

impl DiscussionView {
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn action(&self, row: usize) -> Option<Action> {
        self.lines.get(row).and_then(|(_, action)| *action)
    }

    pub fn invalidate(&mut self, root: i32) {
        if self.root == Some(root) {
            self.dirty = true;
        }
    }

    fn restore_cursor(&self, cursor: usize, anchors: &[(i32, usize)]) -> usize {
        let Some(&(id, start)) = self.anchors.iter().rev().find(|(_, row)| *row <= cursor) else {
            return cursor;
        };
        anchors
            .iter()
            .find(|(key, _)| *key == id)
            .map_or(cursor, |(_, row)| row + cursor - start)
    }
}

fn discussion_lines(
    app: &App,
    width: usize,
    anchors: &mut Vec<(i32, usize)>,
) -> Vec<DiscussionLine> {
    let mut lines = Vec::new();
    let Some(story) = app.story() else {
        return lines;
    };
    if let Some(body) = &story.text {
        for line in wrap_text(&strip_html(body), width.saturating_sub(3).max(1)) {
            lines.push((
                Line::styled(format!(" {line}"), Style::default().fg(THEME.primary)),
                None,
            ));
        }
        lines.push((Line::raw(""), None));
    }
    if story.kids.as_ref().is_none_or(Vec::is_empty) {
        lines.push((
            Line::styled(
                " No comments on this story.",
                Style::default().fg(THEME.muted),
            ),
            None,
        ));
    } else if app.branches.contains_key(&story.id) {
        append_branch(app, story.id, 0, width, &mut lines, anchors);
    } else {
        lines.push((Line::raw(" …"), None));
    }
    lines
}

fn append_branch(
    app: &App,
    parent: i32,
    depth: usize,
    width: usize,
    lines: &mut Vec<DiscussionLine>,
    anchors: &mut Vec<(i32, usize)>,
) {
    let Some(branch) = app.branches.get(&parent) else {
        return;
    };
    let indent = depth.min(5).min(width.saturating_sub(24) / 2);
    let guides = format!(" {}", "│ ".repeat(indent));
    let prefix = Span::styled(guides.clone(), Style::default().fg(THEME.rule));
    let available = width.saturating_sub(3 + indent * 2).max(1);
    for id in &branch.ids[..branch.shown] {
        let Some(comment) = branch.comments.get(id) else {
            continue;
        };
        let expanded = app.branches.get(id).is_some_and(|b| b.expanded);
        let has_replies = !comment.kids.is_empty();
        let action = has_replies.then_some(Action::Replies { parent, id: *id });
        let replies = if has_replies {
            format!(
                "{} {}  ",
                if expanded { "▾" } else { "▸" },
                comment.kids.len()
            )
        } else {
            String::new()
        };
        let author = comment.by.as_deref().unwrap_or("[deleted]");
        let header = Line::from(vec![
            prefix.clone(),
            Span::styled(replies, Style::default().fg(THEME.accent)),
            Span::styled(
                author.to_owned(),
                Style::default()
                    .fg(THEME.author)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(
                format!("  ·  {}", ago(comment.time)),
                Style::default().fg(THEME.muted),
            ),
        ]);
        anchors.push((*id, lines.len()));
        lines.push((header, action));
        for text in wrap_text(&comment_body(comment), available) {
            lines.push((
                Line::from(vec![
                    prefix.clone(),
                    Span::styled(text, Style::default().fg(THEME.text)),
                ]),
                action,
            ));
        }
        lines.push((Line::raw(""), action));
        if expanded && has_replies {
            append_branch(app, *id, depth + 1, width, lines, anchors);
        }
    }
    if !branch.unavailable.is_empty() {
        lines.push((
            Line::styled(
                format!("{guides}{} unavailable", branch.unavailable.len()),
                Style::default().fg(THEME.muted),
            ),
            None,
        ));
    }
    if branch.loading.is_some() {
        lines.push((Line::raw(format!("{guides}Loading discussion…")), None));
        return;
    }
    if !branch.failed.is_empty() {
        lines.push((
            Line::styled(
                format!("{guides}{} failed · enter retry", branch.failed.len()),
                Style::default().fg(THEME.accent),
            ),
            Some(Action::Retry(parent)),
        ));
    }
    if branch.shown < branch.ids.len() {
        let remaining = branch.ids.len() - branch.shown;
        lines.push((
            Line::styled(
                format!("{guides}▸ Load more ({remaining} remaining)"),
                Style::default().fg(THEME.accent),
            ),
            Some(Action::More(parent)),
        ));
    }
}

fn comment_body(comment: &crate::api::Comment) -> String {
    if comment.deleted.unwrap_or(false) || comment.dead.unwrap_or(false) {
        return "[deleted]".to_string();
    }
    match comment.text.as_deref() {
        Some(text) if !text.trim().is_empty() => strip_html(text),
        _ => "[deleted]".to_string(),
    }
}

fn ruled(paragraph: Paragraph<'_>, borders: Borders) -> Paragraph<'_> {
    paragraph.block(
        Block::default()
            .borders(borders)
            .border_style(Style::default().fg(THEME.rule)),
    )
}

fn hints(width: u16, keys: &[(&str, &str, bool)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    let mut remaining = width.saturating_sub(1) as usize;
    let gap = if width >= 90 { "   " } else { "  " };
    for (key, action, enabled) in keys {
        let separator = if spans.len() == 1 { "" } else { gap };
        let needed = separator.len() + Span::raw(*key).width() + 1 + action.len();
        if needed > remaining {
            continue;
        }
        remaining -= needed;
        spans.push(Span::raw(separator));
        let key_style = if *enabled {
            Style::default()
                .fg(THEME.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(THEME.muted)
        };
        let action_style = Style::default().fg(THEME.muted);
        spans.push(Span::styled((*key).to_string(), key_style));
        spans.push(Span::styled(format!(" {action}"), action_style));
    }
    Line::from(spans)
}

fn spread(left: Vec<Span<'static>>, right: Vec<Span<'static>>, width: usize) -> Line<'static> {
    let left_w: usize = left.iter().map(Span::width).sum();
    let right_w: usize = right.iter().map(Span::width).sum();
    let gap = width.saturating_sub(left_w.saturating_add(right_w));
    let mut spans = left;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(right);
    Line::from(spans)
}

fn ago(time: Option<i32>) -> String {
    time.map(time_ago).unwrap_or_else(|| "—".to_string())
}

fn truncate(text: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if Span::raw(text).width() <= max {
        return text.to_string();
    }
    let budget = max.saturating_sub(1);
    let mut out = String::new();
    for ch in text.chars() {
        let next = format!("{out}{ch}");
        if Span::raw(&next).width() > budget {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn wrap_text(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }

    let mut lines = Vec::new();
    for raw in text.split('\n') {
        let raw = raw.trim();
        if raw.is_empty() {
            lines.push(String::new());
            continue;
        }

        let mut current = String::new();
        let mut current_w = 0usize;
        for word in raw.split_whitespace() {
            let word_w = Span::raw(word).width();
            if word_w > width {
                if !current.is_empty() {
                    lines.push(std::mem::take(&mut current));
                    current_w = 0;
                }
                push_hard_break(word, width, &mut lines, &mut current, &mut current_w);
                continue;
            }
            if current.is_empty() {
                current = word.to_string();
                current_w = word_w;
            } else if current_w + 1 + word_w <= width {
                current.push(' ');
                current.push_str(word);
                current_w += 1 + word_w;
            } else {
                lines.push(std::mem::take(&mut current));
                current = word.to_string();
                current_w = word_w;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
    }

    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

fn push_hard_break(
    word: &str,
    width: usize,
    lines: &mut Vec<String>,
    current: &mut String,
    current_w: &mut usize,
) {
    for ch in word.chars() {
        let ch_w = Span::raw(ch.to_string()).width().max(1);
        if *current_w + ch_w > width && !current.is_empty() {
            lines.push(std::mem::take(current));
            *current_w = 0;
        }
        current.push(ch);
        *current_w += ch_w;
    }
}

fn spinner(app: &App) -> char {
    let frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];
    frames[(app.started.elapsed().as_millis() / 100) as usize % frames.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_footer_only_shows_complete_shortcuts() {
        let keys = [
            ("j/k", "move", true),
            ("?", "help", true),
            ("enter", "comments", true),
            ("q", "quit", true),
        ];
        let line = hints(26, &keys);
        assert_eq!(line.to_string(), " j/k move  ? help  q quit");
        assert!(line.width() <= 26);
    }
}
