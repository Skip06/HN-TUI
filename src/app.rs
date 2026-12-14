use crate::api::{Batch, Comment, HnClient, Story};
use crate::ui;
use crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};
use ratatui::DefaultTerminal;
use std::{
    collections::{HashMap, HashSet, VecDeque},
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

struct CachedStory {
    story: Story,
    request: u64,
}

#[derive(Default)]
pub struct Feed {
    ids: Vec<i32>,
    pub query: String,
    pub selected: usize,
    pub offset: usize,
    pub refreshed: Option<Instant>,
    pub loading: Option<u64>,
    pub error: Option<String>,
}

impl Feed {
    fn story<'a>(&self, stories: &'a HashMap<i32, CachedStory>) -> Option<&'a Story> {
        self.visible(stories).nth(self.selected)
    }

    fn visible<'a>(
        &self,
        stories: &'a HashMap<i32, CachedStory>,
    ) -> impl Iterator<Item = &'a Story> {
        let query = self.query.to_lowercase();
        self.ids
            .iter()
            .map(|id| &stories[id].story)
            .filter(move |story| {
                query.is_empty()
                    || story.title.to_lowercase().contains(&query)
                    || story
                        .by
                        .as_ref()
                        .is_some_and(|by| by.to_lowercase().contains(&query))
                    || story.domain().to_lowercase().contains(&query)
            })
    }

    fn restore_selection(&mut self, stories: &HashMap<i32, CachedStory>, selected: Option<i32>) {
        let index = self.visible(stories).position(|s| Some(s.id) == selected);
        self.selected = index.unwrap_or_default();
    }

    fn update(&mut self, result: reqwest::Result<Batch<Story>>) -> Option<Vec<Story>> {
        self.loading = None;
        let Ok(batch) = result else {
            self.error = Some("Feed unavailable".into());
            return None;
        };
        let missing = batch.failed.len() + batch.unavailable.len();
        self.error = (missing > 0).then(|| format!("{missing} stories unavailable"));
        if missing > 0 && batch.items.is_empty() {
            return None;
        }
        self.ids = batch.items.iter().map(|story| story.id).collect();
        self.refreshed = Some(Instant::now());
        Some(batch.items)
    }
}

pub struct CommentRequest {
    id: u64,
    mode: Fetch,
    task: tokio::task::AbortHandle,
}

impl Drop for CommentRequest {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Default)]
pub struct Branch {
    pub ids: Vec<i32>,
    pub shown: usize,
    pub comments: HashMap<i32, Comment>,
    pub expanded: bool,
    root: i32,
    pub loading: Option<CommentRequest>,
    pub refreshing: Option<u64>,
    pub failed: HashSet<i32>,
    pub unavailable: HashSet<i32>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fetch {
    Missing,
    Retry,
    Refresh,
}

impl Branch {
    fn requests(&self, mode: Fetch) -> Vec<i32> {
        self.ids[..self.shown]
            .iter()
            .copied()
            .filter(|id| match mode {
                Fetch::Refresh => true,
                Fetch::Retry => self.failed.contains(id),
                Fetch::Missing => {
                    !self.comments.contains_key(id)
                        && !self.failed.contains(id)
                        && !self.unavailable.contains(id)
                }
            })
            .collect()
    }
}

const DISCUSSION_LIMIT: usize = 12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Replies { parent: i32, id: i32 },
    More(i32),
    Retry(i32),
}

enum Update {
    Feed(usize, u64, reqwest::Result<Batch<Story>>),
    Story(i32, u64, reqwest::Result<Story>),
    Comments(i32, u64, Batch<Comment>),
    ArticleOpened(i32, i32, io::Result<()>),
    HistoryError,
}

pub struct App {
    client: HnClient,
    sender: mpsc::Sender<Update>,
    receiver: mpsc::Receiver<Update>,
    feeds: [Feed; FEEDS.len()],
    stories: HashMap<i32, CachedStory>,
    pub active: usize,
    pub screen: Screen,
    pub branches: HashMap<i32, Branch>,
    recent: VecDeque<i32>,
    next_request: u64,
    pub view: ui::DiscussionView,
    pub comment_offset: usize,
    pub comment_viewport: usize,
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
            stories: HashMap::new(),
            active: 0,
            screen: Screen::Story,
            branches: HashMap::new(),
            recent: VecDeque::new(),
            next_request: 0,
            view: ui::DiscussionView::default(),
            comment_offset: 0,
            comment_viewport: 0,
            cursor: 0,
            page_size: 1,
            fullscreen: false,
            split: false,
            preview: None,
            history: crate::history::History::default(),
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

    pub fn story(&self) -> Option<&Story> {
        self.feed().story(&self.stories)
    }

    pub fn visible_stories(&self) -> impl Iterator<Item = &Story> {
        self.feed().visible(&self.stories)
    }

    pub fn run(&mut self) -> io::Result<()> {
        let sender = self.sender.clone();
        self.history = crate::history::History::load(move || {
            let _ = sender.send(Update::HistoryError);
        });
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
        if feed.loading.is_some() {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        feed.loading = Some(request);
        feed.error = None;
        let sender = self.sender.clone();
        let client = self.client.clone();
        tokio::spawn(async move {
            let result = client.stories(FEEDS[index]).await;
            let _ = sender.send(Update::Feed(index, request, result));
        });
    }

    fn touch_discussion(&mut self, id: i32) {
        self.recent.retain(|&root| root != id);
        self.recent.push_back(id);
        if self.recent.len() > DISCUSSION_LIMIT {
            let oldest = self.recent.pop_front().unwrap();
            self.branches.retain(|_, branch| branch.root != oldest);
        }
    }

    fn remove_branch(&mut self, parent: i32) {
        if let Some(branch) = self.branches.remove(&parent) {
            for id in branch.ids {
                self.remove_branch(id);
            }
        }
    }

    fn load_comments(&mut self, root: i32, parent: i32, ids: Vec<i32>, mut mode: Fetch) {
        let branch = self.branches.entry(parent).or_default();
        branch.root = root;
        branch.expanded = true;
        if branch.ids != ids {
            // Cancel the old batch, retaining refresh intent when the page's IDs change.
            if branch
                .loading
                .take()
                .is_some_and(|load| load.mode == Fetch::Refresh)
            {
                mode = Fetch::Refresh;
            }
            let old_shown = branch.shown;
            let old_ids = std::mem::replace(&mut branch.ids, ids);
            branch.shown = old_shown.max(10).min(branch.ids.len());
            let visible: HashSet<_> = branch.ids[..branch.shown].iter().copied().collect();
            let removed: Vec<_> = old_ids
                .into_iter()
                .take(old_shown)
                .filter(|id| !visible.contains(id))
                .collect();
            for id in &removed {
                branch.comments.remove(id);
                branch.failed.remove(id);
                branch.unavailable.remove(id);
            }
            for id in removed {
                self.remove_branch(id);
            }
            self.view.invalidate(root);
        }
        self.fetch_page(parent, mode);
    }

    fn fetch_page(&mut self, parent: i32, mode: Fetch) {
        let branch = self.branches.get_mut(&parent).unwrap();
        if branch.loading.is_some() && mode != Fetch::Refresh {
            return;
        }
        let ids = branch.requests(mode);
        if ids.is_empty() {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        self.view.invalidate(branch.root);
        let client = self.client.clone();
        let sender = self.sender.clone();
        let task = tokio::spawn(async move {
            let batch = client.items(&ids).await;
            let _ = sender.send(Update::Comments(parent, request, batch));
        });
        branch.loading = Some(CommentRequest {
            id: request,
            mode,
            task: task.abort_handle(),
        });
    }

    fn activate(&mut self) {
        match self.view.action(self.cursor) {
            Some(Action::Replies { parent, id }) => {
                let root = self.branches[&parent].root;
                self.view.invalidate(root);
                if let Some(branch) = self.branches.get_mut(&id)
                    && branch.expanded
                {
                    branch.expanded = false;
                } else if let Some(comment) =
                    self.branches.get(&parent).and_then(|b| b.comments.get(&id))
                {
                    self.load_comments(root, id, comment.kids.clone(), Fetch::Missing);
                }
            }
            Some(Action::More(parent)) => {
                let branch = self.branches.get_mut(&parent).unwrap();
                branch.shown = (branch.shown + 10).min(branch.ids.len());
                self.view.invalidate(branch.root);
                self.fetch_page(parent, Fetch::Missing);
            }
            Some(Action::Retry(parent)) => self.fetch_page(parent, Fetch::Retry),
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
        if self.story().is_none() {
            self.back();
        }
    }

    fn back(&mut self) {
        self.screen = Screen::Story;
        self.fullscreen = false;
    }

    fn record_visit(&mut self, id: i32, count: i32) {
        if self.history.previous(id) != Some(count) {
            self.history.record(id, count);
        }
    }

    fn open_article(&mut self) {
        if let Some(story) = self.story()
            && let Some(url) = story.url.clone()
        {
            let (id, count) = (story.id, story.descendants.unwrap_or(0));
            let sender = self.sender.clone();
            // A launcher may block, including after the TUI exits.
            if std::thread::Builder::new()
                .spawn(move || {
                    let _ = sender.send(Update::ArticleOpened(id, count, open::that(url)));
                })
                .is_err()
            {
                self.notice = Some("Could not open article");
            }
        }
    }

    fn discussion(&mut self) {
        if let Some(story) = self.story() {
            if self.screen == Screen::Story {
                self.record_visit(story.id, story.descendants.unwrap_or(0));
            }
            self.screen = Screen::Comments;
            self.request_discussion();
        }
    }

    fn request_discussion(&mut self) {
        self.preview = None;
        if let Some(story) = self.story() {
            let id = story.id;
            let kids = story.kids.clone().unwrap_or_default();
            self.touch_discussion(id);
            self.load_comments(id, id, kids, Fetch::Missing);
        }
    }

    fn refresh_discussion(&mut self) {
        let Some(id) = self.story().map(|story| story.id) else {
            return;
        };
        let Some(root) = self.branches.get(&id) else {
            return;
        };
        if root.refreshing.is_some()
            || self.branches.values().any(|branch| {
                branch.root == id
                    && branch
                        .loading
                        .as_ref()
                        .is_some_and(|load| load.mode == Fetch::Refresh)
            })
        {
            return;
        }
        self.next_request += 1;
        let request = self.next_request;
        self.branches.get_mut(&id).unwrap().refreshing = Some(request);
        self.view.invalidate(id);
        let client = self.client.clone();
        let sender = self.sender.clone();
        tokio::spawn(async move {
            let _ = sender.send(Update::Story(id, request, client.story(id).await));
        });
    }

    fn apply_story(&mut self, id: i32, request: u64, result: reqwest::Result<Story>) {
        let Some(branch) = self.branches.get_mut(&id) else {
            return;
        };
        if branch.refreshing != Some(request) {
            return;
        }
        branch.refreshing = None;
        self.view.invalidate(id);
        let Some(story) = result.ok().filter(|story| story.id == id) else {
            if self.story().is_some_and(|s| s.id == id) {
                self.notice = Some("Discussion unavailable · r retry");
            }
            return;
        };
        let selected = self.selections();
        self.cache_story(request, story);
        self.restore_selections(selected);
        if self.story().is_some_and(|story| story.id == id) && self.screen == Screen::Comments {
            self.record_visit(id, self.stories[&id].story.descendants.unwrap_or(0));
        }
        let kids = self.stories[&id].story.kids.clone().unwrap_or_default();
        self.load_comments(id, id, kids, Fetch::Refresh);
    }

    fn apply_comments(&mut self, parent: i32, request: u64, batch: Batch<Comment>) {
        let Some(branch) = self.branches.get_mut(&parent) else {
            return;
        };
        let Some(load) = branch.loading.as_ref().filter(|load| load.id == request) else {
            return;
        };
        let mode = load.mode;
        branch.loading = None;
        let root = branch.root;
        self.view.invalidate(root);
        let mut children = Vec::new();
        for id in batch.failed {
            branch.failed.insert(id);
            branch.unavailable.remove(&id);
        }
        for id in batch.unavailable {
            branch.failed.remove(&id);
            branch.unavailable.insert(id);
            branch.comments.remove(&id);
            children.push((id, Vec::new()));
        }
        for comment in batch.items {
            if branch.ids.contains(&comment.id) {
                branch.failed.remove(&comment.id);
                branch.unavailable.remove(&comment.id);
                children.push((comment.id, comment.kids.clone()));
                branch.comments.insert(comment.id, comment);
            }
        }
        for (id, kids) in children {
            let Some(child) = self.branches.get(&id) else {
                continue;
            };
            if kids.is_empty() {
                self.remove_branch(id);
            } else if child.expanded {
                let next = if mode == Fetch::Refresh {
                    Fetch::Refresh
                } else {
                    Fetch::Missing
                };
                self.load_comments(root, id, kids, next);
            } else if child.ids != kids {
                self.remove_branch(id);
            }
        }
    }

    fn cache_story(&mut self, request: u64, story: Story) {
        if self
            .stories
            .get(&story.id)
            .is_none_or(|cached| cached.request < request)
        {
            self.view.invalidate(story.id);
            self.stories
                .insert(story.id, CachedStory { story, request });
        }
    }

    fn selections(&self) -> [Option<i32>; FEEDS.len()] {
        std::array::from_fn(|i| self.feeds[i].story(&self.stories).map(|story| story.id))
    }

    fn restore_selections(&mut self, selected: [Option<i32>; FEEDS.len()]) {
        for (feed, id) in self.feeds.iter_mut().zip(selected) {
            feed.restore_selection(&self.stories, id);
        }
        if selected[self.active] != self.story().map(|story| story.id) {
            self.back();
            self.selection_changed();
        }
    }

    fn apply_feed(&mut self, index: usize, request: u64, result: reqwest::Result<Batch<Story>>) {
        if self.feeds[index].loading != Some(request) {
            return;
        }
        let selected = self.selections();
        let previous = selected[self.active];
        if let Some(items) = self.feeds[index].update(result) {
            for story in items {
                self.cache_story(request, story);
            }
            self.restore_selections(selected);
            if let Some(id) = previous
                && (index == self.active || self.stories[&id].request == request)
                && self.story().is_some_and(|story| story.id == id)
                && (self.screen == Screen::Comments || self.split)
            {
                self.request_discussion();
            }
        }

        // Keep snapshots that an older in-flight feed could otherwise reintroduce.
        let oldest = self.feeds.iter().filter_map(|feed| feed.loading).min();
        self.stories.retain(|id, cached| {
            oldest.is_some_and(|request| request < cached.request)
                || self.recent.contains(id)
                || self.feeds.iter().any(|feed| feed.ids.contains(id))
        });
    }

    fn apply(&mut self, update: Update) {
        match update {
            Update::Feed(index, request, result) => self.apply_feed(index, request, result),
            Update::Story(id, request, result) => self.apply_story(id, request, result),
            Update::Comments(parent, request, batch) => self.apply_comments(parent, request, batch),
            Update::ArticleOpened(id, count, result) => {
                if result.is_ok() {
                    let count = self
                        .stories
                        .get(&id)
                        .map_or(count, |cached| cached.story.descendants.unwrap_or(0));
                    self.record_visit(id, count);
                } else {
                    self.notice = Some("Could not open article");
                }
            }
            Update::HistoryError => self.notice = Some("Reading history unavailable"),
        }
    }

    pub fn keep_visible(&mut self, page_size: usize) {
        self.page_size = page_size.max(1);
        let feed = &mut self.feeds[self.active];
        feed.offset = feed
            .offset
            .min(
                feed.visible(&self.stories)
                    .count()
                    .saturating_sub(self.page_size),
            )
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
                    .min(feed.visible(&self.stories).count().saturating_sub(1));
                self.selection_changed();
            }
            Screen::Comments => {
                self.cursor = self
                    .cursor
                    .saturating_add_signed(delta)
                    .min(self.view.len().saturating_sub(1));
            }
        }
    }

    fn filter_key(&mut self, key: KeyCode) {
        let feed = &mut self.feeds[self.active];
        let selected = feed.story(&self.stories).map(|s| s.id);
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
        feed.restore_selection(&self.stories, selected);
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
                self.request_discussion();
                dirty = true;
            }
            let loading = (self.split && self.preview.is_some())
                || self.feeds.iter().any(|feed| feed.loading.is_some())
                || self
                    .branches
                    .values()
                    .any(|b| b.loading.is_some() || b.refreshing.is_some());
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
            // Worker errors can arrive while no network requests are pending.
            if !event::poll(if loading || (self.split && self.preview.is_some()) {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(250)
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
                if row < self.page_size && index < self.visible_stories().count() {
                    self.feeds[self.active].selected = index;
                    self.selection_changed();
                    if !self.split {
                        self.discussion();
                    }
                }
            } else {
                self.navigate(delta);
            }
        } else if self.targets.comments.contains(position) {
            self.editing = false;
            self.discussion();
            if delta == 0 {
                let row = (mouse.row - self.targets.comments.y) as usize;
                if self.comment_offset + row < self.view.len() {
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
                if let Some(story) = self.story()
                    && open::that_detached(story.thread_url()).is_err()
                {
                    self.notice = Some("Could not open HN discussion");
                }
            }
            KeyCode::Char('y') => {
                if let Some(story) = self.story() {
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
            KeyCode::Enter if self.screen == Screen::Story => self.discussion(),
            KeyCode::Enter => self.activate(),
            KeyCode::Char(c @ '1'..='6') => self.select_feed(c as usize - '1' as usize),
            KeyCode::Right => self.select_feed((self.active + 1) % FEEDS.len()),
            KeyCode::Left => self.select_feed((self.active + FEEDS.len() - 1) % FEEDS.len()),
            KeyCode::Tab if self.screen == Screen::Comments => self.back(),
            KeyCode::Tab | KeyCode::Char('l') => self.discussion(),
            KeyCode::Char('f') if self.story().is_some() => {
                self.discussion();
                self.fullscreen = !self.fullscreen;
            }
            KeyCode::Esc | KeyCode::Char('h') => self.back(),
            KeyCode::Char('r')
                if matches!(self.view.action(self.cursor), Some(Action::Retry(_)))
                    && self.screen == Screen::Comments =>
            {
                self.activate()
            }
            KeyCode::Char('r') if self.screen == Screen::Comments => self.refresh_discussion(),
            KeyCode::Char('r') => self.refresh(),
            KeyCode::Char('o') => self.open_article(),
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

    fn deliver_feed(app: &mut App, index: usize, items: Vec<Story>) {
        let request = app.feeds[index].loading.unwrap_or_else(|| {
            app.next_request += 1;
            app.feeds[index].loading = Some(app.next_request);
            app.next_request
        });
        app.apply(Update::Feed(
            index,
            request,
            Ok(Batch {
                items,
                failed: vec![],
                unavailable: vec![],
            }),
        ));
    }

    #[test]
    fn filtering_and_refresh_follow_the_selected_story() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.feeds[0].selected = 1;
        for query in ["SECOND", "layout", "", "EXAMPLE.ORG", "absent"] {
            let selected = app.story().map(|s| s.id);
            app.feeds[0].query = query.to_owned();
            app.feeds[0].restore_selection(&app.stories, selected);
            let expected = match query {
                "absent" => None,
                "EXAMPLE.ORG" => Some(1),
                _ => Some(2),
            };
            assert_eq!(app.story().map(|s| s.id), expected);
        }
        app.feeds[0].query.clear();
        let mut items = stories();
        items.reverse();
        deliver_feed(&mut app, 0, items);
        assert_eq!(app.story().unwrap().id, 1);
    }

    #[test]
    fn resize_and_mouse_keep_the_visible_story_and_fold_cached_replies() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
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
        assert_eq!(app.story().unwrap().id, 2);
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
                comments: HashMap::from([(4, serde_json::from_str(r#"{"id":4}"#).unwrap())]),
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
        assert_eq!(app.story().unwrap().id, 2);
        assert!(app.screen == Screen::Story);
    }

    fn comments(ids: &[i32]) -> Batch<Comment> {
        let items = ids
            .iter()
            .map(|id| serde_json::from_value(serde_json::json!({"id":id,"text":"body"})).unwrap())
            .collect();
        Batch {
            items,
            failed: vec![],
            unavailable: vec![],
        }
    }

    // Drive completions explicitly on the current-thread runtime before spawned HTTP tasks run.
    #[tokio::test]
    async fn older_feed_completion_preserves_the_newer_discussion_story_and_comments() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.feeds[0].selected = 1;
        app.discussion();
        app.refresh();

        app.refresh_discussion();
        let mut newer = app.story().unwrap().clone();
        newer.kids = Some(vec![3, 4]);
        newer.descendants = Some(2);
        app.apply(Update::Story(
            2,
            app.branches[&2].refreshing.unwrap(),
            Ok(newer),
        ));
        app.apply(Update::Comments(
            2,
            app.branches[&2].loading.as_ref().unwrap().id,
            comments(&[3, 4]),
        ));

        let mut older = stories();
        older[0].score = Some(10);
        deliver_feed(&mut app, 0, older);
        assert_eq!(app.story().unwrap().descendants, Some(2));
        assert_eq!(app.history.previous(2), Some(2));
        assert_eq!(app.branches[&2].ids, [3, 4]);
        assert!(app.branches[&2].comments.contains_key(&4));
        assert_eq!(app.visible_stories().next().unwrap().score, Some(10));
    }

    #[tokio::test]
    async fn switching_to_a_cached_feed_keeps_newer_comments_and_expanded_replies() {
        let mut app = App::new();
        deliver_feed(&mut app, 2, stories());
        app.feeds[2].selected = 1;

        let mut newer = stories();
        newer[1].kids = Some(vec![3, 4]);
        newer[1].descendants = Some(3);
        deliver_feed(&mut app, 0, newer);
        app.feeds[0].selected = 1;
        app.discussion();

        let mut batch = comments(&[3, 4]);
        batch.items[1].kids = vec![5];
        app.apply(Update::Comments(
            2,
            app.branches[&2].loading.as_ref().unwrap().id,
            batch,
        ));
        app.load_comments(2, 4, vec![5], Fetch::Missing);
        app.apply(Update::Comments(
            4,
            app.branches[&4].loading.as_ref().unwrap().id,
            comments(&[5]),
        ));

        app.select_feed(2);
        app.discussion();
        assert!(app.feed().loading.is_none());
        assert_eq!(app.story().unwrap().descendants, Some(3));
        assert_eq!(app.branches[&2].ids, [3, 4]);
        assert!(app.branches[&4].expanded);
        assert!(app.branches[&4].comments.contains_key(&5));
    }

    #[tokio::test]
    async fn repeated_refresh_waits_for_metadata_comments_and_expanded_replies() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.feeds[0].selected = 1;
        app.discussion();
        app.load_comments(2, 3, vec![4], Fetch::Missing);
        let refresh = KeyCode::Char('r').into();

        app.key(refresh);
        let metadata = app.branches[&2].refreshing.unwrap();
        app.key(refresh);
        assert_eq!(app.next_request, metadata);

        let story = app.story().unwrap().clone();
        app.apply(Update::Story(2, metadata, Ok(story)));
        let root_batch = app.branches[&2].loading.as_ref().unwrap().id;
        app.key(refresh);
        assert_eq!(app.next_request, root_batch);

        let mut batch = comments(&[3]);
        batch.items[0].kids = vec![4];
        app.apply(Update::Comments(2, root_batch, batch));
        let reply_batch = app.branches[&3].loading.as_ref().unwrap().id;
        assert_eq!(
            app.branches[&3].loading.as_ref().unwrap().mode,
            Fetch::Refresh
        );
        app.key(refresh);
        assert_eq!(app.next_request, reply_batch);

        app.apply(Update::Comments(3, reply_batch, comments(&[4])));
        app.key(refresh);
        assert_eq!(app.branches[&2].refreshing, Some(reply_batch + 1));
    }

    #[test]
    fn article_launch_records_only_success_for_the_original_story() {
        let mut app = App::new();
        let mut items = stories();
        items[0].descendants = Some(4);
        deliver_feed(&mut app, 0, items);
        app.feeds[0].selected = 1;

        app.apply(Update::ArticleOpened(
            1,
            4,
            Err(io::ErrorKind::NotFound.into()),
        ));
        assert_eq!(app.notice, Some("Could not open article"));
        assert_eq!(app.history.previous(1), None);
        app.apply(Update::ArticleOpened(1, 4, Ok(())));
        assert_eq!(app.history.previous(1), Some(4));
        assert_eq!(app.history.previous(2), None);
    }

    #[tokio::test]
    async fn partial_failure_keeps_next_page_and_retries_only_failed_ids() {
        let mut app = App::new();
        let mut items = stories();
        items[1].kids = Some((3..=13).collect());
        deliver_feed(&mut app, 0, items);
        app.feeds[0].selected = 1;
        app.request_discussion();
        assert_eq!(app.history.previous(2), None);
        let token = app.branches[&2].loading.as_ref().unwrap().id;
        let mut batch = comments(&[3, 4, 5, 6, 7, 8, 9, 10]);
        batch.failed.push(11);
        batch.unavailable.push(12);
        app.apply(Update::Comments(2, token, batch));
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        let last = app.view.len() - 1;
        assert_eq!(app.view.action(last - 1), Some(Action::Retry(2)));
        assert_eq!(app.view.action(last), Some(Action::More(2)));
        app.cursor = last;
        app.activate();
        let branch = &app.branches[&2];
        assert_eq!(branch.requests(Fetch::Missing), [13]);
        app.apply(Update::Comments(
            2,
            branch.loading.as_ref().unwrap().id,
            comments(&[13]),
        ));
        let branch = &app.branches[&2];
        assert_eq!(branch.requests(Fetch::Retry), [11]);
        app.fetch_page(2, Fetch::Retry);
        app.apply(Update::Comments(
            2,
            app.branches[&2].loading.as_ref().unwrap().id,
            comments(&[11]),
        ));
        let branch = &app.branches[&2];
        assert!(branch.failed.is_empty());
        assert_eq!(branch.comments.len(), 10);
        assert!(branch.unavailable.contains(&12));
    }

    #[tokio::test]
    async fn refreshing_an_empty_story_discovers_comments_and_updates_expanded_replies() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.discussion();
        app.key(KeyCode::Char('r').into());
        let mut story = app.story().unwrap().clone();
        story.kids = Some(vec![3]);
        story.descendants = Some(2);
        app.apply(Update::Story(
            1,
            app.branches[&1].refreshing.unwrap(),
            Ok(story.clone()),
        ));
        assert_eq!(app.story().unwrap().descendants, Some(2));
        assert_eq!(app.branches[&1].ids, [3]);
        let mut batch = comments(&[3]);
        batch.items[0].kids = vec![4];
        app.apply(Update::Comments(
            1,
            app.branches[&1].loading.as_ref().unwrap().id,
            batch,
        ));
        app.load_comments(1, 3, vec![4], Fetch::Missing);
        let stale = app.branches[&3].loading.as_ref().unwrap().id;
        app.refresh_discussion();
        story.descendants = Some(3);
        app.apply(Update::Story(
            1,
            app.branches[&1].refreshing.unwrap(),
            Ok(story),
        ));
        let mut batch = comments(&[3]);
        batch.items[0].kids = vec![5, 6];
        app.apply(Update::Comments(
            1,
            app.branches[&1].loading.as_ref().unwrap().id,
            batch,
        ));
        app.apply(Update::Comments(3, stale, comments(&[4])));
        let branch = &app.branches[&3];
        assert_eq!(branch.ids, [5, 6]);
        assert!(branch.expanded);
        assert!(branch.comments.is_empty());
        app.apply(Update::Comments(
            3,
            branch.loading.as_ref().unwrap().id,
            comments(&[5, 6]),
        ));
        assert_eq!(app.branches[&3].comments.len(), 2);
    }

    #[tokio::test]
    async fn inactive_feed_updates_and_evicted_replies_cannot_replace_current_story() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.feeds[0].selected = 1;
        app.request_discussion();
        app.load_comments(2, 3, vec![4], Fetch::Missing);
        let stale = app.branches[&3].loading.as_ref().unwrap().id;
        app.select_feed(1);
        deliver_feed(&mut app, 1, stories());
        deliver_feed(&mut app, 0, vec![]);
        assert_eq!(app.story().unwrap().id, 1);
        for id in 10..10 + DISCUSSION_LIMIT as i32 {
            app.touch_discussion(id);
            app.load_comments(id, id, vec![], Fetch::Missing);
        }
        app.apply(Update::Comments(3, stale, comments(&[4])));
        assert_eq!(app.branches.len(), DISCUSSION_LIMIT);
        assert!(!app.branches.contains_key(&2));
        assert!(!app.branches.contains_key(&3));
    }

    #[tokio::test]
    async fn a_new_comment_above_the_cursor_keeps_the_same_body_line_selected() {
        let mut app = App::new();
        deliver_feed(&mut app, 0, stories());
        app.feeds[0].selected = 1;
        app.discussion();
        let mut initial = comments(&[3]);
        initial.items[0].kids = vec![7];
        app.apply(Update::Comments(
            2,
            app.branches[&2].loading.as_ref().unwrap().id,
            initial,
        ));
        let mut terminal = Terminal::new(TestBackend::new(110, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        app.cursor = 3;
        let action = Some(Action::Replies { parent: 2, id: 3 });
        assert_eq!(app.view.action(app.cursor), action);
        app.refresh_discussion();
        let mut story = app.story().unwrap().clone();
        story.kids = Some(vec![4, 3]);
        app.apply(Update::Story(
            2,
            app.branches[&2].refreshing.unwrap(),
            Ok(story),
        ));
        let mut batch = comments(&[4, 3]);
        batch.items[1].kids = vec![7];
        app.apply(Update::Comments(
            2,
            app.branches[&2].loading.as_ref().unwrap().id,
            batch,
        ));
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        assert_eq!(app.cursor, 6);
        assert_eq!(app.view.action(app.cursor), action);
    }
}
