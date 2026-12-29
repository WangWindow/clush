//! Main dashboard: switches, mode selector, action buttons, website probes and
//! the adaptive Subscriptions + Nodes layout.

use super::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PowerState {
    On,
    Armed,
    Off,
}

fn power_pill(state: PowerState) -> Span<'static> {
    match state {
        PowerState::On => Span::styled(
            "[ ● ON  ]",
            Style::new()
                .fg(Color::Black)
                .bg(Color::LightGreen)
                .add_modifier(Modifier::BOLD),
        ),
        PowerState::Armed => Span::styled(
            "[ ◐ ARM ]",
            Style::new()
                .fg(Color::Black)
                .bg(Color::LightYellow)
                .add_modifier(Modifier::BOLD),
        ),
        PowerState::Off => Span::styled(
            "[ ○ OFF ]",
            Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn control_row(
    app: &mut App,
    panel_area: Rect,
    inner: Rect,
    row: u16,
    label_text: &str,
    control: Span<'static>,
    detail: String,
    detail_style: Style,
    action: HitAction,
) -> Line<'static> {
    let y = inner.y.saturating_add(row);
    add_hit(
        app,
        panel_area,
        Rect::new(inner.x, y, inner.width, 1),
        action,
    );
    let prefix = 1usize + 15 + control.width() + 2;
    let budget = (inner.width as usize).saturating_sub(prefix);
    Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{label_text:<15}"), label()),
        control,
        Span::raw("  "),
        Span::styled(fit_display(&detail, budget.max(1)), detail_style),
    ])
}

/// Segmented control for the routing mode: [ Rule | Global | Direct ].
fn mode_segmented_row(
    app: &mut App,
    panel_area: Rect,
    inner: Rect,
    row: u16,
    current: crate::config::ProxyMode,
) -> Line<'static> {
    let y = inner.y.saturating_add(row);
    let mut spans: Vec<Span<'static>> = vec![
        Span::raw(" "),
        Span::styled(format!("{:<15}", "⇉ Routing mode"), label()),
    ];
    let mut x = inner.x.saturating_add(1 + 15);
    let segments = [
        (crate::config::ProxyMode::Rule, "Rule"),
        (crate::config::ProxyMode::Global, "Global"),
        (crate::config::ProxyMode::Direct, "Direct"),
    ];
    for (index, (mode, name)) in segments.iter().enumerate() {
        if index > 0 {
            spans.push(Span::styled(" │ ", Style::new().fg(Color::DarkGray)));
            x = x.saturating_add(3);
        }
        let text = format!(" {name} ");
        let width = UnicodeWidthStr::width(text.as_str()) as u16;
        add_hit(
            app,
            panel_area,
            Rect::new(x, y, width, 1),
            HitAction::OverviewSetMode(*mode),
        );
        let style = if current == *mode {
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::new().fg(Color::Gray).add_modifier(Modifier::BOLD)
        };
        spans.push(Span::styled(text, style));
        x = x.saturating_add(width);
    }
    let used = x.saturating_sub(inner.x) as usize;
    let budget = (inner.width as usize).saturating_sub(used + 2);
    spans.push(Span::raw("  "));
    spans.push(Span::styled(fit_display("click or m", budget), muted()));
    Line::from(spans)
}

fn draw_controls(frame: &mut Frame, area: Rect, app: &mut App) {
    let block = panel("⚙ Controls");
    let inner = inner_rect(area);
    if inner.width == 0 || inner.height == 0 {
        frame.render_widget(block, area);
        return;
    }

    // Core switch
    let core_state = if app.status.running {
        PowerState::On
    } else {
        PowerState::Off
    };
    let core_detail = {
        let st = &app.status;
        if st.running {
            let pid = st.state.as_ref().map(|s| s.pid).unwrap_or(0);
            let ver = st
                .api_version
                .clone()
                .or_else(|| st.state.as_ref().map(|s| s.version.clone()))
                .unwrap_or_default();
            if ver.is_empty() {
                format!("pid {pid} · click or press s to stop")
            } else {
                format!("pid {pid} · mihomo {ver} · click or s to stop")
            }
        } else if let Some(stale) = &st.stale_state {
            format!(
                "stopped · stale state (pid {}) cleaned on next start/stop",
                stale.pid
            )
        } else if st.core_error.is_some() {
            "stopped · mihomo core unavailable (run doctor)".to_string()
        } else if app.subs.active().is_none() {
            "stopped · add a subscription first".to_string()
        } else {
            "stopped · click or press s to start".to_string()
        }
    };
    let core_detail_style = if !app.status.running && app.status.core_error.is_some() {
        err_style()
    } else {
        muted()
    };

    // TUN switch
    let tun_state = if app.status.running && app.status.active_tun == Some(true) {
        PowerState::On
    } else if app.cfg.tun.enable {
        PowerState::Armed
    } else {
        PowerState::Off
    };
    let tun_detail = format!(
        "stack {} · auto-route {} · click or t toggles",
        app.cfg.tun.stack,
        if app.cfg.tun.auto_route { "on" } else { "off" }
    );

    // System proxy switch
    let sp = &app.status.system_proxy;
    let sp_state = if sp.active {
        PowerState::On
    } else if app.cfg.system_proxy.enable {
        PowerState::Armed
    } else {
        PowerState::Off
    };
    let sp_detail = if sp.active {
        format!("{} · {}", sp.resolved_backend.as_str(), sp.detail)
    } else if app.cfg.system_proxy.enable {
        format!(
            "{} backend · enabled, applies when core starts",
            sp.resolved_backend.as_str()
        )
    } else {
        format!(
            "{} backend · click or p toggles",
            sp.resolved_backend.as_str()
        )
    };

    let mut lines = Vec::with_capacity(5);
    lines.push(control_row(
        app,
        area,
        inner,
        0,
        "⏻ Core",
        power_pill(core_state),
        core_detail,
        core_detail_style,
        HitAction::OverviewToggleCore,
    ));
    lines.push(control_row(
        app,
        area,
        inner,
        1,
        "⇅ TUN mode",
        power_pill(tun_state),
        tun_detail,
        muted(),
        HitAction::OverviewToggleTun,
    ));
    lines.push(control_row(
        app,
        area,
        inner,
        2,
        "⇄ System proxy",
        power_pill(sp_state),
        sp_detail,
        muted(),
        HitAction::OverviewToggleSysproxy,
    ));
    lines.push(mode_segmented_row(app, area, inner, 3, app.cfg.proxy.mode));
    if inner.height >= 5 {
        lines.push(toolbar_line(
            app,
            area,
            inner.x,
            inner.y.saturating_add(4),
            &[
                ("↻ Update", HitAction::OverviewUpdateSub),
                ("▶ Test", HitAction::OverviewSpeedTest),
                ("↓ GeoIP", HitAction::OverviewGeoIp),
                ("↓ GeoSite", HitAction::OverviewGeosite),
                ("↓ All geo", HitAction::OverviewGeoAll),
            ],
        ));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), area);
}

fn site_result_line<'a>(app: &App, index: usize) -> Vec<Span<'a>> {
    if app.site_running[index] {
        return vec![Span::styled(
            format!("{} testing…", spinner(app.tick_count)),
            warn_style(),
        )];
    }
    match &app.site_results[index] {
        Some(DelayOutcome::Ok { delay_ms }) => {
            let style = if *delay_ms <= 300 {
                ok_style()
            } else if *delay_ms <= 800 {
                warn_style()
            } else {
                err_style()
            };
            vec![Span::styled(format!("{delay_ms} ms"), style)]
        }
        Some(DelayOutcome::Timeout) => vec![Span::styled("timeout", err_style())],
        Some(DelayOutcome::Failed { .. }) => vec![Span::styled("failed", err_style())],
        None => vec![Span::styled("▶ click to test", muted())],
    }
}

/// Website probe tiles (Apple / GitHub / Google / YouTube) for the current node.
fn draw_site_tests(frame: &mut Frame, area: Rect, app: &mut App) {
    let all_button = " [▶ Test all] ";
    let button_w = UnicodeWidthStr::width(all_button) as u16;
    let block = panel("◈ Website test")
        .title_top(Line::from(Span::styled(all_button, label())).alignment(Alignment::Right));
    frame.render_widget(block, area);
    if area.width > button_w + 20 {
        add_hit(
            app,
            area,
            Rect::new(
                area.x + area.width.saturating_sub(button_w + 1),
                area.y,
                button_w,
                1,
            ),
            HitAction::SiteTestAll,
        );
    }
    let inner = inner_rect(area);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let cols = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
            Constraint::Percentage(25),
        ])
        .split(inner);
    for (index, (label, host, _url)) in SITE_TESTS.iter().enumerate() {
        let rect = cols[index];
        add_hit(app, area, rect, HitAction::SiteTest(index));
        let col_budget = (rect.width as usize).saturating_sub(1);
        let lines = vec![
            Line::from(vec![
                Span::raw(" "),
                Span::styled(
                    (*label).to_string(),
                    Style::new().fg(ACCENT).add_modifier(Modifier::BOLD),
                ),
            ]),
            Line::from({
                let mut spans = vec![Span::raw(" ")];
                spans.extend(site_result_line(app, index));
                spans
            }),
            Line::from(vec![
                Span::raw(" "),
                Span::styled(fit_display(host, col_budget), muted()),
            ]),
        ];
        frame.render_widget(Paragraph::new(Text::from(lines)), rect);
    }
}

/// Single-screen dashboard: controls on top, optional website test strip, then
/// the active Subscriptions panel and the inline Nodes list.
pub(super) fn draw_home(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let controls_height = 7.min(area.height);
    let show_sites = area.height >= 27 && area.width >= 76;
    let constraints: Vec<Constraint> = if show_sites {
        vec![
            Constraint::Length(controls_height),
            Constraint::Length(5),
            Constraint::Min(0),
        ]
    } else {
        vec![Constraint::Length(controls_height), Constraint::Min(0)]
    };
    let sections = Layout::default()
        .direction(Direction::Vertical)
        .constraints(constraints)
        .split(area);
    draw_controls(frame, sections[0], app);
    let bottom = if show_sites {
        draw_site_tests(frame, sections[1], app);
        sections[2]
    } else {
        sections[1]
    };
    draw_bottom(frame, bottom, app);
}

fn draw_bottom(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    if area.width >= 100 && area.height >= 9 {
        let cols = Layout::default()
            .direction(Direction::Horizontal)
            .constraints([Constraint::Percentage(41), Constraint::Percentage(59)])
            .split(area);
        subscriptions::draw_main_subscriptions(frame, cols[0], app);
        nodes::draw_nodes_panel(frame, cols[1], app);
        return;
    }
    let subs_height = if area.height >= 12 {
        5
    } else if area.height >= 10 {
        4
    } else {
        0
    };
    if subs_height > 0 {
        let rows = Layout::default()
            .direction(Direction::Vertical)
            .constraints([Constraint::Length(subs_height), Constraint::Min(4)])
            .split(area);
        subscriptions::draw_main_subscriptions(frame, rows[0], app);
        nodes::draw_nodes_panel(frame, rows[1], app);
    } else {
        nodes::draw_nodes_panel(frame, area, app);
    }
}
