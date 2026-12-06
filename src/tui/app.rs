use std::path::PathBuf;
use std::sync::Arc;

use anyhow::Result;
use ratatui::crossterm::event::Event;
use ratatui::widgets::TableState;
use tokio::sync::mpsc::UnboundedSender;

use crate::cache::SearchCache;
use crate::downloads::{DownloadManager, DownloadRequest};
use crate::indexer::Indexer;
use crate::model::{SearchSort, Torrent, sort_results};

use super::download::spawn_download;

/// Categories mirror The Pirate Bay's top navigation. `All` is the free-text
/// search scope; the rest map onto apibay's numeric category listings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Category {
    All,
    Audio,
    Video,
    Applications,
    Games,
    Porn,
    Other,
}

impl Category {
    pub const ORDER: [Category; 7] = [
        Category::All,
        Category::Audio,
        Category::Video,
        Category::Applications,
        Category::Games,
        Category::Porn,
        Category::Other,
    ];

    pub fn title(&self) -> &'static str {
        match self {
            Category::All => "All",
            Category::Audio => "Audio",
            Category::Video => "Video",
            Category::Applications => "Apps",
            Category::Games => "Games",
            Category::Porn => "XXX",
            Category::Other => "Other",
        }
    }

    pub fn index(&self) -> usize {
        Category::ORDER.iter().position(|c| c == self).unwrap_or(0)
    }

    /// Category `delta` steps away, wrapping around the tab bar.
    pub fn cycle(self, delta: isize) -> Category {
        let len = Self::ORDER.len() as isize;
        let idx = (self.index() as isize + delta).rem_euclid(len) as usize;
        Self::ORDER[idx]
    }

    fn search_query(self, typed: &str) -> Option<String> {
        match self {
            Category::All => {
                let typed = typed.trim();
                (!typed.is_empty()).then(|| typed.to_string())
            }
            Category::Audio => Some("category:100".to_string()),
            Category::Video => Some("category:200".to_string()),
            Category::Applications => Some("category:300".to_string()),
            Category::Games => Some("category:400".to_string()),
            Category::Porn => Some("category:500".to_string()),
            Category::Other => Some("category:600".to_string()),
        }
    }
}

/// Search results and the 48-hour popular list are separate from category tabs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Search,
    Trending,
}

impl View {
    pub const ORDER: [View; 2] = [View::Search, View::Trending];

    pub fn title(self) -> &'static str {
        match self {
            View::Search => "Search",
            View::Trending => "Trending",
        }
    }
}

/// Map a torrent's numeric category code to a short icon + label for display.
pub fn category_label(code: &str) -> (&'static str, &'static str) {
    match code.chars().next() {
        Some('1') => ("♪", "Audio"),
        Some('2') => ("▶", "Video"),
        Some('3') => ("⚙", "Apps"),
        Some('4') => ("🎮", "Games"),
        Some('5') => ("♥", "XXX"),
        _ => ("◈", "Other"),
    }
}

#[derive(PartialEq, Eq)]
pub enum InputMode {
    /// Navigating the results list.
    Normal,
    /// Typing in the search box.
    Editing,
    /// Navigating the downloads list, including when it is empty.
    Downloads,
}

/// A download in flight, keyed by torrent id in [`App::downloads`].
pub struct Download {
    pub name: String,
    pub downloaded: u64,
    pub total: u64,
    pub speed: f64,
    pub done: bool,
    pub error: Option<String>,
    pub status: &'static str,
}

/// Messages funneled into the single event loop from the input thread and the
/// async fetch / download tasks.
pub enum Msg {
    Term(Event),
    /// Results for request `generation`. Stale generations are dropped.
    Results(u64, View, Category, Result<Vec<Torrent>, String>),
    DlProgress {
        id: String,
        name: String,
        downloaded: u64,
        total: u64,
        speed: f64,
        done: bool,
    },
    DlError {
        id: String,
        err: String,
    },
    DlStatus {
        id: String,
        status: &'static str,
    },
    DlComplete {
        path: PathBuf,
    },
}

pub struct DestinationPicker {
    request: DownloadRequest,
    pub folders: Vec<(String, PathBuf)>,
    pub selected: usize,
}

impl DestinationPicker {
    pub fn move_selection(&mut self, delta: isize) {
        self.selected = self
            .selected
            .saturating_add_signed(delta)
            .min(self.folders.len() - 1);
    }
}

pub struct App {
    pub indexer: Arc<dyn Indexer>,
    pub cache: SearchCache,
    pub limit: usize,
    pub sort: SearchSort,
    pub manager: Option<Arc<DownloadManager>>,
    pub output_dir: PathBuf,
    pub download_startup_status: Option<String>,
    pub tx: UnboundedSender<Msg>,

    pub query: String,
    /// Cursor position within `query`, measured in characters (0..=char_count).
    pub cursor: usize,
    pub input_mode: InputMode,
    pub view: View,
    pub category: Category,
    pub show_xxx: bool,

    pub results: Vec<Torrent>,
    pub table_state: TableState,
    pub loading: bool,
    pub status: String,
    /// Monotonic request id; only the newest fetch is allowed to land.
    pub generation: u64,

    pub mouse_targets: Vec<(ratatui::layout::Rect, super::ui::MouseTarget)>,
    pub download_selection: Option<String>,
    pub download_offset: usize,
    pub downloads: std::collections::HashMap<String, Download>,
    download_history: Vec<String>,
    /// Whether the torrent detail popup is open.
    pub show_detail: bool,
    pub show_help: bool,
    pub destination_picker: Option<DestinationPicker>,
    pub should_quit: bool,
}

impl App {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        indexer: Arc<dyn Indexer>,
        cache: SearchCache,
        limit: usize,
        sort: SearchSort,
        manager: Option<Arc<DownloadManager>>,
        output_dir: PathBuf,
        tx: UnboundedSender<Msg>,
        initial_query: Option<String>,
    ) -> Self {
        let query = initial_query.unwrap_or_default();
        let cursor = query.chars().count();
        let has_query = !query.trim().is_empty();
        Self {
            indexer,
            cache,
            limit,
            sort,
            manager,
            output_dir,
            download_startup_status: None,
            tx,
            query,
            cursor,
            input_mode: InputMode::Normal,
            view: if has_query {
                View::Search
            } else {
                View::Trending
            },
            category: Category::All,
            show_xxx: false,
            results: Vec::new(),
            table_state: TableState::default(),
            loading: false,
            status: "Type a query and press Enter — or pick a category with ← / →".into(),
            generation: 0,
            mouse_targets: Vec::new(),
            download_selection: None,
            download_offset: 0,
            downloads: std::collections::HashMap::new(),
            download_history: Vec::new(),
            show_detail: false,
            show_help: false,
            destination_picker: None,
            should_quit: false,
        }
    }

    fn cursor_byte(&self) -> usize {
        self.query
            .char_indices()
            .nth(self.cursor)
            .map(|(i, _)| i)
            .unwrap_or(self.query.len())
    }

    fn char_count(&self) -> usize {
        self.query.chars().count()
    }

    pub fn input_insert(&mut self, c: char) {
        let byte = self.cursor_byte();
        self.query.insert(byte, c);
        self.cursor += 1;
    }

    /// Delete the character before the cursor (Backspace).
    pub fn input_backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        self.cursor -= 1;
        let byte = self.cursor_byte();
        self.query.remove(byte);
    }

    /// Delete the character under the cursor (Delete).
    pub fn input_delete(&mut self) {
        if self.cursor >= self.char_count() {
            return;
        }
        let byte = self.cursor_byte();
        self.query.remove(byte);
    }

    pub fn input_left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn input_right(&mut self) {
        if self.cursor < self.char_count() {
            self.cursor += 1;
        }
    }

    pub fn input_home(&mut self) {
        self.cursor = 0;
    }

    pub fn input_end(&mut self) {
        self.cursor = self.char_count();
    }

    pub fn selected(&self) -> Option<&Torrent> {
        self.table_state
            .selected()
            .and_then(|i| self.results.get(i))
    }

    pub fn select_next(&mut self) {
        if self.results.is_empty() {
            return;
        }
        let i = match self.table_state.selected() {
            Some(i) => (i + 1).min(self.results.len() - 1),
            None => 0,
        };
        self.table_state.select(Some(i));
    }

    pub fn select_prev(&mut self) {
        if self.results.is_empty() {
            return;
        }
        let i = self
            .table_state
            .selected()
            .map(|i| i.saturating_sub(1))
            .unwrap_or(0);
        self.table_state.select(Some(i));
    }

    pub fn select_page(&mut self, delta: isize) {
        if self.results.is_empty() {
            return;
        }
        let cur = self.table_state.selected().unwrap_or(0) as isize;
        let next = cur
            .saturating_add(delta)
            .clamp(0, self.results.len() as isize - 1);
        self.table_state.select(Some(next as usize));
    }

    /// Kick off a fetch for the current category / query and bump the generation so
    /// in-flight older requests are ignored when they return.
    pub fn fetch(&mut self) {
        self.generation += 1;
        let generation = self.generation;
        let view = self.view;
        let category = self.category;
        let indexer = Arc::clone(&self.indexer);
        let cache = self.cache.clone();
        let tx = self.tx.clone();
        // Apply the display limit after filtering XXX rows.
        let limit = usize::MAX;

        if view == View::Trending {
            self.loading = true;
            self.status = "Loading popular torrents from the last 48 hours…".into();
            tokio::spawn(async move {
                let res = load_trending(indexer, cache, limit)
                    .await
                    .map_err(|error| error.to_string());
                let _ = tx.send(Msg::Results(generation, view, category, res));
            });
            return;
        }

        let Some(query) = category.search_query(&self.query) else {
            self.results.clear();
            self.table_state.select(None);
            self.loading = false;
            self.status = "Type a query and press Enter — or pick a category with ← / →".into();
            return;
        };

        self.loading = true;
        self.status = match category {
            Category::All => format!("Searching for \"{query}\"…"),
            other => format!("Browsing {}…", other.title()),
        };
        tokio::spawn(async move {
            let res = load_results(indexer, cache, &query, limit)
                .await
                .map_err(|error| error.to_string());
            let _ = tx.send(Msg::Results(generation, view, category, res));
        });
    }

    /// Apply a settled fetch result, dropping empty/sentinel rows apibay
    /// returns when there are no matches.
    pub fn apply_results(
        &mut self,
        generation: u64,
        view: View,
        category: Category,
        res: Result<Vec<Torrent>, String>,
    ) {
        if generation != self.generation {
            return;
        }
        self.loading = false;
        match res {
            Ok(mut torrents) => {
                if torrents.len() == 1 && torrents[0].id == "0" {
                    torrents.clear();
                }
                if !self.show_xxx {
                    torrents.retain(|torrent| {
                        !torrent
                            .category
                            .as_deref()
                            .is_some_and(|code| code.starts_with('5'))
                    });
                }
                torrents.truncate(self.limit);
                self.results = sort_results(torrents, self.sort);
                if self.results.is_empty() {
                    self.table_state.select(None);
                    self.status = match view {
                        View::Trending => "No popular torrents in the last 48 hours".into(),
                        View::Search => "No results found".into(),
                    };
                } else {
                    self.table_state.select(Some(0));
                    self.status = match view {
                        View::Trending => {
                            format!("{} popular in the last 48 hours", self.results.len())
                        }
                        View::Search => {
                            let scope = match category {
                                Category::All => format!("\"{}\"", self.query.trim()),
                                other => other.title().to_string(),
                            };
                            format!("{} results for {}", self.results.len(), scope)
                        }
                    };
                }
            }
            Err(error) => {
                self.results.clear();
                self.table_state.select(None);
                self.status = format!("Error: {error}");
            }
        }
    }

    pub fn set_category(&mut self, category: Category) {
        if self.category != category && (self.show_xxx || category != Category::Porn) {
            self.category = category;
            self.input_mode = InputMode::Normal;
            self.fetch();
        }
    }

    pub fn next_category(&mut self, delta: isize) {
        if self.view == View::Trending {
            self.status = "Categories filter search. Press t for the Search tab.".into();
            return;
        }
        let mut category = self.category.cycle(delta);
        if !self.show_xxx && category == Category::Porn {
            category = category.cycle(delta.signum());
        }
        self.set_category(category);
    }

    pub fn toggle_xxx(&mut self) {
        self.show_xxx = !self.show_xxx;
        if !self.show_xxx && self.category == Category::Porn {
            self.category = Category::All;
        }
        self.input_mode = InputMode::Normal;
        self.results.clear();
        self.table_state.select(None);
        self.fetch();
    }

    pub fn toggle_view(&mut self) {
        self.set_view(match self.view {
            View::Search => View::Trending,
            View::Trending => View::Search,
        });
    }

    pub fn set_view(&mut self, view: View) {
        if self.view == view {
            return;
        }
        self.view = view;
        self.input_mode = InputMode::Normal;
        self.fetch();
    }

    pub fn download_order(&self) -> Vec<&str> {
        self.download_history
            .iter()
            .rev()
            .map(String::as_str)
            .collect()
    }

    pub fn move_download_selection(&mut self, delta: isize) {
        self.input_mode = InputMode::Downloads;
        let order = self.download_order();
        let current = order
            .iter()
            .position(|id| Some(*id) == self.download_selection.as_deref());
        if !order.is_empty() {
            let index = current
                .map_or(0, |index| index.saturating_add_signed(delta))
                .min(order.len() - 1);
            self.download_selection = Some(order[index].to_owned());
        }
    }

    pub async fn remove_selected_download(&mut self) {
        let Some(id) = self.download_selection.clone() else {
            self.status = "No download selected".into();
            return;
        };
        if !self
            .downloads
            .get(&id)
            .is_some_and(|download| download.done)
        {
            self.status = "Only completed downloads can be removed".into();
            return;
        }
        let Some(manager) = &self.manager else { return };
        match manager.remove_completed(&id).await {
            Ok(()) => self.on_download_removed(&id),
            Err(error) => self.status = format!("Removal failed: {error:#}"),
        }
    }

    fn on_download_removed(&mut self, id: &str) {
        if self.download_selection.as_deref() == Some(id) {
            let order = self.download_order();
            self.download_selection = order
                .iter()
                .position(|item| *item == id)
                .and_then(|index| {
                    order.get(index + 1).or_else(|| {
                        index
                            .checked_sub(1)
                            .and_then(|previous| order.get(previous))
                    })
                })
                .map(|next| (*next).to_owned());
        }
        self.downloads.remove(id);
        self.download_history.retain(|item| item != id);
        self.status = "Removed from downloads. Files kept.".into();
    }

    pub async fn clean_completed_downloads(&mut self) {
        let ids = self
            .download_order()
            .into_iter()
            .filter(|id| self.downloads[*id].done)
            .map(str::to_owned)
            .collect::<Vec<_>>();
        if ids.is_empty() {
            self.status = "No completed downloads to clean".into();
            return;
        }
        let Some(manager) = self.manager.clone() else {
            return;
        };
        let mut removed = 0;
        let mut failures = Vec::new();
        for id in ids {
            match manager.remove_completed(&id).await {
                Ok(()) => {
                    self.on_download_removed(&id);
                    removed += 1;
                }
                Err(error) => failures.push(error),
            }
        }
        self.status = format!("Removed {removed} completed downloads. Files kept.");
        if let Some(error) = failures.first() {
            self.status
                .push_str(&format!(" {} failed. {error:#}", failures.len()));
        }
    }

    /// Pick a destination for the highlighted torrent.
    pub fn download_selected(&mut self) {
        let Some(torrent) = self.selected() else {
            self.status = "Nothing selected to download".into();
            return;
        };
        let id = torrent.id.clone();
        let name = torrent.name.clone();
        let request = DownloadRequest::from_torrent(torrent);

        if let Some(download) = self.downloads.get(&id).filter(|item| item.error.is_none()) {
            self.status = if download.done {
                format!("Already downloaded: {name}")
            } else {
                format!("{}: {name}", download.status)
            };
            return;
        }
        let Some(manager) = &self.manager else {
            if self.download_startup_status.is_none() {
                self.status = "Torrent session unavailable — cannot download".into();
            }
            return;
        };

        let layout = manager.layout();
        let mut folders = vec![("Completed".into(), layout.completed.clone())];
        folders.extend(
            layout
                .destinations
                .iter()
                .map(|(name, path)| (name.clone(), path.clone())),
        );
        self.destination_picker = Some(DestinationPicker {
            request,
            folders,
            selected: 0,
        });
    }

    pub fn confirm_destination(&mut self, index: usize) {
        let (Some(picker), Some(manager)) = (self.destination_picker.take(), self.manager.clone())
        else {
            return;
        };
        let mut request = picker.request;
        if index != 0 {
            request.destination = Some(picker.folders[index].0.clone());
        }
        let id = request.id.clone();
        let name = request.name.clone();
        if !self.downloads.contains_key(&id) {
            self.download_history.push(id.clone());
        }
        self.downloads.insert(
            id.clone(),
            Download {
                name: name.clone(),
                downloaded: 0,
                total: request.expected_bytes,
                speed: 0.0,
                done: false,
                error: None,
                status: "Resolving metadata",
            },
        );
        self.status = format!("Resolving metadata: {name}");
        spawn_download(manager, request, self.tx.clone());
    }

    pub fn finish_download_startup(
        &mut self,
        result: Result<(Arc<DownloadManager>, Result<Vec<DownloadRequest>>)>,
    ) {
        let (manager, requests) = match result {
            Ok(ready) => ready,
            Err(error) => {
                self.download_startup_status = Some(format!("Downloads unavailable: {error:#}"));
                return;
            }
        };
        self.output_dir = manager.layout().root.clone();
        self.manager = Some(Arc::clone(&manager));
        self.download_startup_status = None;
        let requests = match requests {
            Ok(requests) => requests,
            Err(error) => {
                self.download_startup_status =
                    Some(format!("Could not restore downloads: {error:#}"));
                return;
            }
        };
        for request in requests {
            if self.downloads.contains_key(&request.id) {
                continue;
            }
            self.download_history.push(request.id.clone());
            self.downloads.insert(
                request.id.clone(),
                Download {
                    name: request.name.clone(),
                    downloaded: 0,
                    total: request.expected_bytes,
                    speed: 0.0,
                    done: false,
                    error: None,
                    status: "Restoring download",
                },
            );
            spawn_download(manager.clone(), request, self.tx.clone());
        }
    }

    /// Copy the highlighted torrent's magnet link to the system clipboard.
    pub fn copy_magnet(&mut self) {
        let Some(torrent) = self.selected() else {
            self.status = "Nothing selected to copy".into();
            return;
        };
        let magnet = torrent.resolved_magnet();
        self.status = match super::clipboard::copy(&magnet) {
            Ok(()) => "Magnet link copied to clipboard".into(),
            Err(error) => format!("Copy failed: {error}"),
        };
    }

    pub fn on_progress(
        &mut self,
        id: String,
        name: String,
        downloaded: u64,
        total: u64,
        speed: f64,
        done: bool,
    ) {
        let entry = self.downloads.entry(id.clone()).or_insert_with(|| {
            self.download_history.push(id);
            Download {
                name,
                downloaded: 0,
                total: 0,
                speed: 0.0,
                done: false,
                error: None,
                status: "Downloading",
            }
        });
        entry.downloaded = downloaded;
        entry.total = total;
        entry.speed = speed;
        entry.done = done;
    }

    pub fn on_download_error(&mut self, id: String, err: String) {
        if let Some(download) = self.downloads.get_mut(&id) {
            self.status = format!("Download failed: {err}");
            download.error = Some(err);
        }
    }

    pub fn completed_downloads(&self) -> usize {
        self.downloads
            .values()
            .filter(|download| download.done)
            .count()
    }

    /// Number of downloads still running (not finished, no error).
    pub fn active_downloads(&self) -> usize {
        self.downloads
            .values()
            .filter(|download| !download.done && download.error.is_none())
            .count()
    }
}

async fn load_trending(
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    limit: usize,
) -> Result<Vec<Torrent>> {
    const KEY: &str = "trending:48h";
    if let Ok(Some(results)) = cache.get(KEY, limit).await {
        return Ok(results);
    }

    let results = indexer.trending(limit).await?;
    let _ = cache.put(KEY, limit, &results).await;
    Ok(results)
}

async fn load_results(
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    query: &str,
    limit: usize,
) -> Result<Vec<Torrent>> {
    if let Ok(Some(results)) = cache.get(query, limit).await {
        return Ok(results);
    }

    let results = indexer.search(query, limit).await?;
    let _ = cache.put(query, limit, &results).await;
    Ok(results)
}

#[cfg(test)]
pub(super) mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use async_trait::async_trait;
    use tokio::sync::mpsc;

    use super::*;
    use crate::indexer::Indexer;

    struct StubIndexer;

    #[async_trait]
    impl Indexer for StubIndexer {
        async fn search(&self, _query: &str, _limit: usize) -> Result<Vec<Torrent>> {
            Ok(Vec::new())
        }

        async fn trending(&self, _limit: usize) -> Result<Vec<Torrent>> {
            Ok(Vec::new())
        }

        async fn info(&self, _id: &str) -> Result<Torrent> {
            anyhow::bail!("unused")
        }
    }

    pub(crate) fn test_app() -> App {
        let mut app = app_with_query(None);
        app.view = View::Search;
        app.input_mode = InputMode::Editing;
        app
    }

    fn app_with_query(query: Option<String>) -> App {
        let (tx, _rx) = mpsc::unbounded_channel();
        App::new(
            Arc::new(StubIndexer),
            SearchCache::new(
                PathBuf::from("/tmp/pirata-tui-test"),
                Duration::from_secs(60),
            ),
            20,
            SearchSort::Seeders,
            None,
            PathBuf::from("/tmp/pirata-downloads"),
            tx,
            query,
        )
    }

    #[tokio::test]
    async fn startup_loads_trending_unless_given_a_search_query() {
        let mut app = app_with_query(None);
        assert_eq!(app.view, View::Trending);
        assert!(app.input_mode == InputMode::Normal);
        app.fetch();
        assert!(app.loading);
        assert!(app.status.starts_with("Loading popular torrents"));

        let mut app = app_with_query(Some("ubuntu".into()));
        assert_eq!(app.view, View::Search);
        app.fetch();
        assert!(app.loading);
        assert!(app.status.starts_with("Searching for \"ubuntu\""));
    }

    pub(in crate::tui) fn torrent(id: &str, name: &str, category: &str) -> Torrent {
        Torrent {
            id: id.into(),
            name: name.into(),
            info_hash: "0123456789ABCDEF0123456789ABCDEF01234567".into(),
            magnet: None,
            seeders: 10,
            leechers: 1,
            size_bytes: 1024,
            status: Some("vip".into()),
            uploaded_by: Some("tester".into()),
            description: None,
            category: Some(category.into()),
            subcategory: None,
            added: Some(1_613_347_200),
        }
    }

    #[test]
    fn category_labels_map_by_leading_digit() {
        assert_eq!(category_label("101"), ("♪", "Audio"));
        assert_eq!(category_label("207"), ("▶", "Video"));
        assert_eq!(category_label("399"), ("⚙", "Apps"));
        assert_eq!(category_label("400"), ("🎮", "Games"));
        assert_eq!(category_label("505"), ("♥", "XXX"));
        assert_eq!(category_label("605"), ("◈", "Other"));
        assert_eq!(category_label(""), ("◈", "Other"));
    }

    #[test]
    fn category_cycle_wraps_both_directions() {
        assert_eq!(Category::All.cycle(1), Category::Audio);
        assert_eq!(Category::All.cycle(-1), Category::Other);
        assert_eq!(Category::Other.cycle(1), Category::All);
        assert_eq!(Category::All.cycle(7), Category::All);
    }

    #[test]
    fn apply_results_populates_and_selects_first() {
        let mut app = test_app();
        let rows = vec![torrent("1", "First", "200"), torrent("2", "Second", "200")];
        app.apply_results(app.generation, View::Search, Category::Video, Ok(rows));
        assert_eq!(app.results.len(), 2);
        assert_eq!(app.table_state.selected(), Some(0));
        assert!(app.status.contains("2 results for Video"));
        assert!(!app.loading);
    }

    #[test]
    fn apply_results_drops_no_results_sentinel() {
        let mut app = test_app();
        app.apply_results(
            app.generation,
            View::Search,
            Category::All,
            Ok(vec![torrent("0", "No results", "0")]),
        );
        assert!(app.results.is_empty());
        assert_eq!(app.table_state.selected(), None);
        assert_eq!(app.status, "No results found");
    }

    #[test]
    fn apply_results_ignores_stale_generation() {
        let mut app = test_app();
        app.generation = 5;
        app.apply_results(
            4,
            View::Search,
            Category::All,
            Ok(vec![torrent("1", "Late", "200")]),
        );
        assert!(app.results.is_empty());
    }

    #[test]
    fn apply_results_surfaces_errors() {
        let mut app = test_app();
        app.apply_results(
            app.generation,
            View::Search,
            Category::All,
            Err("boom".into()),
        );
        assert!(app.results.is_empty());
        assert!(app.status.starts_with("Error:"));
    }

    #[test]
    fn selection_stays_within_bounds() {
        let mut app = test_app();
        let rows = (0..3)
            .map(|i| torrent(&i.to_string(), "T", "200"))
            .collect();
        app.apply_results(app.generation, View::Search, Category::Video, Ok(rows));

        app.select_next();
        app.select_next();
        app.select_next();
        assert_eq!(app.table_state.selected(), Some(2));

        app.select_prev();
        assert_eq!(app.table_state.selected(), Some(1));

        app.select_page(isize::MAX);
        assert_eq!(app.table_state.selected(), Some(2));

        app.select_page(-(isize::MAX));
        assert_eq!(app.table_state.selected(), Some(0));
    }

    #[test]
    fn download_without_session_reports_status() {
        let mut app = test_app();
        app.apply_results(
            app.generation,
            View::Search,
            Category::Video,
            Ok(vec![torrent("1", "Movie", "200")]),
        );
        app.download_selected();
        assert!(app.downloads.is_empty());
        assert!(app.status.contains("session unavailable"));
    }

    #[test]
    fn input_edits_at_cursor_position() {
        let mut app = test_app();
        for c in "ubuntu".chars() {
            app.input_insert(c);
        }
        assert_eq!(app.query, "ubuntu");
        assert_eq!(app.cursor, 6);

        app.input_left();
        app.input_left();
        assert_eq!(app.cursor, 4);
        app.input_insert('X');
        assert_eq!(app.query, "ubunXtu");
        assert_eq!(app.cursor, 5);

        app.input_backspace();
        assert_eq!(app.query, "ubuntu");
        assert_eq!(app.cursor, 4);

        app.input_delete();
        assert_eq!(app.query, "ubunu");
        assert_eq!(app.cursor, 4);
    }

    #[test]
    fn input_cursor_movement_clamps_at_bounds() {
        let mut app = test_app();
        for c in "ab".chars() {
            app.input_insert(c);
        }
        app.input_home();
        assert_eq!(app.cursor, 0);
        app.input_left();
        assert_eq!(app.cursor, 0);
        app.input_backspace();
        assert_eq!(app.query, "ab");

        app.input_end();
        assert_eq!(app.cursor, 2);
        app.input_right();
        assert_eq!(app.cursor, 2);
        app.input_delete();
        assert_eq!(app.query, "ab");
    }

    #[test]
    fn input_handles_multibyte_chars() {
        let mut app = test_app();
        for c in "café".chars() {
            app.input_insert(c);
        }
        assert_eq!(app.cursor, 4);
        app.input_backspace();
        assert_eq!(app.query, "caf");
    }

    #[test]
    fn removing_downloads_keeps_focus_and_selects_a_neighbor() {
        let mut app = test_app();
        for id in ["a", "b", "c"] {
            app.on_progress(id.into(), id.into(), 100, 100, 0.0, true);
        }
        app.move_download_selection(0);
        app.move_download_selection(1);
        app.on_download_removed("b");
        assert_eq!(app.download_selection.as_deref(), Some("a"));
        app.on_download_removed("c");
        assert_eq!(app.download_selection.as_deref(), Some("a"));
        app.on_download_removed("a");
        assert!(app.download_selection.is_none());
        assert!(app.input_mode == InputMode::Downloads);
    }

    #[test]
    fn download_progress_tracks_active_count() {
        let mut app = test_app();
        app.on_progress("a".into(), "A".into(), 50, 100, 1.0, false);
        app.on_progress("b".into(), "B".into(), 100, 100, 0.0, true);
        assert_eq!(app.downloads.len(), 2);
        assert_eq!(app.active_downloads(), 1);
    }

    #[test]
    fn renders_search_shell() {
        let mut app = test_app();
        let backend = ratatui::backend::TestBackend::new(120, 32);
        let mut terminal = ratatui::Terminal::new(backend).expect("terminal");
        terminal
            .draw(|frame| super::super::ui::render(frame, &mut app))
            .expect("draw");
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(!view.contains("PIRATA"), "{view}");
        assert!(view.contains("Search"), "{view}");
        assert!(view.contains("Trending"), "{view}");
        assert!(view.contains("Categories"), "{view}");
        assert!(view.contains("Audio"), "{view}");
    }

    #[test]
    fn active_downloads_remain_visible_when_completed_downloads_are_restored() {
        let mut app = test_app();
        for index in 0..20 {
            app.on_progress(
                format!("done-{index}"),
                format!("Finished-{index}"),
                100,
                100,
                0.0,
                true,
            );
        }
        app.on_progress("a".into(), "Downloading-A".into(), 20, 100, 1.0, false);
        app.on_progress("b".into(), "Downloading-B".into(), 30, 100, 1.0, false);
        app.on_progress("c".into(), "Downloading-C".into(), 40, 100, 1.0, false);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 32)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(frame, &mut app))
            .unwrap();
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(view.contains("3 active · 20 complete"));
        assert!(view.contains("Downloading-A"));
        assert!(view.contains("Downloading-B"));
        assert!(view.contains("Downloading-C"));
    }

    #[tokio::test]
    async fn xxx_toggle_filters_search_and_trending_before_the_limit() {
        for view in [View::Search, View::Trending] {
            let mut app = app_with_query(Some("example".into()));
            app.view = view;
            app.limit = 2;
            let results = vec![
                torrent("1", "Adult category", "500"),
                torrent("2", "Adult subcategory", "505"),
                torrent("3", "Video", "200"),
                torrent("4", "Audio", "101"),
            ];

            assert!(!app.show_xxx);
            app.apply_results(app.generation, view, Category::All, Ok(results.clone()));
            assert_eq!(app.results.len(), 2);
            assert_eq!(app.results[0].id, "3");
            assert_eq!(app.results[1].id, "4");

            app.toggle_xxx();
            app.apply_results(app.generation, view, Category::All, Ok(results.clone()));
            assert_eq!(app.results.len(), 2);
            assert_eq!(app.results[0].id, "1");
            assert_eq!(app.results[1].id, "2");

            let previous_generation = app.generation;
            app.toggle_xxx();
            app.apply_results(previous_generation, view, Category::All, Ok(results));
            assert!(app.results.is_empty());
        }
    }

    #[test]
    fn download_startup_failure_keeps_search_usable() {
        let mut app = test_app();
        app.download_startup_status = Some("Starting downloads…".into());
        app.apply_results(
            app.generation,
            View::Search,
            Category::All,
            Ok(vec![torrent("9", "Available", "200")]),
        );
        app.finish_download_startup(Err(anyhow::anyhow!("download folder unavailable")));
        app.download_selected();

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 32)).unwrap();
        terminal
            .draw(|frame| super::super::ui::render(frame, &mut app))
            .unwrap();
        let view = terminal.backend().to_string();
        assert!(view.contains("Available"), "{view}");
        assert!(
            view.contains("Downloads unavailable: download folder unavailable"),
            "{view}"
        );
        assert!(app.destination_picker.is_none());
    }

    #[test]
    fn trending_stays_off_the_category_tabs() {
        let mut app = test_app();
        assert_eq!(app.view, View::Search);
        app.view = View::Trending;
        assert_eq!(app.category, Category::All);

        app.apply_results(
            app.generation,
            View::Trending,
            Category::All,
            Ok(vec![torrent("9", "Popular", "200")]),
        );
        assert!(app.status.contains("popular in the last 48 hours"));

        app.next_category(1);
        assert_eq!(app.category, Category::All);
        assert_eq!(app.view, View::Trending);
        assert!(app.status.contains("Press t"));
    }
}
