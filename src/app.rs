use crate::api::{Batch, Comment, HnClient, Story};
use crate::ui;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::DefaultTerminal;
use std::{
    collections::HashMap,
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Screen {
    Story,
    Comments,
}

pub const FEEDS: &[&str] = &["Top", "New", "Best", "Ask", "Show", "Jobs"];

#[derive(Default)]
pub struct Feed {
    stories: Vec<Story>,
    pub query: String,
    pub selected: usize,
    pub offset: usize,
    pub refreshed: Option<Instant>,
    pub loading: bool,
    pub error: Option<String>,
}

impl Feed {
    pub fn story(&self) -> Option<&Story> {
        self.visible().nth(self.selected)
    }

    pub fn visible(&self) -> impl Iterator<Item = &Story> {
        let query = self.query.to_lowercase();
        self.stories.iter().filter(move |story| {
            query.is_empty()
                || story.title.to_lowercase().contains(&query)
                || story
                    .by
                    .as_ref()
                    .is_some_and(|by| by.to_lowercase().contains(&query))
                || story.domain().to_lowercase().contains(&query)
        })
    }

    fn restore_selection(&mut self, selected: Option<i32>) {
        let index = self.visible().position(|s| Some(s.id) == selected);
        self.selected = index.unwrap_or_default();
    }

    fn update(&mut self, result: reqwest::Result<Batch<Story>>) {
        self.loading = false;
        let Ok(batch) = result else {
            self.error = Some("Feed unavailable".into());
            return;
        };
        self.error = (batch.failed > 0).then(|| format!("{} stories unavailable", batch.failed));
        if batch.failed > 0 && batch.items.is_empty() {
            return;
        }
        let selected = self.story().map(|s| s.id);
        self.stories = batch.items;
        self.restore_selection(selected);
        self.refreshed = Some(Instant::now());
    }
}

#[derive(Default)]
pub struct Branch {
    pub ids: Vec<i32>,
    pub shown: usize,
    pub comments: HashMap<i32, Comment>,
    pub expanded: bool,
    pending_update: bool,
    pub loading: bool,
    pub failed: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Replies { parent: i32, id: i32 },
    More(i32),
    Retry(i32),
}

enum Update {
    Feed(usize, reqwest::Result<Batch<Story>>),
    Comments(i32, Batch<Comment>),
}

pub struct App {
    client: HnClient,
    sender: mpsc::Sender<Update>,
    receiver: mpsc::Receiver<Update>,
    feeds: [Feed; FEEDS.len()],
    pub active: usize,
    pub screen: Screen,
    pub branches: HashMap<i32, Branch>,
    pub comment_offset: usize,
    pub comment_viewport: usize,
    pub actions: Vec<Option<Action>>,
    pub cursor: usize,
    pub page_size: usize,
    pub fullscreen: bool,
    pub split: bool,
    preview: Option<Instant>,
    pub history: crate::history::History,
    pub targets: ui::Targets,
    pub help: Option<u16>,
    pub editing: bool,
    pub notice: Option<&'static str>,
    pub started: Instant,
}

impl App {
    pub fn new() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            client: HnClient::new(),
            sender,
            receiver,
            feeds: std::array::from_fn(|_| Feed::default()),
            active: 0,
            screen: Screen::Story,
            branches: HashMap::new(),
            comment_offset: 0,
            comment_viewport: 0,
            actions: Vec::new(),
            cursor: 0,
            page_size: 1,
            fullscreen: false,
            split: false,
            preview: None,
            history: crate::history::History::load(),
            targets: ui::Targets::default(),
            help: None,
            editing: false,
            notice: None,
            started: Instant::now(),
        }
    }

    pub fn feed(&self) -> &Feed {
        &self.feeds[self.active]
    }

    pub fn run(&mut self) -> io::Result<()> {
        let mut terminal = ratatui::init();
        let result = crossterm::execute!(io::stdout(), event::EnableMouseCapture)
            .and_then(|()| self.event_loop(&mut terminal));
        let cleanup = crossterm::execute!(io::stdout(), event::DisableMouseCapture);
        ratatui::restore();
        result.and(cleanup)
    }

    fn refresh(&mut self) {
        let index = self.active;
        let feed = &mut self.feeds[index];
        if feed.loading {
            return;
        }
        feed.loading = true;
        feed.error = None;
        let sender = self.sender.clone();
        let client = self.client.clone();
        tokio::spawn(async move {
            let result = client.stories(FEEDS[index]).await;
            let _ = sender.send(Update::Feed(index, result));
        });
    }

    fn load_comments(&mut self, parent: i32, ids: Vec<i32>, refresh: bool) {
        let branch = self.branches.entry(parent).or_default();
        branch.expanded = true;
        let changed = branch.ids != ids;
        if changed {
            branch.pending_update = branch.loading;
            branch.ids = ids;
            branch.shown = branch.shown.max(10).min(branch.ids.len());
            branch.comments.retain(|id, _| branch.ids.contains(id));
        }
        if refresh || changed {
            self.fetch_page(parent, refresh);
        }
    }

    fn fetch_page(&mut self, parent: i32, refresh: bool) {
        let branch = self.branches.get_mut(&parent).unwrap();
        if branch.loading {
            return;
        }
        let ids: Vec<_> = branch.ids[..branch.shown]
            .iter()
            .copied()
            .filter(|id| refresh || !branch.comments.contains_key(id))
            .collect();
        branch.failed = 0;
        if ids.is_empty() {
            return;
        }
        branch.loading = true;
        let client = self.client.clone();
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let batch = client.items(&ids).await;
            let _ = sender.send(Update::Comments(parent, batch));
        });
    }

    fn activate(&mut self) {
        match self.actions.get(self.cursor).copied().flatten() {
            Some(Action::Replies { parent, id }) => {
                if let Some(branch) = self.branches.get_mut(&id)
                    && branch.expanded
                {
                    branch.expanded = false;
                } else if let Some(comment) =
                    self.branches.get(&parent).and_then(|b| b.comments.get(&id))
                {
                    self.load_comments(id, comment.kids.clone(), false);
                }
            }
            Some(Action::More(parent)) => {
                let branch = self.branches.get_mut(&parent).unwrap();
                branch.shown = (branch.shown + 10).min(branch.ids.len());
                self.fetch_page(parent, false);
            }
            Some(Action::Retry(parent)) => self.fetch_page(parent, true),
            None => {}
        }
    }

    fn select_feed(&mut self, index: usize) {
        self.active = index;
        self.back();
        self.selection_changed();
        if self.feed().refreshed.is_none() {
            self.refresh();
        }
    }

    fn selection_changed(&mut self) {
        self.comment_offset = 0;
        self.cursor = 0;
        self.preview = Some(Instant::now() + Duration::from_millis(300));
        if self.feed().story().is_none() {
            self.back();
        }
    }

    fn back(&mut self) {
        self.screen = Screen::Story;
        self.fullscreen = false;
    }

    fn record_visit(&mut self) {
        if let Some(story) = self.feed().story() {
            let (id, count) = (story.id, story.descendants.unwrap_or(0));
            if self.history.previous(id) != Some(count) && self.history.record(id, count).is_err() {
                self.notice = Some("Could not save reading history");
            }
        }
    }

    fn discussion(&mut self, retry: bool) {
        if self.feed().story().is_some() {
            if self.screen == Screen::Story {
                self.record_visit();
            }
            self.screen = Screen::Comments;
            self.request_discussion(retry);
        }
    }

    fn request_discussion(&mut self, retry: bool) {
        self.preview = None;
        if let Some(story) = self.feed().story() {
            let id = story.id;
            let kids = story.kids.clone().unwrap_or_default();
            self.load_comments(id, kids, retry);
        }
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Feed(index, result) => {
                let previous = self.feed().story().map(|story| story.id);
                self.feeds[index].update(result);
                if index == self.active {
                    if previous != self.feed().story().map(|story| story.id) {
                        self.back();
                        self.selection_changed();
                    } else if self.screen == Screen::Comments || self.split {
                        self.request_discussion(false);
                    }
                }
            }
            Update::Comments(parent, batch) => {
                let branch = self.branches.entry(parent).or_default();
                branch.loading = false;
                branch.failed = batch.failed;
                for comment in batch.items {
                    if branch.ids.contains(&comment.id) {
                        branch.comments.insert(comment.id, comment);
                    }
                }
                if std::mem::take(&mut branch.pending_update) {
                    self.fetch_page(parent, false);
                }
            }
        }
    }

    pub fn keep_visible(&mut self, page_size: usize) {
        self.page_size = page_size.max(1);
        let feed = &mut self.feeds[self.active];
        feed.offset = feed
            .offset
            .min(feed.visible().count().saturating_sub(self.page_size))
            .clamp(
                (feed.selected + 1).saturating_sub(self.page_size),
                feed.selected,
            );
    }

    fn navigate(&mut self, delta: isize) {
        match self.screen {
            Screen::Story => {
                let feed = &mut self.feeds[self.active];
                feed.selected = feed
                    .selected
                    .saturating_add_signed(delta)
                    .min(feed.visible().count().saturating_sub(1));
                self.selection_changed();
            }
            Screen::Comments => {
                self.cursor = self
                    .cursor
                    .saturating_add_signed(delta)
                    .min(self.actions.len().saturating_sub(1));
            }
        }
    }

    fn filter_key(&mut self, key: KeyCode) {
        let feed = &mut self.feeds[self.active];
        let selected = feed.story().map(|s| s.id);
        match key {
            KeyCode::Esc => {
                self.editing = false;
                feed.query.clear();
            }
            KeyCode::Enter => {
                self.editing = false;
                return;
            }
            KeyCode::Backspace => {
                feed.query.pop();
            }
            KeyCode::Char(c) => feed.query.push(c),
            _ => return,
        }
        feed.restore_selection(selected);
        self.selection_changed();
    }

    fn event_loop(&mut self, terminal: &mut DefaultTerminal) -> io::Result<()> {
        self.refresh();
        let mut dirty = true;
        let mut last_draw = Instant::now();
        loop {
            while let Ok(update) = self.receiver.try_recv() {
                self.apply(update);
                dirty = true;
            }
            if self.split && self.preview.is_some_and(|time| time <= Instant::now()) {
                self.request_discussion(false);
                dirty = true;
            }
            let loading = (self.split && self.preview.is_some())
                || self.feeds.iter().any(|feed| feed.loading)
                || self.branches.values().any(|b| b.loading);
            let interval = if loading {
                Duration::from_millis(100)
            } else {
                Duration::from_secs(10)
            };
            if dirty || last_draw.elapsed() >= interval {
                terminal.draw(|frame| ui::render(frame, self))?;
                last_draw = Instant::now();
                dirty = false;
            }
            if !event::poll(if loading || (self.split && self.preview.is_some()) {
                Duration::from_millis(50)
            } else {
                interval
            })? {
                continue;
            }
            dirty = match event::read()? {
                Event::Key(key) if key.kind != KeyEventKind::Release => {
                    if !self.key(key) {
                        return Ok(());
                    }
                    true
                }
                Event::Mouse(mouse) => self.mouse(mouse),
                Event::Resize(..) => true,
                _ => false,
            };
        }
    }

    fn mouse(&mut self, mouse: MouseEvent) -> bool {
        let delta = match mouse.kind {
            MouseEventKind::ScrollUp => -1,
            MouseEventKind::ScrollDown => 1,
            MouseEventKind::Down(MouseButton::Left) => 0,
            _ => return false,
        };
        if let Some(offset) = &mut self.help {
            *offset = offset.saturating_add_signed(delta as i16);
            return true;
        }
        let position = ratatui::layout::Position::new(mouse.column, mouse.row);
        if delta == 0
            && let Some(index) = self
                .targets
                .tabs
                .iter()
                .position(|tab| tab.contains(position))
        {
            self.editing = false;
            self.select_feed(index);
        } else if self.targets.stories.contains(position) {
            self.editing = false;
            self.back();
            if delta == 0 {
                let row = (mouse.row - self.targets.stories.y) as usize / 2;
                let index = self.feed().offset + row;
                if row < self.page_size && index < self.feed().visible().count() {
                    self.feeds[self.active].selected = index;
                    self.selection_changed();
                    if !self.split {
                        self.discussion(false);
                    }
                }
            } else {
                self.navigate(delta);
            }
        } else if self.targets.comments.contains(position) {
            self.editing = false;
            self.discussion(false);
            if delta == 0 {
                let row = (mouse.row - self.targets.comments.y) as usize;
                if self.comment_offset + row < self.actions.len() {
                    self.cursor = self.comment_offset + row;
                    self.activate();
                }
            } else {
                self.navigate(delta * 3);
            }
        } else {
            return false;
        }
        true
    }

    fn key(&mut self, key: KeyEvent) -> bool {
        self.notice = None;
        if self.editing {
            self.filter_key(key.code);
            return true;
        }
        if let Some(offset) = &mut self.help {
            match key.code {
                KeyCode::Esc | KeyCode::Char('?') => self.help = None,
                KeyCode::Down | KeyCode::Char('j') => *offset = offset.saturating_add(1),
                KeyCode::Up | KeyCode::Char('k') => *offset = offset.saturating_sub(1),
                KeyCode::Char('q') => return false,
                _ => {}
            }
            return true;
        }
        match key.code {
            KeyCode::Char('?') => self.help = Some(0),
            KeyCode::Char('g') | KeyCode::Home => self.navigate(isize::MIN),
            KeyCode::Char('G') | KeyCode::End => self.navigate(isize::MAX),
            KeyCode::Char(c @ ('u' | 'd')) if key.modifiers.contains(KeyModifiers::CONTROL) => {
                let page = if self.screen == Screen::Story {
                    self.page_size
                } else {
                    self.comment_viewport
                };
                let step = (page / 2).max(1) as isize;
                self.navigate(if c == 'u' { -step } else { step });
            }
            KeyCode::Char('w') => {
                if let Some(story) = self.feed().story()
                    && open::that_detached(story.thread_url()).is_err()
                {
                    self.notice = Some("Could not open HN discussion");
                }
            }
            KeyCode::Char('y') => {
                if let Some(story) = self.feed().story() {
                    let url = story.url.clone().unwrap_or_else(|| story.thread_url());
                    let copy = crossterm::clipboard::CopyToClipboard::to_clipboard_from(url);
                    self.notice = Some(if crossterm::execute!(io::stdout(), copy).is_ok() {
                        "URL sent to terminal clipboard"
                    } else {
                        "Could not copy URL"
                    });
                }
            }
            KeyCode::Char('/') => {
                self.back();
                self.editing = true;
            }
            KeyCode::Esc if self.screen == Screen::Story && !self.feed().query.is_empty() => {
                self.filter_key(KeyCode::Esc)
            }
            KeyCode::Char('q') => return false,
            KeyCode::Down | KeyCode::Char('j') => self.navigate(1),
            KeyCode::Up | KeyCode::Char('k') => self.navigate(-1),
            KeyCode::Enter if self.screen == Screen::Story => self.discussion(false),
            KeyCode::Enter => self.activate(),
            KeyCode::Char(c @ '1'..='6') => self.select_feed(c as usize - '1' as usize),
            KeyCode::Right => self.select_feed((self.active + 1) % FEEDS.len()),
            KeyCode::Left => self.select_feed((self.active + FEEDS.len() - 1) % FEEDS.len()),
            KeyCode::Tab if self.screen == Screen::Comments => self.back(),
            KeyCode::Tab | KeyCode::Char('l') => self.discussion(false),
            KeyCode::Char('f') if self.feed().story().is_some() => {
                self.discussion(false);
                self.fullscreen = !self.fullscreen;
            }
            KeyCode::Esc | KeyCode::Char('h') => self.back(),
            KeyCode::Char('r')
                if matches!(self.actions.get(self.cursor), Some(Some(Action::Retry(_))))
                    && self.screen == Screen::Comments =>
            {
                self.activate()
            }
            KeyCode::Char('r') if self.screen == Screen::Comments => self.discussion(true),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('o') => {
                if let Some(url) = self.feed().story().and_then(|s| s.url.as_ref()) {
                    if open::that_detached(url).is_ok() {
                        self.record_visit();
                    } else {
                        self.notice = Some("Could not open article");
                    }
                }
            }
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    fn stories() -> Vec<Story> {
        serde_json::from_str(
            r#"[
            {"id":1,"title":"A story","by":"first","url":"https://example.org/"},
            {"id":2,"title":"Ask HN: Layout","by":"second","text":"Question","kids":[3]}
        ]"#,
        )
        .unwrap()
    }

    #[test]
    fn filtering_and_refresh_follow_the_selected_story() {
        let mut feed = Feed {
            stories: stories(),
            selected: 1,
            ..Feed::default()
        };
        for query in ["SECOND", "layout", "", "EXAMPLE.ORG", "absent"] {
            let selected = feed.story().map(|s| s.id);
            feed.query = query.to_owned();
            feed.restore_selection(selected);
            let expected = match query {
                "absent" => None,
                "EXAMPLE.ORG" => Some(1),
                _ => Some(2),
            };
            assert_eq!(feed.story().map(|s| s.id), expected);
        }
        feed.query.clear();
        let mut items = stories();
        items.reverse();
        feed.update(Ok(Batch { items, failed: 0 }));
        assert_eq!(feed.story().unwrap().id, 1);
    }

    #[test]
    fn resize_and_mouse_keep_the_visible_story_and_fold_cached_replies() {
        let mut app = App::new();
        app.feeds[0].stories = stories();
        for width in [85, 109, 110, 130] {
            let mut terminal = Terminal::new(TestBackend::new(width, 24)).unwrap();
            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            assert_eq!(app.split, width >= 110);
            assert_eq!(app.targets.comments.width > 0, width >= 110);
        }
        let mut click = MouseEvent {
            kind: MouseEventKind::Down(MouseButton::Left),
            column: 4,
            row: app.targets.stories.y + 2,
            modifiers: KeyModifiers::NONE,
        };
        app.mouse(click);
        assert_eq!(app.feed().story().unwrap().id, 2);
        assert!(app.preview.is_some());
        let comment: Comment =
            serde_json::from_str(r#"{"id":3,"by":"reader","text":"Response","kids":[4]}"#).unwrap();
        app.branches.insert(
            2,
            Branch {
                ids: vec![3],
                shown: 1,
                comments: HashMap::from([(3, comment)]),
                ..Branch::default()
            },
        );
        app.branches.insert(
            3,
            Branch {
                ids: vec![4],
                shown: 1,
                ..Branch::default()
            },
        );
        app.screen = Screen::Comments;
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        click.column = app.targets.comments.x + 2;
        click.row = app.targets.comments.y + 2;
        app.mouse(click);
        assert!(app.branches[&3].expanded);
        app.key(KeyCode::Enter.into());
        assert!(!app.branches[&3].expanded);
        app.key(KeyCode::Esc.into());
        assert_eq!(app.feed().story().unwrap().id, 2);
        assert!(app.screen == Screen::Story);
    }
}
