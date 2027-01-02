//! Ratatui rendering for the single-screen dashboard and floating overlays.

use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{Block, BorderType, Borders, Clear, List, ListItem, Paragraph, Wrap};
use unicode_width::UnicodeWidthStr;

use crate::api::DelayOutcome;
use crate::config::APP_VERSION;
use crate::tui::app::{
    App, ConfirmAction, HitAction, HitArea, Modal, SITE_TESTS, SubFormMode, ToastLevel,
};
use crate::tui::input::TextInput;

mod home;
mod modals;
mod nodes;
mod subscriptions;

pub const MIN_WIDTH: u16 = 64;
pub const MIN_HEIGHT: u16 = 16;

// 16-colour-safe palette so the UI works on basic headless terminals too.
const ACCENT: Color = Color::Cyan;
const OK: Color = Color::Green;
const WARN: Color = Color::Yellow;
const ERR: Color = Color::Red;
const MUTED: Color = Color::Gray;

fn accent() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}
fn ok_style() -> Style {
    Style::new().fg(OK).add_modifier(Modifier::BOLD)
}
fn warn_style() -> Style {
    Style::new().fg(WARN).add_modifier(Modifier::BOLD)
}
fn err_style() -> Style {
    Style::new().fg(ERR).add_modifier(Modifier::BOLD)
}
fn muted() -> Style {
    Style::new().fg(MUTED)
}
fn label() -> Style {
    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
}
fn highlight() -> Style {
    Style::new()
        .bg(Color::DarkGray)
        .fg(Color::White)
        .add_modifier(Modifier::BOLD)
}
fn panel(title: impl Into<String>) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(Span::styled(format!(" {} ", title.into()), label()))
}

fn pad_x(area: Rect, x: u16) -> Rect {
    let px = x.min(area.width / 2);
    Rect {
        x: area.x + px,
        y: area.y,
        width: area.width.saturating_sub(px * 2),
        height: area.height,
    }
}

fn clip_rect(rect: Rect, area: Rect) -> Rect {
    let x1 = rect.x.max(area.x);
    let y1 = rect.y.max(area.y);
    let x2 = rect
        .x
        .saturating_add(rect.width)
        .min(area.x.saturating_add(area.width));
    let y2 = rect
        .y
        .saturating_add(rect.height)
        .min(area.y.saturating_add(area.height));
    if x2 <= x1 || y2 <= y1 {
        Rect::new(0, 0, 0, 0)
    } else {
        Rect::new(x1, y1, x2 - x1, y2 - y1)
    }
}

fn add_hit(app: &mut App, area: Rect, rect: Rect, action: HitAction) {
    let clipped = clip_rect(rect, area);
    if clipped.width > 0 && clipped.height > 0 {
        app.hit_areas.push(HitArea {
            rect: clipped,
            action,
        });
    }
}

/// Inner rectangle of a panel with a one-cell border.
fn inner_rect(area: Rect) -> Rect {
    Rect {
        x: area.x.saturating_add(1),
        y: area.y.saturating_add(1),
        width: area.width.saturating_sub(2),
        height: area.height.saturating_sub(2),
    }
}

/// Register clickable regions for visible rows of a borderless list area.
fn register_row_hits(
    app: &mut App,
    rows: Rect,
    offset: usize,
    total: usize,
    make_action: impl Fn(usize) -> HitAction,
) {
    if rows.width == 0 || rows.height == 0 {
        return;
    }
    for index in offset..total {
        let row = (index - offset) as u16;
        if row >= rows.height {
            break;
        }
        add_hit(
            app,
            rows,
            Rect::new(rows.x, rows.y + row, rows.width, 1),
            make_action(index),
        );
    }
}

/// Register one-row clickable regions for visible list rows inside a bordered panel.
fn register_list_hits(
    app: &mut App,
    area: Rect,
    offset: usize,
    total: usize,
    make_action: impl Fn(usize) -> HitAction,
) {
    let inner = inner_rect(area);
    register_row_hits(app, inner, offset, total, make_action);
}

/// Build a single row of clickable `[ label ]` buttons and register hit areas.
fn toolbar_line(
    app: &mut App,
    area: Rect,
    x: u16,
    y: u16,
    buttons: &[(&str, HitAction)],
) -> Line<'static> {
    let mut spans: Vec<Span<'static>> = vec![Span::raw(" ")];
    let mut cx = x.saturating_add(1);
    for (index, (label, action)) in buttons.iter().enumerate() {
        if index > 0 {
            spans.push(Span::raw("  "));
            cx = cx.saturating_add(2);
        }
        let text = format!("[{label}]");
        let width = UnicodeWidthStr::width(text.as_str()) as u16;
        add_hit(app, area, Rect::new(cx, y, width, 1), *action);
        spans.push(Span::styled(
            text,
            Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
        ));
        cx = cx.saturating_add(width);
    }
    Line::from(spans)
}

fn spinner(tick: u64) -> &'static str {
    const FRAMES: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    FRAMES[(tick as usize / 2) % FRAMES.len()]
}

fn popup_rect(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width.saturating_sub(2)).max(1);
    let h = height.min(area.height.saturating_sub(2)).max(1);
    Rect {
        x: area.x + (area.width.saturating_sub(w)) / 2,
        y: area.y + (area.height.saturating_sub(h)) / 2,
        width: w,
        height: h,
    }
}

/// Draw the full TUI: one main dashboard plus floating subscriptions/details/help
/// overlays and modal forms.
pub fn draw(frame: &mut Frame, app: &mut App) {
    app.hit_areas.clear();
    let area = frame.area();
    if area.width < MIN_WIDTH || area.height < MIN_HEIGHT {
        draw_too_small(frame, area);
        return;
    }
    let outer = pad_x(area, 1);
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(1), // header
            Constraint::Min(5),    // main dashboard
            Constraint::Length(1), // toast / busy / key hints
            Constraint::Length(1), // status bar
        ])
        .split(outer);

    frame.render_widget(Paragraph::new(header_line(app, chunks[0])), chunks[0]);
    home::draw_home(frame, chunks[1], app);
    frame.render_widget(Paragraph::new(feedback_line(app, outer.width)), chunks[2]);
    draw_status_bar(frame, chunks[3], app);

    app.overlay_hit_start = app.hit_areas.len();
    if app.subs_overlay {
        subscriptions::draw_subscriptions_overlay(frame, area, app);
    }
    app.modal_hit_start = app.hit_areas.len();
    if app.modal.is_some() {
        modals::draw_modal(frame, area, app);
    }
}

fn draw_too_small(frame: &mut Frame, area: Rect) {
    let lines = vec![
        Line::from(Span::styled("Terminal too small", err_style())),
        Line::from(format!(
            "clush needs at least {}x{} (current {}x{})",
            MIN_WIDTH, MIN_HEIGHT, area.width, area.height
        )),
        Line::from(Span::styled(
            "Resize the window, or press q to quit.",
            muted(),
        )),
    ];
    let paragraph = Paragraph::new(Text::from(lines))
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true });
    let height = 5.min(area.height);
    let rect = Rect {
        x: area.x,
        y: area.y + area.height.saturating_sub(height) / 2,
        width: area.width,
        height,
    };
    frame.render_widget(paragraph, rect);
}

// ---------------------------------------------------------------------------
// Header / footer
// ---------------------------------------------------------------------------

fn header_line(app: &mut App, area: Rect) -> Line<'static> {
    let width = area.width as usize;
    let active = app
        .subs
        .active()
        .map(|sub| (sub.name.clone(), sub.id.clone()));
    let busy_text = app.busy.as_ref().map(|busy| {
        format!(
            "{} {} ",
            spinner(app.tick_count),
            fit_display(&busy.label, 24)
        )
    });
    let mut spans: Vec<Span<'static>> = vec![Span::styled(
        " clush ",
        Style::new()
            .fg(Color::Black)
            .bg(ACCENT)
            .add_modifier(Modifier::BOLD),
    )];
    let mut used = 7usize;
    if width >= 86 {
        spans.push(Span::styled(format!(" v{} ", APP_VERSION), muted()));
        used += 8;
    }
    spans.push(Span::styled(" │ ", muted()));
    used += 3;

    let busy_w = busy_text
        .as_ref()
        .map(|text| UnicodeWidthStr::width(text.as_str()))
        .unwrap_or(0);
    let reserve = if busy_w > 0 && used + 12 + busy_w <= width {
        busy_w
    } else {
        0
    };
    let avail = width.saturating_sub(used + reserve).max(4);
    let start_x = area.x.saturating_add(used as u16);
    match active {
        Some((name, id)) => {
            let text = fit_display(&format!("▤ sub {name} [{id}]"), avail);
            let text_w = UnicodeWidthStr::width(text.as_str()) as u16;
            add_hit(
                app,
                area,
                Rect::new(start_x, area.y, text_w, 1),
                HitAction::OpenSubscriptions,
            );
            used += text_w as usize;
            spans.push(Span::styled(
                text,
                Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
            ));
        }
        None => {
            let text = fit_display("▤ sub none — press S", avail);
            let text_w = UnicodeWidthStr::width(text.as_str()) as u16;
            add_hit(
                app,
                area,
                Rect::new(start_x, area.y, text_w, 1),
                HitAction::OpenSubscriptions,
            );
            used += text_w as usize;
            spans.push(Span::styled(text, warn_style()));
        }
    }
    if let Some(busy_text) = busy_text
        && reserve > 0
        && used + busy_w < width
    {
        spans.push(Span::raw(" ".repeat(width - used - busy_w)));
        spans.push(Span::styled(busy_text, warn_style()));
    }
    Line::from(spans)
}

fn hints_for(app: &App, width: u16) -> String {
    if let Some(modal) = &app.modal {
        return match modal {
            Modal::Help { .. } | Modal::Details { .. } => {
                " j/k scroll · PgUp/PgDn · Esc close".to_string()
            }
            Modal::Confirm { .. } => " y/Enter confirm · n/Esc cancel · ←/→ switch".to_string(),
            Modal::SubForm(_) => {
                " Tab next · Space toggle · Ctrl-U clear · Enter save · Esc cancel".to_string()
            }
            Modal::TestForm(_) => " Tab next field · Enter run · Esc cancel".to_string(),
            Modal::NodeEditor(_) => {
                " j/k move · Space/Enter toggle mask · a apply · Esc cancel".to_string()
            }
        };
    }
    if app.subs_overlay {
        return if width >= 92 {
            " n add · e edit · A auto · d delete · Enter use · u update · U all · j/k move · Esc close"
        } else {
            " n add e edit A auto d del Enter use u update U all Esc close"
        }
        .to_string();
    }
    let long = " s core · t TUN · p sysproxy · m mode · h/l group · j/k node · Enter use · d test · a all · c custom · u update · e masks · S subs · i info · ? help · q quit";
    let medium = " s core · t TUN · p proxy · m mode · j/k node · d test · S subs · e masks · i info · ? help · q quit";
    let short = "s core t tun p proxy m mode j/k node d test S subs ? help q";
    if width as usize >= UnicodeWidthStr::width(long) {
        long.to_string()
    } else if width as usize >= UnicodeWidthStr::width(medium) {
        medium.to_string()
    } else {
        short.to_string()
    }
}

/// Row between the main content and the status bar: the latest toast/busy
/// message takes priority, otherwise contextual key hints are shown.
fn feedback_line(app: &App, width: u16) -> Line<'static> {
    if let Some(toast) = app.active_toast() {
        let (symbol, style) = match toast.level {
            ToastLevel::Info => ("i", accent()),
            ToastLevel::Success => ("✔", ok_style()),
            ToastLevel::Warn => ("▲", warn_style()),
            ToastLevel::Error => ("✖", err_style()),
        };
        let budget = (width as usize).saturating_sub(4);
        return Line::from(vec![
            Span::styled(format!(" {symbol} "), style),
            Span::styled(
                fit_display(&toast.text, budget),
                style.remove_modifier(Modifier::BOLD),
            ),
        ]);
    }
    if let Some(busy) = &app.busy {
        let elapsed = busy.started.elapsed().as_secs();
        let text = format!("{} {}... ({elapsed}s)", spinner(app.tick_count), busy.label);
        let budget = (width as usize).saturating_sub(3);
        return Line::from(vec![
            Span::raw(" "),
            Span::styled(fit_display(&text, budget), warn_style()),
        ]);
    }
    if let Some(error) = &app.refresh_error {
        let message = format!(" Refresh failed: {error}").replace(char::is_control, " ");
        return Line::from(Span::styled(
            fit_display(&message, width as usize),
            err_style(),
        ));
    }
    Line::from(Span::styled(hints_for(app, width), muted()))
}

fn bar_item(parts: &[(&str, Style)]) -> (Vec<Span<'static>>, usize) {
    let mut spans = Vec::with_capacity(parts.len());
    let mut width = 0usize;
    for (text, style) in parts {
        width += UnicodeWidthStr::width(*text);
        spans.push(Span::styled((*text).to_string(), *style));
    }
    (spans, width)
}

/// Persistent bottom status bar. Items are added in priority order and only
/// those that fit the current width are shown, so the bar adapts from 64-col
/// terminals up to wide screens without wrapping.
fn draw_status_bar(frame: &mut Frame, area: Rect, app: &App) {
    let bg = Color::DarkGray;
    let base = Style::new().bg(bg).fg(Color::White);
    let dim = Style::new().bg(bg).fg(Color::Gray);
    let strong = Style::new()
        .bg(bg)
        .fg(Color::White)
        .add_modifier(Modifier::BOLD);
    let on = Style::new()
        .bg(bg)
        .fg(Color::LightGreen)
        .add_modifier(Modifier::BOLD);
    let warn = Style::new()
        .bg(bg)
        .fg(Color::LightYellow)
        .add_modifier(Modifier::BOLD);
    let accent_sb = Style::new()
        .bg(bg)
        .fg(Color::LightCyan)
        .add_modifier(Modifier::BOLD);

    let st = &app.status;
    let mut items: Vec<(Vec<Span<'static>>, usize)> = Vec::new();

    // Core state
    let (dot, core_text, core_style) = if st.running {
        ("● ", "RUNNING", on)
    } else if st.stale_state.is_some() {
        ("◌ ", "STALE", warn)
    } else {
        ("○ ", "STOPPED", warn)
    };
    items.push(bar_item(&[
        (dot, core_style),
        ("Core ", dim),
        (core_text, core_style),
    ]));

    // TUN
    let tun = app.tun_label();
    let tun_style = match tun.as_str() {
        "ON" => on,
        "armed" => warn,
        _ => dim,
    };
    items.push(bar_item(&[
        ("⇅ ", dim),
        ("TUN ", dim),
        (tun.as_str(), tun_style),
    ]));

    // System proxy
    let sp = app.sysproxy_label();
    let sp_style = match sp.as_str() {
        "ON" => on,
        "armed" => warn,
        _ => dim,
    };
    items.push(bar_item(&[
        ("⇄ ", dim),
        ("Sysproxy ", dim),
        (sp.as_str(), sp_style),
    ]));

    // Routing mode
    items.push(bar_item(&[
        ("⇉ ", dim),
        ("Mode ", dim),
        (app.cfg.proxy.mode.as_str(), accent_sb),
    ]));

    // Active subscription
    match app.subs.active() {
        Some(sub) => {
            let name = fit_display(&sub.name, 18);
            items.push(bar_item(&[
                ("▤ ", dim),
                ("Sub ", dim),
                (name.as_str(), strong),
            ]));
        }
        None => items.push(bar_item(&[("▤ ", dim), ("Sub ", dim), ("none", warn)])),
    }

    // Geo data health
    if !st.geo.is_empty() {
        let missing = st.geo.iter().filter(|g| !g.exists).count();
        if missing == 0 {
            items.push(bar_item(&[("◎ ", dim), ("Geo ", dim), ("OK", on)]));
        } else {
            let text = format!("{missing} missing");
            items.push(bar_item(&[
                ("◎ ", dim),
                ("Geo ", dim),
                (text.as_str(), warn),
            ]));
        }
    }

    // Mixed port
    let port_text = st.active_mixed_port.unwrap_or(st.mixed_port).to_string();
    items.push(bar_item(&[
        ("↔ ", dim),
        ("Mixed ", dim),
        (port_text.as_str(), base),
    ]));

    // Core details when running (lower priority)
    if let Some(state) = &st.state {
        let version = st
            .api_version
            .clone()
            .unwrap_or_else(|| state.version.clone());
        let detail = if version.is_empty() {
            format!("pid {}", state.pid)
        } else {
            format!("pid {} · mihomo {}", state.pid, version)
        };
        items.push(bar_item(&[("⚙ ", dim), (detail.as_str(), dim)]));
    }

    let width = area.width as usize;
    let mut spans: Vec<Span<'static>> = vec![Span::styled(" ", base)];
    let mut used = 1usize;
    for (item_spans, item_width) in items {
        let extra = if used > 1 { 3 } else { 0 };
        if used + extra + item_width + 1 > width {
            continue;
        }
        if extra > 0 {
            spans.push(Span::styled(" │ ", dim));
            used += extra;
        }
        spans.extend(item_spans);
        used += item_width;
    }
    if used < width {
        spans.push(Span::styled(" ".repeat(width - used), base));
    }
    frame.render_widget(Paragraph::new(Line::from(spans)).style(base), area);
}

fn fit_display(text: &str, max_width: usize) -> String {
    if UnicodeWidthStr::width(text) <= max_width {
        return text.to_string();
    }
    if max_width <= 1 {
        return "…".to_string();
    }
    let mut out = String::new();
    let mut used = 0usize;
    for ch in text.chars() {
        let w = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + w + 1 > max_width {
            break;
        }
        out.push(ch);
        used += w;
    }
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Engine, GroupView, NodeView};
    use crate::tui::app::{App, Modal, NodeEditor, NodeEditorEntry, SubForm, TestForm};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn test_app() -> (std::path::PathBuf, App) {
        let home =
            std::env::temp_dir().join(format!("clush-tui-test-{}", crate::util::random_hex(6)));
        let engine = Engine::new(&home, None).unwrap();
        let app = App::new(engine).unwrap();
        (home, app)
    }

    fn screen(terminal: &Terminal<TestBackend>) -> String {
        terminal
            .backend()
            .buffer()
            .content()
            .iter()
            .map(|c| c.symbol())
            .collect::<String>()
    }

    fn click_action(app: &mut App, action: HitAction) {
        let area = app
            .hit_areas
            .iter()
            .rev()
            .find(|hit| hit.action == action)
            .unwrap_or_else(|| panic!("no clickable region for {action:?}"))
            .rect;
        app.on_mouse_click(area.x + area.width / 2, area.y);
    }

    fn has_action(app: &App, action: HitAction) -> bool {
        app.hit_areas.iter().any(|hit| hit.action == action)
    }

    #[test]
    fn auto_update_form_edits_only_the_selected_subscription() {
        let (home, mut app) = test_app();
        let source = home.join("nodes.txt");
        std::fs::write(&source, "socks5://localhost:1080#test").unwrap();
        for name in ["Main", "Other"] {
            app.engine
                .add_subscription(Some(name), &format!("file://{}", source.display()), false)
                .unwrap();
        }
        app.refresh_snapshot().unwrap();
        // Changing a schedule must not require a working download.
        std::fs::remove_file(source).unwrap();
        let key = |code| KeyEvent::new(code, KeyModifiers::NONE);
        let mut terminal = Terminal::new(TestBackend::new(64, 16)).unwrap();
        app.on_key(key(KeyCode::Char('S')));
        app.on_key(key(KeyCode::Down));
        app.on_key(key(KeyCode::Char('A')));
        app.on_key(key(KeyCode::Char(' ')));
        app.on_key(key(KeyCode::Tab));
        let clear = KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL);
        app.on_key(clear);
        app.on_paste("25:00");
        app.on_key(key(KeyCode::Enter));
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        let form = screen(&terminal);
        assert!(form.contains("Auto-update") && form.contains("[● ON ]"));
        assert!(form.contains("expected a local time"));
        assert!(
            !app.engine
                .subscriptions()
                .unwrap()
                .resolve("Other")
                .unwrap()
                .auto_update
                .enabled
        );
        app.on_key(clear);
        app.on_paste("03:15");
        click_action(&mut app, HitAction::ModalSubmit);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !app.current_sub().unwrap().auto_update.enabled {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.pump_events();
            app.on_tick();
        }
        let mut app = App::new(app.engine.clone()).unwrap();
        assert!(!app.subs.active().unwrap().auto_update.enabled);
        app.on_key(key(KeyCode::Char('S')));
        app.on_key(key(KeyCode::Down));
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Auto 03:15"));
        assert!(has_action(&app, HitAction::SubUpdateAll));
        click_action(&mut app, HitAction::SubEdit);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        click_action(&mut app, HitAction::ToggleAutoUpdate);
        terminal.draw(|frame| draw(frame, &mut app)).unwrap();
        assert!(screen(&terminal).contains("[○ OFF]"));
        click_action(&mut app, HitAction::ModalCancel);
        assert!(
            app.engine
                .subscriptions()
                .unwrap()
                .resolve("Other")
                .unwrap()
                .auto_update
                .enabled
        );
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn renders_main_dashboard_and_overlays() {
        let (home, mut app) = test_app();
        // A sample group so the inline Nodes panel renders rows.
        app.groups = vec![GroupView {
            name: "Proxy".into(),
            kind: "Selector".into(),
            now: Some("DIRECT".into()),
            nodes: vec![
                NodeView {
                    name: "DIRECT".into(),
                    kind: "Direct".into(),
                    selected: true,
                    delay: None,
                    alive: None,
                },
                NodeView {
                    name: "node-a".into(),
                    kind: "SS".into(),
                    selected: false,
                    delay: Some(42),
                    alive: Some(true),
                },
            ],
        }];
        let mut terminal = Terminal::new(TestBackend::new(110, 32)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let text = screen(&terminal);
        for expected in [
            "Controls",
            "Subscriptions",
            "Nodes",
            "Website test",
            "Core",
            "TUN",
        ] {
            assert!(text.contains(expected), "missing {expected}:\n{text}");
        }
        assert!(!text.contains("Tab"), "tabs should be gone:\n{text}");
        assert!(has_action(&app, HitAction::OpenSubscriptions));
        assert!(has_action(&app, HitAction::OpenNodeEditor));
        assert!(has_action(&app, HitAction::ProxyNode(1)));

        // Subscriptions overlay + nested form modal.
        click_action(&mut app, HitAction::OpenSubscriptions);
        assert!(app.subs_overlay);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let overlay = screen(&terminal);
        assert!(overlay.contains("No subscriptions yet"));
        assert!(has_action(&app, HitAction::SubAdd));
        click_action(&mut app, HitAction::SubAdd);
        assert!(matches!(app.modal, Some(Modal::SubForm(_))));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Add subscription"));

        app.modal = Some(Modal::Confirm {
            title: "Delete subscription".into(),
            message: "Delete `x`?".into(),
            action: ConfirmAction::DeleteSub {
                id: "x".into(),
                name: "x".into(),
            },
            confirm_focused: false,
        });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Delete subscription"));

        app.modal = Some(Modal::TestForm(TestForm {
            url: TextInput::new("https://www.gstatic.com/generate_204"),
            timeout: TextInput::new("5000"),
            focus: 0,
            error: None,
        }));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Custom speed test"));

        app.modal = Some(Modal::Help { scroll: 0 });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Subscriptions"));
        app.modal = Some(Modal::Details { scroll: 0 });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Details"));
        assert!(screen(&terminal).contains("Core binary"));

        app.modal = Some(Modal::NodeEditor(NodeEditor {
            subscription_id: "abc".into(),
            subscription_name: "Demo".into(),
            entries: vec![
                NodeEditorEntry {
                    name: "node-a".into(),
                    kind: "ss".into(),
                    masked: false,
                    was_masked: false,
                },
                NodeEditorEntry {
                    name: "node-b".into(),
                    kind: "vmess".into(),
                    masked: true,
                    was_masked: true,
                },
            ],
            selected: 0,
        }));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let editor_text = screen(&terminal);
        assert!(editor_text.contains("Node masks"));
        assert!(editor_text.contains("masked"));
        assert!(has_action(&app, HitAction::NodeEditorApply));
        assert!(has_action(&app, HitAction::NodeEditorRow(0)));
        click_action(&mut app, HitAction::NodeEditorRow(1));
        match &app.modal {
            Some(Modal::NodeEditor(editor)) => assert!(!editor.entries[1].masked),
            other => panic!("expected node editor, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn shows_empty_states_and_small_terminal_notice() {
        let (home, mut app) = test_app();
        let mut terminal = Terminal::new(TestBackend::new(100, 28)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        let text = screen(&terminal);
        assert!(text.contains("No active subscription"));
        assert!(text.contains("Controls"));
        app.on_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("No subscriptions yet"));

        let mut tiny = Terminal::new(TestBackend::new(40, 10)).unwrap();
        tiny.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&tiny).contains("Terminal too small"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn mouse_clicks_drive_dashboard_overlays_and_modals() {
        let (home, mut app) = test_app();
        app.subs
            .subscriptions
            .push(crate::subscriptions::Subscription {
                id: "abc123".into(),
                name: "Demo".into(),
                url: "https://example.com/sub.yaml".into(),
                created_at: 0,
                updated_at: 0,
                auto_update: Default::default(),
            });
        app.subs.active = Some("abc123".into());
        app.groups = vec![GroupView {
            name: "Proxy".into(),
            kind: "Selector".into(),
            now: Some("DIRECT".into()),
            nodes: vec![NodeView {
                name: "DIRECT".into(),
                kind: "Direct".into(),
                selected: true,
                delay: None,
                alive: None,
            }],
        }];
        let mut terminal = Terminal::new(TestBackend::new(110, 32)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(has_action(&app, HitAction::OpenSubscriptions));
        assert!(has_action(&app, HitAction::OpenDetails));
        for action in [
            HitAction::OverviewToggleCore,
            HitAction::OverviewToggleTun,
            HitAction::OverviewToggleSysproxy,
            HitAction::OverviewSetMode(crate::config::ProxyMode::Rule),
            HitAction::OverviewSetMode(crate::config::ProxyMode::Global),
            HitAction::OverviewSetMode(crate::config::ProxyMode::Direct),
            HitAction::OverviewUpdateSub,
            HitAction::OverviewSpeedTest,
            HitAction::OverviewGeoIp,
            HitAction::OverviewGeoAll,
            HitAction::ProxyTestNode,
            HitAction::ProxyTestAll,
            HitAction::ProxyTestCustom,
            HitAction::ProxyNode(0),
            HitAction::OpenNodeEditor,
        ] {
            assert!(has_action(&app, action), "missing hit {action:?}");
        }

        // Header / Manage button opens the floating Subscriptions manager.
        click_action(&mut app, HitAction::OpenSubscriptions);
        assert!(app.subs_overlay);
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(has_action(&app, HitAction::SubAdd));
        assert!(has_action(&app, HitAction::SubEdit));
        assert!(has_action(&app, HitAction::SubDelete));
        assert!(has_action(&app, HitAction::CloseSubscriptions));

        // Add form modal: background overlay/buttons are blocked while open.
        click_action(&mut app, HitAction::SubAdd);
        assert!(matches!(app.modal, Some(Modal::SubForm(_))));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.on_mouse_click(20, 2);
        assert!(matches!(app.modal, Some(Modal::SubForm(_))));
        assert!(app.subs_overlay);
        click_action(&mut app, HitAction::ModalSubmit);
        match &app.modal {
            Some(Modal::SubForm(form)) => assert!(form.error.is_some()),
            other => panic!("form should stay open, got {other:?}"),
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        click_action(&mut app, HitAction::ModalFocus(1));
        app.on_paste("https://example.com/sub.yaml");
        match &app.modal {
            Some(Modal::SubForm(form)) => {
                assert_eq!(form.focus, 1);
                assert!(form.error.is_none());
            }
            other => panic!("unexpected modal {other:?}"),
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        click_action(&mut app, HitAction::ModalCancel);
        assert!(app.modal.is_none());
        assert!(app.subs_overlay);

        // Close overlay via its toolbar and via clicking outside.
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        click_action(&mut app, HitAction::CloseSubscriptions);
        assert!(!app.subs_overlay);
        app.on_key(KeyEvent::new(KeyCode::Char('S'), KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.on_mouse_click(0, 0);
        assert!(!app.subs_overlay);

        // Details and Help overlays.
        app.on_key(KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Details"));
        click_action(&mut app, HitAction::ModalCancel);
        assert!(app.modal.is_none());

        app.on_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.on_mouse_wheel(false);
        match &app.modal {
            Some(Modal::Help { scroll }) => assert_eq!(*scroll, 3),
            other => panic!("expected help, got {other:?}"),
        }
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        click_action(&mut app, HitAction::ModalCancel);
        assert!(app.modal.is_none());
        app.on_key(KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        app.on_mouse_click(0, 0);
        assert!(app.modal.is_none());

        // Clicking the Core switch without an active subscription warns.
        app.subs.subscriptions.clear();
        app.subs.active = None;
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        click_action(&mut app, HitAction::OverviewToggleCore);
        assert!(matches!(
            app.active_toast().map(|t| t.level),
            Some(ToastLevel::Warn)
        ));

        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn narrow_group_bar_and_scrolled_nodes_have_visible_hit_areas() {
        let (home, mut app) = test_app();
        let group = GroupView {
            name: "很长的分组".repeat(32),
            kind: "Selector".into(),
            now: None,
            nodes: (0..100)
                .map(|i| NodeView {
                    name: format!("node-{i}"),
                    kind: "SS".into(),
                    selected: true,
                    delay: None,
                    alive: None,
                })
                .collect(),
        };
        app.groups = vec![group.clone(), group];
        let mut terminal = Terminal::new(TestBackend::new(64, 16)).unwrap();
        app.on_key(KeyEvent::new(KeyCode::End, KeyModifiers::NONE));
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("node-99"));
        let first = app.nodes_list.offset();
        assert!(first > 0 && first < 99);
        click_action(&mut app, HitAction::ProxyNode(first));
        assert_eq!(app.selected_node, first);
        let arrow = app
            .hit_areas
            .iter()
            .find(|h| h.action == HitAction::ProxyNextGroup)
            .unwrap()
            .rect;
        assert_eq!(
            terminal.backend().buffer()[(arrow.right() - 1, arrow.y)].symbol(),
            "›"
        );
        click_action(&mut app, HitAction::ProxyNextGroup);
        assert_eq!(app.selected_group, 1);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn detail_and_help_scroll_clamp_to_visible_content() {
        let (home, mut app) = test_app();
        let mut terminal = Terminal::new(TestBackend::new(64, 16)).unwrap();
        app.modal = Some(Modal::Details { scroll: usize::MAX });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Details"));
        app.on_mouse_click(30, 8);
        assert!(matches!(app.modal, Some(Modal::Details { scroll }) if scroll < 100));
        let close = app
            .hit_areas
            .iter()
            .rev()
            .find(|h| h.action == HitAction::ModalCancel)
            .unwrap()
            .rect;
        assert_eq!(
            terminal.backend().buffer()[(close.x, close.y)].symbol(),
            "["
        );
        click_action(&mut app, HitAction::ModalCancel);
        assert!(app.modal.is_none());
        app.modal = Some(Modal::Help { scroll: usize::MAX });
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Help"));
        click_action(&mut app, HitAction::ModalCancel);
        assert!(app.modal.is_none());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn mouse_wheel_moves_nodes_and_scrolls_help() {
        let (home, mut app) = test_app();
        app.groups = vec![GroupView {
            name: "Proxy".into(),
            kind: "Selector".into(),
            now: None,
            nodes: (0..10)
                .map(|i| NodeView {
                    name: format!("n{i}"),
                    kind: "SS".into(),
                    selected: i == 0,
                    delay: None,
                    alive: None,
                })
                .collect(),
        }];
        app.on_mouse_wheel(false);
        assert_eq!(app.selected_node, 1);
        app.on_mouse_wheel(true);
        assert_eq!(app.selected_node, 0);

        app.modal = Some(Modal::Help { scroll: 0 });
        app.on_mouse_wheel(false);
        app.on_mouse_wheel(false);
        match &app.modal {
            Some(Modal::Help { scroll }) => assert_eq!(*scroll, 6),
            other => panic!("expected help modal, got {other:?}"),
        }
        // Wheel never moves node selection while a form modal is open.
        app.modal = Some(Modal::SubForm(SubForm {
            mode: SubFormMode::Add,
            name: TextInput::default(),
            url: TextInput::default(),
            auto_enabled: false,
            schedule: TextInput::new("360"),
            focus: 0,
            error: None,
        }));
        app.on_mouse_wheel(false);
        assert_eq!(app.selected_node, 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn dashboard_and_status_bar_adapt_to_terminal_size() {
        let (home, mut app) = test_app();
        for (width, height) in [(64, 16), (80, 24), (96, 20), (110, 32), (140, 40)] {
            let mut terminal = Terminal::new(TestBackend::new(width, height)).unwrap();
            terminal.draw(|f| draw(f, &mut app)).unwrap();
            let text = screen(&terminal);
            assert!(!text.contains("Terminal too small"), "{width}x{height}");
            assert!(text.contains("Controls"), "{width}x{height}");
            assert!(text.contains("Nodes"), "{width}x{height}");
            assert!(
                text.contains("Core") && text.contains("TUN"),
                "{width}x{height}"
            );
            for action in [
                HitAction::OverviewToggleCore,
                HitAction::OverviewToggleTun,
                HitAction::OverviewToggleSysproxy,
                HitAction::OverviewSetMode(crate::config::ProxyMode::Rule),
                HitAction::OverviewSetMode(crate::config::ProxyMode::Global),
                HitAction::OverviewSetMode(crate::config::ProxyMode::Direct),
                HitAction::OverviewUpdateSub,
                HitAction::OverviewGeoAll,
                HitAction::OpenSubscriptions,
            ] {
                assert!(
                    has_action(&app, action),
                    "missing {action:?} at {width}x{height}"
                );
            }
            // Website test tiles appear only when there is enough vertical room.
            if width >= 100 && height >= 30 {
                assert!(text.contains("Website test"), "{width}x{height}");
                for index in 0..SITE_TESTS.len() {
                    assert!(
                        has_action(&app, HitAction::SiteTest(index)),
                        "missing site tile {index} at {width}x{height}"
                    );
                }
                assert!(has_action(&app, HitAction::SiteTestAll));
            } else {
                assert!(!text.contains("Website test"), "{width}x{height}");
            }
            // Status bar keeps essential items even in narrow terminals.
            assert!(text.contains("RUNNING") || text.contains("STOPPED"));
            assert!(text.contains("Mode"), "{width}x{height}");
        }
        // The Subscriptions panel is visible when height allows it.
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| draw(f, &mut app)).unwrap();
        assert!(screen(&terminal).contains("Subscriptions"));
        let _ = std::fs::remove_dir_all(home);
    }
}
