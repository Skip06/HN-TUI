use crate::api::{strip_html, time_ago};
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

pub fn render(frame: &mut Frame, app: &mut App) {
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
    let can_open = app.feed().story().is_some_and(|s| s.url.is_some());
    let keys = if app.screen == Screen::Story {
        hints(&[
            ("j/k", "move", true),
            ("enter", "comments", true),
            ("o", "open", can_open),
            ("1–6", "feeds", true),
            ("r", "refresh", true),
            ("q", "quit", true),
        ])
    } else {
        hints(&[
            ("j/k", "scroll", true),
            ("esc", "stories", true),
            ("f", "full", true),
            ("o", "open", can_open),
            ("r", "refresh", true),
            ("q", "quit", true),
        ])
    };
    frame.render_widget(ruled(Paragraph::new(keys), Borders::TOP), footer);
}

fn draw_header(frame: &mut Frame, app: &App, area: Rect) {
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
    if feed.loading || feed.error.is_some() {
        let status = if feed.loading {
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
    let visible = (list.height as usize / 2).max(1);
    app.keep_visible(visible);
    let feed = app.feed();
    if feed.stories.is_empty() && !feed.loading && feed.error.is_none() {
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(
                "  No stories loaded.",
                Style::default().fg(THEME.muted),
            ))),
            list,
        );
    } else {
        let title_width = (list.width as usize).saturating_sub(7);
        let items: Vec<ListItem> = feed
            .stories
            .iter()
            .enumerate()
            .skip(feed.offset)
            .take(visible)
            .map(|(index, story)| {
                story_row(
                    index,
                    story,
                    index == feed.selected,
                    app.screen == Screen::Story,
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
    let title_style = if selected {
        Style::default()
            .fg(THEME.primary)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(THEME.text)
    };

    let title = Line::from(vec![
        Span::styled(format!(" {marker} "), marker_style),
        Span::styled(format!("{:02}  ", index + 1), rank_style),
        Span::styled(truncate(&story.title, title_width), title_style),
    ]);

    let score = story.score.unwrap_or(0);
    let source = story
        .url
        .as_deref()
        .map(domain)
        .unwrap_or_else(|| "news.ycombinator.com".into());
    let comments = story.descendants.unwrap_or(0);
    let age = ago(story.time);
    let meta = if title_width < 48 {
        format!(
            "{} · {score} pts · {comments}c · {age}",
            truncate(&source, title_width.saturating_sub(24).max(8))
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
    if app.feed().story().is_none() {
        return;
    }
    let chunks = Layout::vertical([Constraint::Length(3), Constraint::Min(0)]).split(area);

    let story = app.feed().story();

    let width = chunks[0].width as usize;
    let title = story
        .map(|story| truncate(&story.title, width.saturating_sub(4)))
        .unwrap_or_else(|| "comments".to_string());
    let meta = story
        .map(|story| {
            let mut parts = vec![
                format!("{} pts", story.score.unwrap_or(0)),
                story.by.clone().unwrap_or_else(|| "unknown".to_string()),
                ago(story.time),
                format!("{} comments", story.descendants.unwrap_or(0)),
            ];
            if let Some(url) = story.url.as_deref() {
                let host = domain(url);
                if !host.is_empty() {
                    parts.push(host);
                }
            }
            truncate(&parts.join(" · "), width.saturating_sub(4))
        })
        .unwrap_or_default();

    let header = Text::from(vec![
        Line::from(vec![
            Span::styled(
                if app.screen == Screen::Comments {
                    " ▸ "
                } else {
                    "   "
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

    let body = chunks[1];
    let lines = comment_lines(app, body.width as usize);
    let viewport = body.height as usize;
    let max_scroll = lines.len().saturating_sub(viewport);
    app.comment_offset = app.comment_offset.min(max_scroll);
    app.comment_viewport = viewport;
    app.comment_line_count = lines.len();

    let overflows = lines.len() > viewport && body.width > 1;
    let bar_area = if overflows {
        let split = Layout::horizontal([Constraint::Min(0), Constraint::Length(1)]).split(body);
        // Rewrap one column narrower so the thumb does not cover the last glyph.
        let lines = comment_lines(app, split[0].width as usize);
        app.comment_line_count = lines.len();
        let max_scroll = lines.len().saturating_sub(viewport);
        app.comment_offset = app.comment_offset.min(max_scroll);
        render_comment_body(frame, lines, app.comment_offset, split[0]);
        Some(split[1])
    } else {
        render_comment_body(frame, lines, app.comment_offset, body);
        None
    };

    if let Some(bar_area) = bar_area {
        let mut state = ScrollbarState::new(app.comment_line_count).position(app.comment_offset);
        frame.render_stateful_widget(
            Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .thumb_style(Style::default().fg(THEME.accent))
                .track_symbol(Some("│"))
                .track_style(Style::default().fg(THEME.rule)),
            bar_area,
            &mut state,
        );
    }
}

fn render_comment_body(frame: &mut Frame, lines: Vec<Line<'static>>, offset: usize, area: Rect) {
    let offset = u16::try_from(offset).unwrap_or(u16::MAX);
    frame.render_widget(Paragraph::new(Text::from(lines)).scroll((offset, 0)), area);
}

fn comment_lines(app: &App, width: usize) -> Vec<Line<'static>> {
    let mut lines = Vec::new();
    let Some(story) = app.feed().story() else {
        return lines;
    };
    let text_width = width.saturating_sub(4).max(1);
    if let Some(body) = &story.text {
        for line in wrap_text(&strip_html(body), text_width) {
            lines.push(Line::raw(format!("  {line}")));
        }
        lines.push(Line::raw(""));
    }
    let Some(branch) = app.branches.get(&story.id) else {
        lines.push(Line::from(Span::styled(
            if story.kids.as_ref().is_some_and(|kids| !kids.is_empty()) {
                "  …"
            } else {
                "  No comments on this story."
            },
            Style::default().fg(THEME.muted),
        )));
        return lines;
    };
    if branch.loading {
        lines.push(Line::raw(format!("  {} Loading discussion…", spinner(app))));
    } else if branch.failed > 0 {
        lines.push(Line::raw(format!(
            "  {} comments unavailable · r retry",
            branch.failed
        )));
    }
    for comment in &branch.comments {
        let author = comment.by.as_deref().unwrap_or("[deleted]");
        let when = ago(comment.time);
        lines.push(spread(
            vec![
                Span::raw("  "),
                Span::styled(
                    author.to_string(),
                    Style::default()
                        .fg(THEME.author)
                        .add_modifier(Modifier::BOLD),
                ),
            ],
            vec![
                Span::styled(when, Style::default().fg(THEME.muted)),
                Span::raw(" "),
            ],
            width,
        ));

        let body = comment_body(comment);
        let wrapped = wrap_text(&body, text_width);
        let body_style = if body == "[deleted]" {
            Style::default()
                .fg(THEME.muted)
                .add_modifier(Modifier::ITALIC)
        } else {
            Style::default().fg(THEME.primary)
        };
        for line in wrapped {
            lines.push(Line::from(vec![
                Span::raw("  "),
                Span::styled(line, body_style),
            ]));
        }
        lines.push(Line::raw(""));
    }
    lines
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

fn hints(keys: &[(&str, &str, bool)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (index, (key, action, enabled)) in keys.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("   ", Style::default().fg(THEME.muted)));
        }
        let key_style = if *enabled {
            Style::default()
                .fg(THEME.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(THEME.muted)
        };
        let action_style = Style::default().fg(if *enabled { THEME.muted } else { THEME.muted });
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

fn domain(url: &str) -> String {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

fn truncate(text: &str, max: usize) -> String {
    if max == 0 || Span::raw(text).width() <= max {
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
