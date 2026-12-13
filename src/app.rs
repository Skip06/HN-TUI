use crate::api::{Batch, Comment, HnClient, Story};
use crate::ui;
use crossterm::event::{self, Event, KeyCode, KeyEventKind};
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

pub const FEEDS: &[&str] = &["Top"];

#[derive(Default)]
pub struct Feed {
    pub stories: Vec<Story>,
    pub selected: usize,
    pub offset: usize,
    pub refreshed: Option<Instant>,
    pub loading: bool,
    pub error: Option<String>,
}

impl Feed {
    pub fn story(&self) -> Option<&Story> {
        self.stories.get(self.selected)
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
        self.selected = self
            .stories
            .iter()
            .position(|s| Some(s.id) == selected)
            .unwrap_or(0);
        self.refreshed = Some(Instant::now());
    }
}

#[derive(Default)]
pub struct Branch {
    pub comments: Vec<Comment>,
    pub loading: bool,
    pub failed: usize,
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
    pub comment_line_count: usize,
    pub page_size: usize,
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
            comment_line_count: 0,
            page_size: 1,
            started: Instant::now(),
        }
    }

    pub fn feed(&self) -> &Feed {
        &self.feeds[self.active]
    }

    pub fn run(&mut self) -> io::Result<()> {
        let mut terminal = ratatui::init();
        let result = self.event_loop(&mut terminal);
        ratatui::restore();
        result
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

    fn load_comments(&mut self, parent: i32, ids: &[i32], retry: bool) {
        if ids.is_empty()
            || self
                .branches
                .get(&parent)
                .is_some_and(|b| b.loading || !retry)
        {
            return;
        }
        self.branches.entry(parent).or_default().loading = true;
        let ids = ids.to_vec();
        let client = self.client.clone();
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let batch = client.items(&ids).await;
            let _ = sender.send(Update::Comments(parent, batch));
        });
    }

    fn discussion(&mut self, retry: bool) {
        if let Some(story) = self.feed().story() {
            let id = story.id;
            let kids = story.kids.clone().unwrap_or_default();
            self.load_comments(id, &kids[..kids.len().min(10)], retry);
            self.screen = Screen::Comments;
        }
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Feed(index, result) => self.feeds[index].update(result),
            Update::Comments(parent, batch) => {
                let branch = self.branches.entry(parent).or_default();
                branch.loading = false;
                branch.failed = batch.failed;
                if batch.failed == 0 || !batch.items.is_empty() {
                    branch.comments = batch.items;
                }
            }
        }
    }

    pub fn keep_visible(&mut self, page_size: usize) {
        self.page_size = page_size.max(1);
        let feed = &mut self.feeds[self.active];
        feed.offset = feed
            .offset
            .min(feed.stories.len().saturating_sub(self.page_size))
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
                    .min(feed.stories.len().saturating_sub(1));
                self.comment_offset = 0;
            }
            Screen::Comments => {
                let max = self
                    .comment_line_count
                    .saturating_sub(self.comment_viewport);
                self.comment_offset = self.comment_offset.saturating_add_signed(delta).min(max);
            }
        }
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
            let loading = self.feed().loading || self.branches.values().any(|b| b.loading);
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
            if !event::poll(if loading {
                Duration::from_millis(50)
            } else {
                interval
            })? {
                continue;
            }
            dirty = true;
            if let Event::Key(key) = event::read()?
                && key.kind != KeyEventKind::Release
            {
                match key.code {
                    KeyCode::Char('q') => return Ok(()),
                    KeyCode::Down => self.navigate(1),
                    KeyCode::Up => self.navigate(-1),
                    KeyCode::Enter if self.screen == Screen::Story => self.discussion(false),
                    KeyCode::Esc => self.screen = Screen::Story,
                    KeyCode::Char('r') if self.screen == Screen::Comments => self.discussion(true),
                    KeyCode::Char('r') => self.refresh(),
                    KeyCode::Char('o') => {
                        if let Some(url) = self.feed().story().and_then(|s| s.url.as_ref()) {
                            let _ = open::that_detached(url);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}
