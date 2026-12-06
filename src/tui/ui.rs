use chrono::DateTime;
use human_repr::HumanCount;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Cell, Clear, HighlightSpacing, Paragraph, Row, Table, TableState,
    Wrap,
};

use super::app::{App, Category, InputMode, View, category_label};
use crate::downloads::{CHECKING_COMPLETED, SPOT_CHECKING, VERIFYING};

// Dark-canvas palette: teal primary, cyan secondary, purple accent, green
// highlight, orange link, sky blue, red error, light-gray muted. Borders keep
// the light ship-hull brown.
const PRIMARY: Color = Color::Rgb(0, 232, 198);
const SECONDARY: Color = Color::Rgb(0, 198, 232);
const ACCENT: Color = Color::Rgb(130, 100, 255);
const HIGHLIGHT: Color = Color::Rgb(100, 232, 130);
const LINK: Color = Color::Rgb(255, 160, 100);
const SKY: Color = Color::Rgb(0, 210, 255);
const ERROR: Color = Color::Rgb(255, 100, 100);
const MUTED: Color = Color::Rgb(200, 210, 220);
const TEXT: Color = Color::Rgb(0xEC, 0xEC, 0xEC);
const BROWN: Color = Color::Rgb(0xCB, 0xA1, 0x72);
const SEL_BG: Color = Color::Rgb(0x24, 0x2C, 0x36);
const VERIFY_COLOR: Color = Color::Rgb(255, 213, 102);
const METADATA_COLOR: Color = Color::Rgb(191, 166, 255);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MouseTarget {
    Search,
    View(View),
    Category(Category),
    ToggleXxx,
    Results,
    Result(usize),
    Downloads,
    Download(String),
    Destination(usize),
}

fn tab_target(
    app: &mut App,
    inner: Rect,
    spans: &[Span<'_>],
    label: &Span<'_>,
    target: MouseTarget,
) {
    let offset = spans.iter().map(Span::width).sum::<usize>() as u16;
    let width = (label.width() as u16).min(inner.width.saturating_sub(offset));
    if width > 0 && inner.height > 0 {
        app.mouse_targets
            .push((Rect::new(inner.x + offset, inner.y, width, 1), target));
    }
}

pub fn render(frame: &mut Frame, app: &mut App) {
    app.mouse_targets.clear();
    let show_downloads = !app.downloads.is_empty() || app.input_mode == InputMode::Downloads;
    let dl_height = if show_downloads {
        (app.downloads.len().clamp(1, 6) as u16) + if app.downloads.is_empty() { 2 } else { 3 }
    } else {
        0
    };

    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Length(3),
            Constraint::Min(5),
            Constraint::Length(dl_height),
            Constraint::Length(2),
        ])
        .split(frame.area());

    let tabs_width = (View::ORDER
        .iter()
        .map(|view| view.title().len() + 2)
        .sum::<usize>()
        + 2 * (View::ORDER.len() - 1)
        + 2) as u16;
    let [search, views] =
        Layout::horizontal([Constraint::Min(0), Constraint::Length(tabs_width)]).areas(chunks[0]);
    app.mouse_targets.push((search, MouseTarget::Search));
    render_header(frame, app, search);
    render_view_tabs(frame, app, views);
    render_tabs(frame, app, chunks[1]);
    render_results(frame, app, chunks[2]);
    if show_downloads {
        render_downloads(frame, app, chunks[3]);
    }
    render_footer(frame, app, chunks[4]);

    if app.destination_picker.is_some() {
        render_destination_picker(frame, app);
    }
    if app.show_detail {
        render_detail(frame, app);
    }
    if app.show_help {
        render_help(frame);
    }
}

fn render_destination_picker(frame: &mut Frame, app: &mut App) {
    let Some(picker) = &app.destination_picker else {
        return;
    };
    let screen = frame.area();
    let width = screen.width.saturating_sub(2).min(80);
    let height = (picker.folders.len().min(usize::from(screen.height)) as u16)
        .saturating_add(2)
        .min(screen.height);
    let area = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    let block = Block::bordered()
        .border_type(BorderType::Double)
        .border_style(Style::default().fg(BROWN))
        .title(" Download to ")
        .title_bottom(" ↑/↓ Select · Enter Confirm · Esc Cancel ");
    let inner = block.inner(area);
    frame.render_widget(Clear, area);
    frame.render_widget(block, area);
    let rows = usize::from(inner.height);
    let offset = (picker.selected + 1).saturating_sub(rows);
    for (row, (name, path)) in picker.folders.iter().enumerate().skip(offset).take(rows) {
        let area = Rect::new(inner.x, inner.y + (row - offset) as u16, inner.width, 1);
        let (marker, style) = if row == picker.selected {
            ("›", Style::default().fg(PRIMARY).bg(SEL_BG).bold())
        } else {
            (" ", Style::default().fg(TEXT))
        };
        let label = format!("{marker} {name}  {}", path.display());
        frame.render_widget(
            Paragraph::new(truncate_to_width(&label, inner.width.into())).style(style),
            area,
        );
        app.mouse_targets
            .push((area, MouseTarget::Destination(row)));
    }
}

fn render_header(frame: &mut Frame, app: &App, area: Rect) {
    let editing = app.input_mode == InputMode::Editing;
    let border = if editing { ACCENT } else { MUTED };
    let title = if app.category == Category::All {
        " Search "
    } else {
        " Filter (switch to All to search) "
    };
    let query_line = if app.query.is_empty() && !editing {
        Span::styled(
            "type to search torrents…",
            Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
        )
    } else {
        Span::styled(app.query.clone(), Style::default().fg(SKY).bold())
    };
    let search = Paragraph::new(Line::from(vec![
        Span::styled("🔍 ", Style::default().fg(PRIMARY)),
        query_line,
    ]))
    .block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Rounded)
            .border_style(Style::default().fg(border))
            .title(Span::styled(title, Style::default().fg(border).bold())),
    );
    frame.render_widget(search, area);

    if editing && area.width > 2 && area.height > 2 {
        let x = area.x + 4 + app.cursor as u16;
        let y = area.y + 1;
        frame.set_cursor_position((x.min(area.x + area.width.saturating_sub(2)), y));
    }
}

fn render_view_tabs(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BROWN))
        .title(Span::styled(" View ", Style::default().fg(SKY).bold()));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let mut spans: Vec<Span> = Vec::new();
    for (index, view) in View::ORDER.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled("  ", Style::default().fg(MUTED)));
        }
        let selected = *view == app.view;
        let style = if selected {
            Style::default()
                .fg(Color::Black)
                .bg(SKY)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(TEXT)
        };
        let label = Span::styled(format!(" {} ", view.title()), style);
        tab_target(app, inner, &spans, &label, MouseTarget::View(*view));
        spans.push(label);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), inner);
}

fn render_tabs(frame: &mut Frame, app: &mut App, area: Rect) {
    let categories_apply = app.view == View::Search;
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(MUTED))
        .title(Span::styled(
            " Categories ",
            Style::default().fg(PRIMARY).bold(),
        ));
    let inner = block.inner(area);
    frame.render_widget(block, area);

    let toggle = Span::styled(
        if app.show_xxx {
            " XXX: ON "
        } else {
            " XXX: OFF "
        },
        Style::default().fg(SKY).bold(),
    );
    let toggle_width = 10.min(inner.width);
    let tabs_area = Rect {
        width: inner.width - toggle_width,
        ..inner
    };
    let toggle_area = Rect {
        x: tabs_area.right(),
        width: toggle_width,
        ..inner
    };
    tab_target(app, toggle_area, &[], &toggle, MouseTarget::ToggleXxx);
    frame.render_widget(Paragraph::new(toggle).right_aligned(), toggle_area);

    let mut spans = Vec::new();
    for cat in Category::ORDER {
        if !app.show_xxx && cat == Category::Porn {
            continue;
        }
        if !spans.is_empty() {
            spans.push(Span::styled("  ", Style::default().fg(MUTED)));
        }
        let selected = categories_apply && cat == app.category;
        let style = if selected {
            Style::default()
                .fg(Color::Black)
                .bg(PRIMARY)
                .add_modifier(Modifier::BOLD)
        } else if categories_apply {
            Style::default().fg(TEXT)
        } else {
            Style::default().fg(MUTED)
        };
        let label = Span::styled(format!(" {} ", cat.title()), style);
        if categories_apply {
            tab_target(app, tabs_area, &spans, &label, MouseTarget::Category(cat));
        }
        spans.push(label);
    }
    frame.render_widget(Paragraph::new(Line::from(spans)), tabs_area);
}

fn render_results(frame: &mut Frame, app: &mut App, area: Rect) {
    let title = if app.loading {
        Span::styled(" ⟳ loading… ", Style::default().fg(LINK).bold())
    } else {
        let label = match app.view {
            View::Trending => "Trending",
            View::Search => "Results",
        };
        Span::styled(
            format!(" {label} ({}) ", app.results.len()),
            Style::default().fg(SKY).bold(),
        )
    };
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BROWN))
        .title(title);

    if app.results.is_empty() {
        let msg = if app.loading {
            "Fetching torrents…"
        } else if app.view == View::Trending {
            "No popular torrents in the last 48 hours."
        } else {
            "No torrents to show.\n\nPress  /  to search, or  ← →  to browse a category."
        };
        let paragraph = Paragraph::new(msg)
            .style(Style::default().fg(MUTED))
            .alignment(Alignment::Center)
            .block(block)
            .wrap(Wrap { trim: true });
        frame.render_widget(paragraph, area);
        return;
    }

    let header = Row::new(vec![
        Cell::from(""),
        Cell::from("Category"),
        Cell::from("Name"),
        Cell::from("Size"),
        Cell::from("Uploaded"),
        Cell::from("SE"),
        Cell::from("LE"),
        Cell::from("Uploader"),
    ])
    .style(Style::default().fg(ACCENT).add_modifier(Modifier::BOLD))
    .bottom_margin(1);

    let rows = app.results.iter().map(|torrent| {
        let (icon, label) = category_label(torrent.category.as_deref().unwrap_or(""));
        let download = app.downloads.get(&torrent.id);
        let marker = match download {
            Some(item) if item.error.is_some() => Span::styled("✗", Style::default().fg(ERROR)),
            Some(item) if item.done => Span::styled("✓", Style::default().fg(HIGHLIGHT)),
            Some(_) => Span::styled(
                "▼",
                Style::default().fg(PRIMARY).add_modifier(Modifier::BOLD),
            ),
            None => Span::raw(" "),
        };
        Row::new(vec![
            Cell::from(Line::from(marker)),
            Cell::from(format!("{icon} {label}")).style(Style::default().fg(MUTED)),
            Cell::from(torrent.name.clone()).style(Style::default().fg(SKY)),
            Cell::from(human_bytes(torrent.size_bytes)).style(Style::default().fg(SECONDARY)),
            Cell::from(human_date(torrent.added)).style(Style::default().fg(MUTED)),
            Cell::from(torrent.seeders.to_string()).style(Style::default().fg(HIGHLIGHT)),
            Cell::from(torrent.leechers.to_string()).style(Style::default().fg(ERROR)),
            Cell::from(torrent.uploaded_by.clone().unwrap_or_else(|| "—".into()))
                .style(Style::default().fg(ACCENT)),
        ])
    });

    let widths = [
        Constraint::Length(1),
        Constraint::Length(10),
        Constraint::Min(20),
        Constraint::Length(10),
        Constraint::Length(10),
        Constraint::Length(6),
        Constraint::Length(6),
        Constraint::Length(14),
    ];

    let inner = block.inner(area);
    let table = Table::new(rows, widths)
        .header(header)
        .block(block)
        .row_highlight_style(
            Style::default()
                .bg(SEL_BG)
                .fg(Color::White)
                .add_modifier(Modifier::BOLD),
        )
        .highlight_symbol(Span::styled("▶ ", Style::default().fg(PRIMARY)))
        .column_spacing(1);

    frame.render_stateful_widget(table, area, &mut app.table_state);
    app.mouse_targets.push((area, MouseTarget::Results));
    let offset = app.table_state.offset();
    for row in 0..inner.height.saturating_sub(2) {
        let index = offset + row as usize;
        if index >= app.results.len() {
            break;
        }
        app.mouse_targets.push((
            Rect::new(inner.x, inner.y + 2 + row, inner.width, 1),
            MouseTarget::Result(index),
        ));
    }
}

fn render_downloads(frame: &mut Frame, app: &mut App, area: Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::default().fg(BROWN))
        .title(Span::styled(
            format!(
                " Downloads [F2] · {} active · {} complete → {} ",
                app.active_downloads(),
                app.completed_downloads(),
                app.output_dir.display()
            ),
            Style::default().fg(PRIMARY).bold(),
        ));
    let inner = block.inner(area);
    if app.downloads.is_empty() {
        frame.render_widget(block, area);
        frame.render_widget(Paragraph::new(" No downloads").fg(MUTED), inner);
        return;
    }

    let order = app.download_order();
    let selected = order
        .iter()
        .position(|id| Some(*id) == app.download_selection.as_deref());
    let mut state = TableState::default()
        .with_offset(selected.map_or(0, |_| app.download_offset))
        .with_selected(selected);
    let number_width = (inner.width / 9).clamp(4, 9);
    let speed_width = number_width + 2;
    let status_width = (inner.width / 3).clamp(12, 28);
    // The table reserves two cells for its selection symbol and five for gaps.
    let name_width = inner
        .width
        .saturating_sub(8 + 2 * number_width + speed_width + status_width);
    let rows = order.iter().map(|&id| {
        let download = &app.downloads[id];
        let downloading =
            !download.done && download.error.is_none() && download.status == "Downloading";
        let (marker, status, color) = if let Some(error) = &download.error {
            ("✗", format!("Failed · {error}"), ERROR)
        } else if download.done {
            ("✓", "Complete".into(), HIGHLIGHT)
        } else {
            match download.status {
                "Downloading" => ("▼", "Downloading".into(), SKY),
                VERIFYING | CHECKING_COMPLETED | SPOT_CHECKING => {
                    let label = match download.status {
                        CHECKING_COMPLETED => "Checking completed",
                        SPOT_CHECKING => "Spot-checking",
                        _ => "Verifying",
                    };
                    let status = if download.total > 0 {
                        let percent =
                            (download.downloaded as f64 / download.total as f64 * 100.0).min(100.0);
                        format!("{label} · {percent:.1}%")
                    } else {
                        label.into()
                    };
                    ("", status, VERIFY_COLOR)
                }
                "Resolving metadata" => ("", download.status.into(), METADATA_COLOR),
                "Finalizing" | "Running completion hook" => ("", download.status.into(), LINK),
                "Queued to check completed files" => {
                    ("", "Queued to check completed".into(), MUTED)
                }
                _ => ("", download.status.into(), MUTED),
            }
        };
        let received = if downloading || download.done {
            human_bytes(download.downloaded)
        } else {
            "—".into()
        };
        let total = if download.total > 0 {
            human_bytes(download.total)
        } else {
            "—".into()
        };
        let speed = if downloading {
            format!("{}/s", human_bytes(download.speed as u64))
        } else {
            "—".into()
        };
        let number = |value, color| Cell::from(Line::from(value).right_aligned()).fg(color);
        Row::new([
            Cell::from(marker).fg(color),
            Cell::from(truncate_to_width(&download.name, name_width.into())).fg(SKY),
            number(received, SECONDARY),
            number(total, SECONDARY),
            number(speed, HIGHLIGHT),
            Cell::from(truncate_to_width(&status, status_width.into())).fg(color),
        ])
    });
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(number_width),
            Constraint::Length(number_width),
            Constraint::Length(speed_width),
            Constraint::Length(status_width),
        ],
    )
    .header(
        Row::new([
            Cell::from(""),
            Cell::from("Name"),
            Cell::from(Line::from("Received").right_aligned()),
            Cell::from(Line::from("Total").right_aligned()),
            Cell::from(Line::from("Speed").right_aligned()),
            Cell::from("Status"),
        ])
        .fg(ACCENT)
        .bold(),
    )
    .block(block)
    .row_highlight_style(Style::default().bg(SEL_BG).fg(Color::White).bold())
    .highlight_symbol(Span::styled("▶ ", Style::default().fg(PRIMARY)))
    .highlight_spacing(HighlightSpacing::Always)
    .column_spacing(1);

    frame.render_stateful_widget(table, area, &mut state);
    let offset = state.offset();
    let visible = order
        .iter()
        .skip(offset)
        .take(inner.height.saturating_sub(1).into())
        .enumerate()
        .map(|(index, &id)| {
            (
                Rect::new(inner.x, inner.y + 1 + index as u16, inner.width, 1),
                MouseTarget::Download(id.to_owned()),
            )
        })
        .collect::<Vec<_>>();
    app.download_offset = offset;
    app.mouse_targets.push((area, MouseTarget::Downloads));
    app.mouse_targets.extend(visible);
}

fn render_footer(frame: &mut Frame, app: &App, area: Rect) {
    let hint = |key: &'static str, description: &'static str| -> Vec<Span<'static>> {
        vec![
            Span::styled(
                format!(" {key} "),
                Style::default().fg(Color::Black).bg(PRIMARY).bold(),
            ),
            Span::styled(format!(" {description}  "), Style::default().fg(MUTED)),
        ]
    };

    let mut spans: Vec<Span> = Vec::new();
    if app.input_mode == InputMode::Editing {
        spans.extend(hint("Enter", "search"));
        spans.extend(hint("Esc", "cancel"));
        spans.extend(hint("⌫", "delete"));
    } else if app.input_mode == InputMode::Downloads {
        if !app.downloads.is_empty() {
            spans.extend(hint("↑↓/jk", "move"));
            spans.extend(hint("⌫/Del", "remove"));
            spans.extend(hint("x", "clean completed"));
        }
        spans.extend(hint("Esc", "back"));
    } else {
        spans.extend(hint("↑↓/jk", "move"));
        spans.extend(hint("←→", "category"));
        spans.extend(hint("x", "XXX"));
        spans.extend(hint(
            "t",
            if app.view == View::Trending {
                "search"
            } else {
                "trending"
            },
        ));
        spans.extend(hint("/", "search"));
        spans.extend(hint("d", "download to…"));
        spans.extend(hint("c", "copy magnet"));
        spans.extend(hint("Enter", "details"));
        if !app.downloads.is_empty() {
            spans.extend(hint("F2", "downloads"));
        }
        spans.extend(hint("?", "help"));
        spans.extend(hint("q", "quit"));
    }
    let rows = Layout::vertical([Constraint::Length(1), Constraint::Length(1)]).split(area);
    frame.render_widget(Paragraph::new(Line::from(spans)), rows[0]);

    let status_line = Line::from(vec![Span::styled(
        match &app.download_startup_status {
            Some(download_status) => format!("{download_status}  ·  {}", app.status),
            None => app.status.clone(),
        },
        Style::default().fg(ACCENT),
    )])
    .alignment(Alignment::Left);
    frame.render_widget(Paragraph::new(status_line), rows[1]);
}

fn render_detail(frame: &mut Frame, app: &App) {
    let Some(torrent) = app.selected() else {
        return;
    };
    let area = centered_rect(72, 70, frame.area());
    frame.render_widget(Clear, area);

    let (icon, label) = category_label(torrent.category.as_deref().unwrap_or(""));
    let magnet = torrent.resolved_magnet();

    let field = |key: &str, value: String, color: Color| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!("  {key:<11}"), Style::default().fg(ACCENT).bold()),
            Span::styled(value, Style::default().fg(color)),
        ])
    };

    let mut lines = vec![
        Line::from(Span::styled(
            format!("  {}", torrent.name),
            Style::default().fg(SKY).add_modifier(Modifier::BOLD),
        )),
        Line::from(""),
        field(
            "Category",
            format!(
                "{icon} {label} ({})",
                torrent.category.as_deref().unwrap_or("—")
            ),
            TEXT,
        ),
        field("Size", human_bytes(torrent.size_bytes), SECONDARY),
        field("Seeders", torrent.seeders.to_string(), HIGHLIGHT),
        field("Leechers", torrent.leechers.to_string(), ERROR),
        field("Uploaded", human_date(torrent.added), MUTED),
        field(
            "Uploader",
            torrent.uploaded_by.clone().unwrap_or_else(|| "—".into()),
            ACCENT,
        ),
        field("Info hash", torrent.info_hash.clone(), MUTED),
        Line::from(""),
        Line::from(Span::styled("  Magnet", Style::default().fg(ACCENT).bold())),
        Line::from(Span::styled(
            format!(
                "  {}",
                truncate(&magnet, area.width.saturating_sub(4) as usize)
            ),
            Style::default().fg(LINK),
        )),
    ];

    if let Some(description) = torrent
        .description
        .as_ref()
        .filter(|value| !value.trim().is_empty())
    {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(
            "  Description",
            Style::default().fg(ACCENT).bold(),
        )));
        for line in description.lines().take(6) {
            lines.push(Line::from(Span::styled(
                format!("  {line}"),
                Style::default().fg(Color::Gray),
            )));
        }
    }

    lines.push(Line::from(""));
    lines.push(Line::from(vec![
        Span::styled("  d ", Style::default().fg(Color::Black).bg(PRIMARY).bold()),
        Span::styled(" download to…   ", Style::default().fg(MUTED)),
        Span::styled(" c ", Style::default().fg(Color::Black).bg(LINK).bold()),
        Span::styled(" copy magnet   ", Style::default().fg(MUTED)),
        Span::styled(" Esc ", Style::default().fg(Color::Black).bg(SKY).bold()),
        Span::styled(" close", Style::default().fg(MUTED)),
    ]));

    let popup = Paragraph::new(Text::from(lines))
        .wrap(Wrap { trim: false })
        .block(
            Block::default()
                .borders(Borders::ALL)
                .border_type(BorderType::Double)
                .border_style(Style::default().fg(BROWN))
                .title(Span::styled(
                    " Torrent details ",
                    Style::default().fg(SKY).bold(),
                )),
        );
    frame.render_widget(popup, area);
}

fn render_help(frame: &mut Frame) {
    let area = centered_rect(74, 80, frame.area());
    frame.render_widget(Clear, area);

    let key = |binding: &'static str, description: &'static str| -> Line<'static> {
        Line::from(vec![
            Span::styled(format!("   {binding:<12}"), Style::default().fg(SKY).bold()),
            Span::styled(description, Style::default().fg(TEXT)),
        ])
    };

    let lines = vec![
        Line::from(""),
        key("/  or  i", "focus the search box"),
        key("Enter", "run search / open details"),
        key("Esc", "leave search / close popup"),
        key("↑ ↓  j k", "move selection"),
        key("PgUp PgDn", "jump by a page"),
        key("g  G", "jump to top / bottom"),
        key("t", "switch Search / Trending"),
        key("← →", "previous / next category"),
        key("x", "toggle XXX on Search and Trending"),
        key("d", "choose a download folder for the selected torrent"),
        key("F2", "focus downloads"),
        key("⌫ / Delete", "remove a completed download (keep files)"),
        key(
            "x",
            "clean completed while Downloads is focused (keep files)",
        ),
        key("c  or  y", "copy magnet link to clipboard"),
        key("r", "refresh current view"),
        key("?", "toggle this help"),
        key("q", "quit"),
        Line::from(""),
        Line::from(Span::styled(
            "   Choose Completed to use the default folder.",
            Style::default().fg(MUTED).add_modifier(Modifier::ITALIC),
        )),
    ];

    let popup = Paragraph::new(Text::from(lines)).block(
        Block::default()
            .borders(Borders::ALL)
            .border_type(BorderType::Double)
            .border_style(Style::default().fg(BROWN))
            .title(Span::styled(
                " ☠ Keybindings ",
                Style::default().fg(SKY).bold(),
            )),
    );
    frame.render_widget(popup, area);
}

fn centered_rect(percent_x: u16, percent_y: u16, area: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(area);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn human_bytes(bytes: u64) -> String {
    bytes.human_count_bytes().to_string()
}

fn human_date(added: Option<u64>) -> String {
    added
        .and_then(|timestamp| DateTime::from_timestamp(timestamp as i64, 0))
        .map(|date| date.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "—".into())
}

fn truncate(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        value.to_string()
    } else {
        let cut: String = value.chars().take(max.saturating_sub(1)).collect();
        format!("{cut}…")
    }
}

fn truncate_to_width(value: &str, width: usize) -> String {
    let span = Span::raw(value);
    if span.width() <= width {
        return value.into();
    }
    if width == 0 {
        return String::new();
    }

    let mut remaining = width - 1;
    let mut truncated = String::new();
    for grapheme in span.styled_graphemes(Style::default()) {
        let width = Span::raw(grapheme.symbol).width();
        if width > remaining {
            break;
        }
        truncated.push_str(grapheme.symbol);
        remaining -= width;
    }
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_formats_si_units() {
        assert_eq!(human_bytes(1024), "1kB");
        assert_eq!(human_bytes(0), "0B");
        assert_eq!(human_bytes(2_500_000), "2.5MB");
    }

    #[test]
    fn human_date_formats_unix_timestamp() {
        assert_eq!(human_date(Some(1_613_347_200)), "2021-02-15");
        assert_eq!(human_date(None), "—");
    }

    #[test]
    fn truncate_respects_char_boundaries() {
        assert_eq!(truncate("hello", 10), "hello");
        assert_eq!(truncate("hello world", 5), "hell…");
        assert_eq!(truncate("héllö", 10), "héllö");
    }

    #[test]
    fn download_names_fit_terminal_cells_without_splitting_graphemes() {
        assert_eq!(truncate_to_width("映画の名前", 5), "映画…");
        assert_eq!(truncate_to_width("e\u{301}cole", 3), "e\u{301}c…");
        assert_eq!(truncate_to_width("映画", 0), "");
    }
}
