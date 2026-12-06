// The TUI layout, palette, and keybindings are adapted from piratebay.
// Copyright (c) 2025 Tsiry Sandratraina
// https://github.com/tsirysndr/piratebay
// Licensed under the MIT License.

mod app;
mod clipboard;
mod download;
mod ui;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::{Result, anyhow};
use ratatui::crossterm::{
    event::{
        self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEventKind, KeyModifiers,
        MouseButton, MouseEvent, MouseEventKind,
    },
    execute,
};
use ratatui::layout::Position;
use tokio::sync::mpsc::{self, UnboundedSender};

use crate::cache::SearchCache;
use crate::config::{DownloadsConfig, LibrqbitConfig};
use crate::downloads::DownloadManager;
use crate::indexer::Indexer;
use crate::model::SearchSort;

use app::{App, InputMode, Msg, View};
use ui::MouseTarget;

/// Launch the interactive TUI. Downloads are written to `output_dir`.
pub async fn run(
    output_dir: PathBuf,
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    initial_query: Option<String>,
    limit: usize,
    sort: SearchSort,
) -> Result<()> {
    let engine = LibrqbitConfig {
        download_dir: Some(output_dir.display().to_string()),
    };
    run_with_config(
        engine,
        DownloadsConfig::default(),
        indexer,
        cache,
        initial_query,
        limit,
        sort,
    )
    .await
}

pub(crate) async fn run_with_config(
    engine: LibrqbitConfig,
    downloads: DownloadsConfig,
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    initial_query: Option<String>,
    limit: usize,
    sort: SearchSort,
) -> Result<()> {
    run_with_downloads(
        async move { DownloadManager::new(&engine, downloads).await },
        indexer,
        cache,
        initial_query,
        limit,
        sort,
    )
    .await
}

pub async fn run_with_manager(
    manager: Arc<DownloadManager>,
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    initial_query: Option<String>,
    limit: usize,
    sort: SearchSort,
) -> Result<()> {
    run_with_downloads(
        async { Ok(manager) },
        indexer,
        cache,
        initial_query,
        limit,
        sort,
    )
    .await
}

async fn run_with_downloads(
    manager: impl Future<Output = Result<Arc<DownloadManager>>>,
    indexer: Arc<dyn Indexer>,
    cache: SearchCache,
    initial_query: Option<String>,
    limit: usize,
    sort: SearchSort,
) -> Result<()> {
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let mut app = App::new(
        indexer,
        cache,
        limit,
        sort,
        None,
        PathBuf::new(),
        tx.clone(),
        initial_query,
    );
    app.download_startup_status = Some("Starting downloads…".into());
    app.fetch();

    let mut starting_manager = None;
    let mut terminal = ratatui::init();
    let stop_input = Arc::new(AtomicBool::new(false));
    let mut input_thread = None;
    let result = async {
        execute!(std::io::stdout(), EnableMouseCapture)?;
        input_thread = Some(spawn_input_thread(tx, stop_input.clone()));
        terminal.draw(|frame| ui::render(frame, &mut app))?;
        let startup = async {
            let manager = manager.await?;
            let worker_manager = Arc::clone(&manager);
            starting_manager = Some(Arc::clone(&manager));
            let requests = tokio::task::spawn_blocking(move || worker_manager.resumable())
                .await
                .map_err(anyhow::Error::from)
                .and_then(|requests| requests);
            Ok((manager, requests))
        };
        tokio::pin!(startup);
        let mut starting = true;
        loop {
            let msg = tokio::select! {
                result = &mut startup, if starting => {
                    starting = false;
                    app.finish_download_startup(result);
                    terminal.draw(|frame| ui::render(frame, &mut app))?;
                    continue;
                }
                msg = rx.recv() => msg,
            };
            let Some(msg) = msg else { break };
            match msg {
                Msg::Term(event) => handle_term(&mut app, event).await,
                Msg::Results(generation, view, category, res) => {
                    app.apply_results(generation, view, category, res)
                }
                Msg::DlProgress {
                    id,
                    name,
                    downloaded,
                    total,
                    speed,
                    done,
                } => app.on_progress(id, name, downloaded, total, speed, done),
                Msg::DlError { id, err } => app.on_download_error(id, err),
                Msg::DlStatus { id, status } => {
                    if let Some(download) = app.downloads.get_mut(&id) {
                        download.status = status;
                    }
                }
                Msg::DlComplete { path } => app.status = format!("Completed → {}", path.display()),
            }
            if app.should_quit {
                break;
            }
            terminal.draw(|frame| ui::render(frame, &mut app))?;
        }
        Ok::<(), anyhow::Error>(())
    }
    .await;

    stop_input.store(true, Ordering::Relaxed);
    if let Some(thread) = input_thread {
        let _ = thread.join();
    }
    let mouse_result = execute!(std::io::stdout(), DisableMouseCapture);
    ratatui::restore();
    if let Some(manager) = starting_manager {
        manager.shutdown().await;
    }
    result?;
    mouse_result.map_err(|error| anyhow!(error))
}

/// Read terminal events on a dedicated thread with a bounded wait so the
/// reader can stop before terminal modes are restored.
fn spawn_input_thread(tx: UnboundedSender<Msg>, stop: Arc<AtomicBool>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        while !stop.load(Ordering::Relaxed) {
            match event::poll(Duration::from_millis(100)) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(_) => break,
            }
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let Ok(event) = event::read() else { break };
            if let Event::Mouse(mouse) = event
                && !matches!(
                    mouse.kind,
                    MouseEventKind::Down(MouseButton::Left)
                        | MouseEventKind::ScrollUp
                        | MouseEventKind::ScrollDown
                )
            {
                continue;
            }
            if tx.send(Msg::Term(event)).is_err() {
                break;
            }
        }
    })
}

fn handle_mouse(app: &mut App, mouse: MouseEvent) {
    if app.show_help || app.show_detail {
        return;
    }
    let position = Position::new(mouse.column, mouse.row);
    let target = app
        .mouse_targets
        .iter()
        .rev()
        .find(|(area, _)| area.contains(position))
        .map(|(_, target)| target.clone());

    let delta = match mouse.kind {
        MouseEventKind::ScrollUp => -1,
        MouseEventKind::ScrollDown => 1,
        _ => 0,
    };
    if let Some(picker) = &mut app.destination_picker {
        if delta != 0 {
            picker.move_selection(delta);
        } else if mouse.kind == MouseEventKind::Down(MouseButton::Left)
            && let Some(MouseTarget::Destination(index)) = target
        {
            app.confirm_destination(index);
        }
        return;
    }

    if delta != 0 {
        match target {
            Some(MouseTarget::Downloads | MouseTarget::Download(_)) => {
                app.move_download_selection(delta)
            }
            Some(MouseTarget::Results | MouseTarget::Result(_)) => {
                app.download_selection = None;
                app.input_mode = InputMode::Normal;
                app.select_page(delta);
            }
            _ => {}
        }
        return;
    }
    if mouse.kind != MouseEventKind::Down(MouseButton::Left) {
        return;
    }
    match target {
        Some(MouseTarget::Search) => {
            app.download_selection = None;
            focus_search(app);
        }
        Some(MouseTarget::View(view)) => {
            app.download_selection = None;
            if app.input_mode == InputMode::Downloads {
                app.input_mode = InputMode::Normal;
            }
            app.set_view(view);
        }
        Some(MouseTarget::ToggleXxx) => app.toggle_xxx(),
        Some(MouseTarget::Category(category)) => {
            app.download_selection = None;
            app.input_mode = InputMode::Normal;
            app.set_category(category);
        }
        Some(MouseTarget::Result(index)) => {
            app.download_selection = None;
            app.input_mode = InputMode::Normal;
            app.table_state.select(Some(index));
        }
        Some(MouseTarget::Download(id)) => {
            app.input_mode = InputMode::Downloads;
            app.download_selection = Some(id);
        }
        _ => {}
    }
}

fn focus_search(app: &mut App) {
    app.category = app::Category::All;
    app.input_mode = InputMode::Editing;
    app.input_end();
}

async fn handle_term(app: &mut App, event: Event) {
    if let Event::Mouse(mouse) = event {
        handle_mouse(app, mouse);
        return;
    }
    let Event::Key(key) = event else {
        return;
    };
    if key.kind != KeyEventKind::Press {
        return;
    }

    if let Some(picker) = &mut app.destination_picker {
        match key.code {
            KeyCode::Esc => app.destination_picker = None,
            KeyCode::Up | KeyCode::Char('k') => picker.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => picker.move_selection(1),
            KeyCode::Enter => {
                let index = picker.selected;
                app.confirm_destination(index);
            }
            _ => {}
        }
        return;
    }

    if app.show_help {
        match key.code {
            KeyCode::Char('?') | KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => {
                app.show_help = false
            }
            _ => {}
        }
        return;
    }
    if app.show_detail {
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => app.show_detail = false,
            KeyCode::Char('d') => {
                app.show_detail = false;
                app.download_selected();
            }
            KeyCode::Char('c') | KeyCode::Char('y') => app.copy_magnet(),
            _ => {}
        }
        return;
    }

    if key.code == KeyCode::F(2) {
        app.move_download_selection(0);
        return;
    }
    match app.input_mode {
        InputMode::Downloads => match key.code {
            KeyCode::Esc => {
                app.download_selection = None;
                app.input_mode = InputMode::Normal;
            }
            KeyCode::Down | KeyCode::Char('j') => app.move_download_selection(1),
            KeyCode::Up | KeyCode::Char('k') => app.move_download_selection(-1),
            KeyCode::Backspace | KeyCode::Delete => app.remove_selected_download().await,
            KeyCode::Char('x') => app.clean_completed_downloads().await,
            KeyCode::Char('d') => {
                app.status = "Press Esc or click a result, then press d to download".into();
            }
            KeyCode::Char('q') => app.should_quit = true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.should_quit = true
            }
            _ => {}
        },
        InputMode::Editing => match key.code {
            KeyCode::Esc => app.input_mode = InputMode::Normal,
            KeyCode::Enter => {
                app.input_mode = InputMode::Normal;
                app.view = View::Search;
                app.category = app::Category::All;
                app.fetch();
            }
            KeyCode::Backspace => app.input_backspace(),
            KeyCode::Delete => app.input_delete(),
            KeyCode::Left => app.input_left(),
            KeyCode::Right => app.input_right(),
            KeyCode::Home => app.input_home(),
            KeyCode::End => app.input_end(),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.should_quit = true;
            }
            KeyCode::Char(c) => app.input_insert(c),
            _ => {}
        },
        InputMode::Normal => match key.code {
            KeyCode::Char('q') => app.should_quit = true,
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.should_quit = true;
            }
            KeyCode::Char('/') | KeyCode::Char('i') => focus_search(app),
            KeyCode::Down | KeyCode::Char('j') => app.select_next(),
            KeyCode::Up | KeyCode::Char('k') => app.select_prev(),
            KeyCode::PageDown => app.select_page(10),
            KeyCode::PageUp => app.select_page(-10),
            KeyCode::Char('g') | KeyCode::Home => app.select_page(-(i32::MAX as isize)),
            KeyCode::Char('G') | KeyCode::End => app.select_page(i32::MAX as isize),
            KeyCode::Right | KeyCode::Tab | KeyCode::Char('l') => app.next_category(1),
            KeyCode::Left | KeyCode::BackTab | KeyCode::Char('h') => app.next_category(-1),
            KeyCode::Char('d') => app.download_selected(),
            KeyCode::Char('c') | KeyCode::Char('y') => app.copy_magnet(),
            KeyCode::Char('t') => app.toggle_view(),
            KeyCode::Char('x') => app.toggle_xxx(),
            KeyCode::Char('r') => app.fetch(),
            KeyCode::Enter => {
                if app.selected().is_some() {
                    app.show_detail = true;
                }
            }
            KeyCode::Char('?') => app.show_help = true,
            KeyCode::Esc => {}
            _ => {}
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn click(app: &mut App, column: u16, row: u16) {
        handle_mouse(
            app,
            MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column,
                row,
                modifiers: KeyModifiers::NONE,
            },
        );
    }

    #[tokio::test]
    async fn download_shortcut_opens_a_cancellable_destination_picker() {
        let root = tempfile::tempdir().unwrap();
        let engine = LibrqbitConfig {
            download_dir: Some(root.path().display().to_string()),
        };
        let config: DownloadsConfig =
            toml::from_str("[destinations]\nTV = 'tv'\nMovies = 'movies'").unwrap();
        let manager = DownloadManager::new(&engine, config).await.unwrap();
        let mut app = app::tests::test_app();
        app.manager = Some(manager.clone());
        app.apply_results(
            app.generation,
            View::Search,
            app::Category::All,
            Ok(vec![app::tests::torrent("1", "Example", "200")]),
        );
        app.input_mode = InputMode::Normal;

        handle_term(
            &mut app,
            Event::Key(event::KeyEvent::from(KeyCode::Char('d'))),
        )
        .await;
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        let view = terminal.backend().to_string();
        assert!(view.contains("Download to"));
        assert!(view.contains("› Completed"));
        assert!(view.contains("Movies"));
        assert!(view.contains("TV"));
        assert!(app.downloads.is_empty());

        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::Down))).await;
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        assert!(terminal.backend().to_string().contains("› Movies"));
        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::Esc))).await;
        assert!(app.destination_picker.is_none());
        assert!(app.downloads.is_empty());
        assert!(manager.resumable().unwrap().is_empty());
        manager.shutdown().await;
    }

    #[tokio::test]
    async fn rendered_tabs_handle_clicks_and_ignore_clicks_behind_popups() {
        let mut app = app::tests::test_app();
        for width in [44, 80] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            let row = |y| {
                (0..width)
                    .map(|x| terminal.backend().buffer()[(x, y)].symbol())
                    .collect::<String>()
            };
            assert!(row(0).contains("Search"));
            assert!(row(1).contains("Search") && row(1).contains("Trending"));
            assert!(row(3).contains("Categories"));
            assert!(row(4).contains("XXX: OFF"));
            click(&mut app, 4, 1);
            assert!(app.input_mode == InputMode::Editing);
            click(&mut app, width - 8, 1);
            assert_eq!(app.view, View::Trending);

            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            let generation = app.generation;
            click(&mut app, 10, 4);
            assert_eq!(app.generation, generation);
            click(&mut app, width - 5, 4);
            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            assert!(terminal.backend().to_string().contains("XXX: ON"));
            handle_term(
                &mut app,
                Event::Key(event::KeyEvent::from(KeyCode::Char('x'))),
            )
            .await;
            assert!(!app.show_xxx);
            click(&mut app, width - 18, 1);
            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            click(&mut app, 10, 4);
            assert_eq!(app.category, app::Category::Audio);

            app.show_help = true;
            click(&mut app, width - 8, 1);
            assert_eq!(app.view, View::Search);
            app.show_help = false;
            app.category = app::Category::All;
        }
    }

    #[tokio::test]
    async fn scrolling_results_from_search_editing_enables_the_download_shortcut() {
        let mut app = app::tests::test_app();
        app.apply_results(
            app.generation,
            View::Search,
            app::Category::All,
            Ok(vec![app::tests::torrent("1", "Example", "200")]),
        );
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        assert!(app.input_mode == InputMode::Editing);

        handle_mouse(
            &mut app,
            MouseEvent {
                kind: MouseEventKind::ScrollDown,
                column: 10,
                row: 9,
                modifiers: KeyModifiers::NONE,
            },
        );
        handle_term(
            &mut app,
            Event::Key(event::KeyEvent::from(KeyCode::Char('d'))),
        )
        .await;
        assert!(app.query.is_empty());
        assert!(app.status.contains("Torrent session unavailable"));
    }

    #[tokio::test]
    async fn backspace_edits_search_or_requests_removal_based_on_focus() {
        let mut app = app::tests::test_app();
        app.input_insert('a');
        let backspace = Event::Key(event::KeyEvent::from(KeyCode::Backspace));
        handle_term(&mut app, backspace.clone()).await;
        assert!(app.query.is_empty());

        app.on_progress("1".into(), "Example".into(), 20, 100, 1.0, false);
        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::F(2)))).await;
        handle_term(&mut app, backspace).await;
        assert_eq!(app.status, "Only completed downloads can be removed");
        assert!(app.downloads.contains_key("1"));
        handle_term(
            &mut app,
            Event::Key(event::KeyEvent::from(KeyCode::Char('x'))),
        )
        .await;
        assert_eq!(app.status, "No completed downloads to clean");
        assert!(app.downloads.contains_key("1"));
    }

    #[tokio::test]
    async fn escape_leaves_an_empty_downloads_pane() {
        let mut app = app::tests::test_app();
        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::F(2)))).await;
        assert!(app.input_mode == InputMode::Downloads);
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        assert!(view.contains("No downloads"));
        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::Esc))).await;
        assert!(app.input_mode == InputMode::Normal);
    }

    #[tokio::test]
    async fn download_rows_show_transfer_counters_only_during_transfer() {
        let mut app = app::tests::test_app();
        app.on_progress("1".into(), "Finished item".into(), 0, 0, 0.0, false);
        app.downloads.get_mut("1").unwrap().status = crate::downloads::CHECKING_COMPLETED;
        app.on_progress("2".into(), "New item".into(), 20, 100, 1.0, false);
        app.on_progress("1".into(), "Finished item".into(), 50, 100, 0.0, false);

        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 24)).unwrap();
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        let view: String = terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        let checked = view.find("Checking completed · 50.0%").unwrap();
        let transferring = view.find("Downloading").unwrap();
        for header in ["Name", "Received", "Total", "Speed", "Status"] {
            assert!(view.find(header).is_some_and(|index| index < transferring));
        }
        assert!(transferring < checked);
        for (area, target) in &app.mouse_targets {
            if let MouseTarget::Download(id) = target {
                let buffer = terminal.backend().buffer();
                let row: String = (area.x..area.right())
                    .map(|x| buffer[(x, area.y)].symbol())
                    .collect();
                if id == "1" {
                    assert!(row.contains("Finished item"));
                    assert!(!row.contains("B/s"));
                    assert!(row.contains("100B"));
                    assert!(!row.contains("50B"));
                    assert_eq!(row.matches('—').count(), 2);
                } else {
                    assert!(row.contains("New item"));
                    assert!(row.contains("20B") && row.contains("100B") && row.contains("1B/s"));
                }
            }
        }
    }

    #[tokio::test]
    async fn download_rows_use_available_width_and_distinguish_states_by_color() {
        let mut app = app::tests::test_app();
        let name = "A particularly long torrent name with several extra words that should fit";
        app.on_progress("1".into(), name.into(), 20, 100, 1.0, false);
        app.on_progress("2".into(), "Completed item".into(), 100, 100, 0.0, true);
        app.on_progress("3".into(), "Verifying item".into(), 50, 100, 0.0, false);
        app.downloads.get_mut("3").unwrap().status = crate::downloads::VERIFYING;
        app.on_progress(
            "4".into(),
            "Second transfer".into(),
            1600,
            3000,
            800.0,
            false,
        );

        for width in [80, 160] {
            let mut terminal =
                ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 24)).unwrap();
            terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
            let buffer = terminal.backend().buffer();
            let mut rows = std::collections::HashMap::new();
            for (area, target) in &app.mouse_targets {
                if let MouseTarget::Download(id) = target {
                    let label: String = (area.x..area.right())
                        .map(|x| buffer[(x, area.y)].symbol())
                        .collect();
                    let status_x = area.right() - ((area.width / 3).clamp(12, 28));
                    rows.insert(id.as_str(), (label, buffer[(status_x, area.y)].fg));
                }
            }
            let (label, downloading) = &rows["1"];
            assert!(label.contains("20B") && label.contains("100B") && label.contains("1B/s"));
            let status = |text: &str| {
                text.find("Downloading")
                    .map(|index| text[..index].chars().count())
            };
            assert_eq!(status(label), status(&rows["4"].0));
            assert!(status(label).is_some());
            if width == 80 {
                assert!(label.contains('…'));
            } else {
                assert!(label.contains(name));
            }
            assert!(rows["2"].0.contains("✓ Completed item"));
            assert!(rows["2"].0.trim_end().ends_with("Complete"));
            assert!(rows["3"].0.contains("Verifying · 50.0%"));
            assert_ne!(*downloading, rows["2"].1);
            assert_ne!(*downloading, rows["3"].1);
            assert_ne!(rows["2"].1, rows["3"].1);
        }
    }

    #[tokio::test]
    async fn downloads_can_be_scrolled_and_selected() {
        let mut app = app::tests::test_app();
        for index in 0..8 {
            app.on_progress(
                index.to_string(),
                format!("Item {index}"),
                100,
                100,
                0.0,
                true,
            );
        }
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(80, 24)).unwrap();
        handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::F(2)))).await;
        for _ in 0..7 {
            handle_term(&mut app, Event::Key(event::KeyEvent::from(KeyCode::Down))).await;
        }
        terminal.draw(|frame| ui::render(frame, &mut app)).unwrap();
        assert_eq!(app.download_selection.as_deref(), Some("0"));
        assert_eq!(app.download_offset, 2);
        let (area, _) = app
            .mouse_targets
            .iter()
            .find(|(_, target)| *target == MouseTarget::Download("2".into()))
            .unwrap();
        let area = *area;
        click(&mut app, area.x, area.y);
        assert_eq!(app.download_selection.as_deref(), Some("2"));
    }
}
