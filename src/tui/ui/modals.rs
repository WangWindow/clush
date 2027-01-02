//! Modal dialogs: help, confirm and forms.

use super::*;

pub(super) fn draw_modal(frame: &mut Frame, area: Rect, app: &mut App) {
    let Some(modal) = app.modal.clone() else {
        return;
    };
    match modal {
        Modal::Help { scroll } => draw_help(frame, area, scroll, app),
        Modal::Details { scroll } => draw_details(frame, area, scroll, app),
        Modal::Confirm {
            title,
            message,
            action,
            confirm_focused,
        } => draw_confirm(frame, area, &title, &message, &action, confirm_focused, app),
        Modal::SubForm(form) => draw_sub_form(frame, area, &form, app),
        Modal::TestForm(form) => draw_test_form(frame, area, &form, app),
        Modal::NodeEditor(editor) => draw_node_editor(frame, area, &editor, app),
    }
}

const HELP_ENTRIES: &[(&str, &str)] = &[
    ("GLOBAL", ""),
    ("?", "Open or close this help"),
    (
        "i",
        "Open the Details overlay (status, endpoint, Geo files)",
    ),
    ("S", "Open the Subscriptions manager overlay"),
    ("e", "Open the node mask editor for the active subscription"),
    (
        "q / Ctrl-C",
        "Quit TUI (a running core keeps running in the background)",
    ),
    ("MOUSE", ""),
    (
        "click controls",
        "Click Core/TUN/Sysproxy switches, mode segments, action buttons and website tiles",
    ),
    (
        "click rows",
        "Nodes switch immediately; subscriptions need a double-click to activate",
    ),
    (
        "wheel",
        "Move node/subscription selection; scroll Help/Details",
    ),
    ("MAIN SCREEN", ""),
    (
        "s / t / p / m",
        "Toggle core, TUN, system proxy / cycle routing mode",
    ),
    ("h/l or arrows", "Previous / next proxy group"),
    (
        "j/k, Enter",
        "Move between nodes / select node in a Selector group",
    ),
    (
        "d / a / c",
        "Test selected node / test whole group / custom URL + timeout",
    ),
    (
        "u / U",
        "Update active subscription / update all subscriptions",
    ),
    ("g / G", "Update GeoIP / update all Geo databases"),
    ("r", "Refresh status and groups"),
    ("SUBSCRIPTIONS OVERLAY", ""),
    ("n / e / d", "Add / edit / delete subscription"),
    ("A", "Edit auto-update for the selected subscription"),
    (
        "Enter, u, U",
        "Activate selected, update selected, update all",
    ),
    ("j/k, Home/End", "Move between subscriptions"),
    ("Esc / q", "Close the Subscriptions overlay"),
    ("NOTES", ""),
    (
        "Logs",
        "Not in TUI: run `clush logs` or `cat ~/.config/clush/core.log`",
    ),
    (
        "Rules",
        "Global overrides: use `clush rules ...` in the terminal",
    ),
    (
        "TUN mode",
        "Needs CAP_NET_ADMIN: `clush tun on` prompts sudo setcap, or use systemd AmbientCapabilities",
    ),
    (
        "System proxy",
        "env backend: add eval \"$(clush shell-hook)\" to your shell rc",
    ),
    (
        "Shell env now",
        "eval \"$(clush env)\" applies/removes proxy vars in this shell",
    ),
    (
        "Data directory",
        "All files live below ~/.config/clush by default (see docs)",
    ),
];

fn detail_line(label_text: &str, value: String, style: Style, width: usize) -> Line<'static> {
    let budget = width.saturating_sub(14);
    Line::from(vec![
        Span::raw(" "),
        Span::styled(format!("{label_text:<11}"), label()),
        Span::raw(" "),
        Span::styled(fit_display(&value, budget), style),
    ])
}

fn draw_details(frame: &mut Frame, area: Rect, scroll: usize, app: &mut App) {
    let width = 88.min(area.width.saturating_sub(4)).max(40);
    let height = 24.min(area.height.saturating_sub(2)).max(8);
    let rect = popup_rect(area, width, height);
    let inner_h = rect.height.saturating_sub(2) as usize;
    let inner_w = rect.width.saturating_sub(2) as usize;

    let st = &app.status;
    let cfg = &app.cfg;
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.subs.active() {
        Some(sub) => {
            lines.push(detail_line(
                "Active",
                format!("{} [{}]", sub.name, sub.id),
                Style::new().add_modifier(Modifier::BOLD),
                inner_w,
            ));
            lines.push(detail_line(
                "Updated",
                crate::util::format_time_short(sub.updated_at),
                Style::default(),
                inner_w,
            ));
            lines.push(detail_line(
                "Auto-update",
                sub.auto_update.to_string(),
                Style::default(),
                inner_w,
            ));
        }
        None => lines.push(detail_line(
            "Active",
            "none — press S to add a subscription".into(),
            warn_style(),
            inner_w,
        )),
    }
    let proxy_text = match app.groups.first() {
        Some(group) => {
            let now = group.now.clone().unwrap_or_else(|| "-".into());
            format!("{} → {now}", group.name)
        }
        None => "core stopped / no groups".into(),
    };
    lines.push(detail_line("Proxy", proxy_text, Style::default(), inner_w));
    if let Some(err) = &st.runtime_error {
        lines.push(detail_line("Runtime", err.clone(), err_style(), inner_w));
    } else if let Some(summary) = &st.runtime_summary {
        lines.push(detail_line(
            "Runtime",
            format!(
                "{} rules · {} groups",
                summary.total_rules,
                summary.groups.len()
            ),
            Style::default(),
            inner_w,
        ));
        lines.push(detail_line(
            "Overrides",
            format!(
                "{} rule(s) · mode {}",
                summary.override_rules, summary.override_mode_applied
            ),
            Style::default(),
            inner_w,
        ));
        if summary.masked_nodes > 0 {
            lines.push(detail_line(
                "Node masks",
                format!("{} node(s) masked", summary.masked_nodes),
                warn_style(),
                inner_w,
            ));
        }
    } else {
        lines.push(detail_line(
            "Runtime",
            "not generated".into(),
            muted(),
            inner_w,
        ));
    }
    let host = match cfg.proxy.bind_address.as_str() {
        "*" => "0.0.0.0",
        other => other,
    };
    let allow_lan = st.active_allow_lan.unwrap_or(st.allow_lan);
    let port = st.active_mixed_port.unwrap_or(st.mixed_port);
    lines.push(detail_line(
        "Mixed proxy",
        format!(
            "{host}:{port}  {}",
            if allow_lan {
                "allow-lan"
            } else {
                "localhost only"
            }
        ),
        Style::default(),
        inner_w,
    ));
    let api = st
        .api_version
        .clone()
        .filter(|v| !v.is_empty())
        .map(|v| format!("{} · API {v}", cfg.proxy.controller))
        .unwrap_or_else(|| cfg.proxy.controller.clone());
    lines.push(detail_line("Controller", api, Style::default(), inner_w));
    let core_text = match (&st.core_path, &st.core_error) {
        (Some(path), _) => path.display().to_string(),
        (None, Some(err)) => format!("unavailable: {err}"),
        _ => "not found".to_string(),
    };
    lines.push(detail_line("Core binary", core_text, muted(), inner_w));
    let present = st.geo.iter().filter(|g| g.exists).count();
    let missing = st.geo.len().saturating_sub(present);
    let geo_text = if st.geo.is_empty() {
        "unknown".to_string()
    } else if present == 0 {
        format!("{missing} missing")
    } else if missing == 0 {
        format!("{present}/{} present", st.geo.len())
    } else {
        format!("{present}/{} present · {missing} missing", st.geo.len())
    };
    lines.push(detail_line(
        "Geo data",
        geo_text,
        if missing > 0 {
            warn_style()
        } else {
            Style::default()
        },
        inner_w,
    ));
    for geo in &st.geo {
        let (detail, style) = if geo.exists {
            (
                format!(
                    "{} · {}",
                    crate::util::human_size(geo.size),
                    crate::util::format_time_short(geo.updated_at)
                ),
                muted(),
            )
        } else {
            ("missing".to_string(), warn_style())
        };
        lines.push(detail_line(
            &format!("  {}", geo.filename),
            detail,
            style,
            inner_w,
        ));
    }
    lines.push(detail_line(
        "Proxy URL",
        st.system_proxy.proxy_url.clone(),
        muted(),
        inner_w,
    ));

    let max_scroll = lines.len().saturating_sub(inner_h);
    let scroll = scroll.min(max_scroll);
    app.modal = Some(Modal::Details { scroll });
    frame.render_widget(Clear, rect);
    add_hit(app, rect, rect, HitAction::ModalBody);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent())
        .title(Span::styled(" ⓘ Details ", label()))
        .title_bottom(
            Line::from(Span::styled(" j/k scroll · [✕ Close] ", muted()))
                .alignment(Alignment::Right),
        );
    let visible: Vec<Line> = lines.into_iter().skip(scroll).take(inner_h).collect();
    frame.render_widget(Paragraph::new(Text::from(visible)).block(block), rect);
    let close_width = UnicodeWidthStr::width("[✕ Close]") as u16;
    add_hit(
        app,
        rect,
        Rect::new(
            rect.right() - close_width - 2,
            rect.bottom() - 1,
            close_width,
            1,
        ),
        HitAction::ModalCancel,
    );
}

fn draw_help(frame: &mut Frame, area: Rect, scroll: usize, app: &mut App) {
    let width = 86.min(area.width.saturating_sub(4)).max(40);
    let height = 26.min(area.height.saturating_sub(2)).max(8);
    let rect = popup_rect(area, width, height);
    frame.render_widget(Clear, rect);
    let inner_h = rect.height.saturating_sub(2) as usize;
    let max_scroll = HELP_ENTRIES.len().saturating_sub(inner_h);
    let scroll = scroll.min(max_scroll);
    app.modal = Some(Modal::Help { scroll });
    add_hit(app, rect, rect, HitAction::ModalBody);
    let key_width = 22usize;
    // borders(2) + leading space(1) + key_width + gap(2)
    let desc_width = (rect.width as usize).saturating_sub(key_width + 5);
    let mut lines: Vec<Line> = Vec::new();
    for (key, desc) in HELP_ENTRIES.iter().skip(scroll).take(inner_h) {
        if desc.is_empty() {
            lines.push(Line::from(Span::styled(format!(" {key}"), label())));
        } else {
            let key = fit_display(key, key_width);
            let pad = key_width.saturating_sub(UnicodeWidthStr::width(key.as_str()));
            let desc = fit_display(desc, desc_width);
            lines.push(Line::from(vec![
                Span::raw(" "),
                Span::styled(key, Style::new().fg(WARN)),
                Span::raw(" ".repeat(pad + 2)),
                Span::raw(desc),
            ]));
        }
    }
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent())
        .title(Span::styled(" ? Help ", label()))
        .title_bottom(
            Line::from(Span::styled(" j/k scroll · [✕ Close] ", muted()))
                .alignment(Alignment::Right),
        );
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), rect);
    let close_width = UnicodeWidthStr::width("[✕ Close]") as u16;
    add_hit(
        app,
        rect,
        Rect::new(
            rect.right() - close_width - 2,
            rect.bottom() - 1,
            close_width,
            1,
        ),
        HitAction::ModalCancel,
    );
}

fn draw_node_editor(
    frame: &mut Frame,
    area: Rect,
    editor: &crate::tui::app::NodeEditor,
    app: &mut App,
) {
    let width = 88.min(area.width.saturating_sub(4)).max(40);
    let height = 22.min(area.height.saturating_sub(2)).max(10);
    let rect = popup_rect(area, width, height);
    frame.render_widget(Clear, rect);
    add_hit(app, rect, rect, HitAction::ModalBody);
    frame.render_widget(panel("✎ Node masks"), rect);
    let inner = inner_rect(rect);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let toolbar = toolbar_line(
        app,
        inner,
        inner.x,
        inner.y,
        &[
            ("✓ Apply", HitAction::NodeEditorApply),
            ("✕ Cancel", HitAction::ModalCancel),
        ],
    );
    frame.render_widget(
        Paragraph::new(toolbar),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if inner.height < 2 {
        return;
    }
    let masked = editor.entries.iter().filter(|e| e.masked).count();
    let changed = editor
        .entries
        .iter()
        .filter(|e| e.masked != e.was_masked)
        .count();
    let info = format!(
        "  {} masked · {} changed · Space/Enter toggles · nodes stay in the subscription",
        masked, changed
    );
    frame.render_widget(
        Paragraph::new(Span::styled(
            fit_display(&info, inner.width as usize),
            muted(),
        )),
        Rect::new(inner.x, inner.y + 1, inner.width, 1),
    );
    let list_h = inner.height.saturating_sub(2);
    if list_h == 0 {
        return;
    }
    let list_rect = Rect::new(inner.x, inner.y + 2, inner.width, list_h);
    let count = editor.entries.len();
    if count == 0 {
        frame.render_widget(
            Paragraph::new("  This subscription has no editable nodes.").style(muted()),
            list_rect,
        );
        return;
    }
    let rows = list_h as usize;
    let selected = editor.selected.min(count - 1);
    let offset = if count <= rows {
        0
    } else {
        selected
            .saturating_sub(rows / 2)
            .min(count.saturating_sub(rows))
    };
    let items: Vec<ListItem> = editor.entries[offset..]
        .iter()
        .take(rows)
        .map(|entry| {
            let (marker, marker_style) = if entry.masked {
                ("⊘ ", warn_style())
            } else {
                ("● ", ok_style())
            };
            let mut spans = vec![
                Span::raw(" "),
                Span::styled(marker, marker_style),
                Span::styled(
                    entry.name.clone(),
                    if entry.masked {
                        muted()
                    } else {
                        Style::new().add_modifier(Modifier::BOLD)
                    },
                ),
            ];
            if !entry.kind.is_empty() && entry.kind != "masked" {
                spans.push(Span::styled(format!(" [{}]", entry.kind), muted()));
            }
            if entry.masked {
                spans.push(Span::styled("  masked", warn_style()));
            }
            ListItem::new(Line::from(spans))
        })
        .collect();
    let mut state = ratatui::widgets::ListState::default().with_selected(Some(selected - offset));
    let list = List::new(items).highlight_style(highlight());
    frame.render_stateful_widget(list, list_rect, &mut state);
    register_row_hits(app, list_rect, offset, count, HitAction::NodeEditorRow);
}

#[allow(clippy::too_many_arguments)]
fn draw_confirm(
    frame: &mut Frame,
    area: Rect,
    title: &str,
    message: &str,
    action: &ConfirmAction,
    confirm_focused: bool,
    app: &mut App,
) {
    let rect = popup_rect(area, 68, 8);
    let ConfirmAction::DeleteSub { .. } = action;
    let confirm_label = "✓ Delete";
    let inner = rect.inner(Margin::new(2, 1));
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(3), Constraint::Length(1)])
        .split(inner);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(WARN))
        .title(Span::styled(format!(" ✕ {title} "), warn_style()));
    frame.render_widget(Clear, rect);
    frame.render_widget(
        Paragraph::new(format!("  {message}"))
            .wrap(Wrap { trim: false })
            .block(block),
        rect,
    );

    let cancel_style = if confirm_focused {
        Style::new().fg(WARN).add_modifier(Modifier::BOLD)
    } else {
        highlight()
    };
    let confirm_style = if confirm_focused {
        Style::new()
            .fg(Color::Black)
            .bg(WARN)
            .add_modifier(Modifier::BOLD)
    } else {
        warn_style()
    };
    let cancel_text = "[✕ Cancel]";
    let confirm_text = format!("[{confirm_label}]");
    let cancel_w = UnicodeWidthStr::width(cancel_text) as u16;
    let confirm_w = UnicodeWidthStr::width(confirm_text.as_str()) as u16;
    let gap = 3u16;
    let row = rows[1];
    let total = cancel_w + gap + confirm_w;
    let start_x = row.x + row.width.saturating_sub(total) / 2;
    add_hit(
        app,
        rect,
        Rect::new(start_x, row.y, cancel_w, 1),
        HitAction::ModalCancel,
    );
    add_hit(
        app,
        rect,
        Rect::new(start_x + cancel_w + gap, row.y, confirm_w, 1),
        HitAction::ModalConfirm,
    );
    let lead = start_x.saturating_sub(row.x) as usize;
    let buttons = Line::from(vec![
        Span::raw(" ".repeat(lead)),
        Span::styled(cancel_text, cancel_style),
        Span::raw("   "),
        Span::styled(confirm_text, confirm_style),
    ]);
    frame.render_widget(Paragraph::new(buttons), row);
}

fn input_line(input: &TextInput, focused: bool, max_width: usize) -> Line<'static> {
    let budget = max_width.saturating_sub(4);
    let (text, cursor, skipped) = input.window(budget, focused);
    let chars: Vec<char> = text.chars().collect();
    let mut spans: Vec<Span<'static>> = Vec::new();
    spans.push(Span::styled(
        if focused { " › " } else { "   " },
        if focused { accent() } else { muted() },
    ));
    if skipped {
        spans.push(Span::styled("…", muted()));
    }
    if focused {
        let cur = cursor.min(chars.len());
        let before: String = chars[..cur].iter().collect();
        let at: String = chars
            .get(cur)
            .map(|c| c.to_string())
            .unwrap_or_else(|| " ".to_string());
        let after: String = if cur < chars.len() {
            chars[cur + 1..].iter().collect()
        } else {
            String::new()
        };
        spans.push(Span::raw(before));
        spans.push(Span::styled(
            at,
            Style::new()
                .fg(Color::Black)
                .bg(ACCENT)
                .add_modifier(Modifier::BOLD),
        ));
        spans.push(Span::raw(after));
    } else {
        spans.push(Span::raw(text));
    }
    Line::from(spans)
}

fn field_label(text: &str, focused: bool) -> Line<'static> {
    Line::from(vec![
        Span::raw(" "),
        Span::styled(
            text.to_string(),
            if focused {
                Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)
            } else {
                muted()
            },
        ),
        if focused {
            Span::styled("  ◂ editing", accent())
        } else {
            Span::raw("")
        },
    ])
}

fn button_primary_style() -> Style {
    Style::new()
        .fg(Color::Black)
        .bg(ACCENT)
        .add_modifier(Modifier::BOLD)
}

fn button_secondary_style() -> Style {
    Style::new().fg(WARN).add_modifier(Modifier::BOLD)
}

/// Build the primary/cancel button row for a modal form and register hit areas.
fn form_buttons_line(
    primary_label: &str,
    hint: &str,
    app: &mut App,
    rect: Rect,
    inner_x: u16,
    row_y: u16,
) -> Line<'static> {
    let primary = format!("[{primary_label}]");
    let cancel = "[✕ Cancel]";
    let primary_w = UnicodeWidthStr::width(primary.as_str()) as u16;
    let cancel_w = UnicodeWidthStr::width(cancel) as u16;
    add_hit(
        app,
        rect,
        Rect::new(inner_x, row_y, primary_w, 1),
        HitAction::ModalSubmit,
    );
    add_hit(
        app,
        rect,
        Rect::new(inner_x.saturating_add(primary_w + 2), row_y, cancel_w, 1),
        HitAction::ModalCancel,
    );
    Line::from(vec![
        Span::styled(primary, button_primary_style()),
        Span::raw("  "),
        Span::styled(cancel, button_secondary_style()),
        Span::styled(format!("   {hint}"), muted()),
    ])
}

#[allow(clippy::vec_init_then_push)]
fn draw_sub_form(frame: &mut Frame, area: Rect, form: &crate::tui::app::SubForm, app: &mut App) {
    let width = 80.min(area.width.saturating_sub(4));
    let rect = popup_rect(area, width, 13);
    frame.render_widget(Clear, rect);
    let max_input = rect.width.saturating_sub(2) as usize;
    let inner = inner_rect(rect);
    let inner_x = inner.x;
    let inner_y = inner.y;
    add_hit(
        app,
        rect,
        Rect::new(inner_x, inner_y, inner.width, 2),
        HitAction::ModalFocus(0),
    );
    add_hit(
        app,
        rect,
        Rect::new(inner_x, inner_y.saturating_add(3), inner.width, 2),
        HitAction::ModalFocus(1),
    );
    add_hit(
        app,
        rect,
        Rect::new(inner_x, inner_y + 6, inner.width, 1),
        HitAction::ToggleAutoUpdate,
    );
    add_hit(
        app,
        rect,
        Rect::new(inner_x, inner_y + 7, inner.width, 2),
        HitAction::ModalFocus(3),
    );
    let title = match form.mode {
        SubFormMode::Add => " ⊕ Add subscription ",
        SubFormMode::Edit { .. } => " ✎ Edit subscription ",
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(field_label(
        match form.mode {
            SubFormMode::Add => "Name (optional — derived from URL when empty)",
            SubFormMode::Edit { .. } => "Name",
        },
        form.focus == 0,
    ));
    lines.push(input_line(&form.name, form.focus == 0, max_input));
    lines.push(Line::default());
    lines.push(field_label(
        match form.mode {
            SubFormMode::Add => "Subscription URL (https://, http:// or file:///)",
            SubFormMode::Edit { .. } => "Subscription URL (changing it re-downloads)",
        },
        form.focus == 1,
    ));
    lines.push(input_line(&form.url, form.focus == 1, max_input));
    lines.push(Line::default());
    let switch = if form.auto_enabled {
        "[● ON ]"
    } else {
        "[○ OFF]"
    };
    lines.push(Line::from(vec![
        Span::styled(
            " Auto-update  ",
            if form.focus == 2 { label() } else { muted() },
        ),
        Span::styled(
            switch,
            if form.focus == 2 {
                button_primary_style()
            } else if form.auto_enabled {
                ok_style()
            } else {
                muted()
            },
        ),
        Span::styled("  Space to toggle", muted()),
    ]));
    lines.push(field_label(
        "Minutes (e.g. 360) or daily HH:MM (local)",
        form.focus == 3,
    ));
    lines.push(input_line(&form.schedule, form.focus == 3, max_input));
    if let Some(err) = &form.error {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("✖ {}", fit_display(err, max_input.saturating_sub(3))),
                err_style(),
            ),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            " Auto-update runs while the core is running.",
            muted(),
        )));
    }
    lines.push(form_buttons_line(
        "✓ Save",
        "Tab next · Enter save · Esc cancel",
        app,
        rect,
        inner_x,
        inner_y.saturating_add(10),
    ));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent())
        .title(Span::styled(title, label()));
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), rect);
}

#[allow(clippy::vec_init_then_push)]
fn draw_test_form(frame: &mut Frame, area: Rect, form: &crate::tui::app::TestForm, app: &mut App) {
    let width = 76.min(area.width.saturating_sub(4));
    let rect = popup_rect(area, width, 10);
    frame.render_widget(Clear, rect);
    let max_input = rect.width.saturating_sub(2) as usize;
    let inner = inner_rect(rect);
    add_hit(
        app,
        rect,
        Rect::new(inner.x, inner.y, inner.width, 2),
        HitAction::ModalFocus(0),
    );
    add_hit(
        app,
        rect,
        Rect::new(inner.x, inner.y.saturating_add(3), inner.width, 2),
        HitAction::ModalFocus(1),
    );
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(field_label(
        "Test URL (HTTP 204 endpoint recommended)",
        form.focus == 0,
    ));
    lines.push(input_line(&form.url, form.focus == 0, max_input));
    lines.push(Line::default());
    lines.push(field_label(
        "Timeout in milliseconds (100-60000)",
        form.focus == 1,
    ));
    lines.push(input_line(&form.timeout, form.focus == 1, max_input));
    lines.push(Line::default());
    if let Some(err) = &form.error {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled(
                format!("✖ {}", fit_display(err, max_input.saturating_sub(3))),
                err_style(),
            ),
        ]));
    } else {
        lines.push(Line::from(Span::styled(
            " All nodes in the current group are tested with these settings (one-off).",
            muted(),
        )));
    }
    lines.push(form_buttons_line(
        "▶ Run test",
        "Tab next · Enter run test · Esc cancel",
        app,
        rect,
        inner.x,
        inner.y.saturating_add(7),
    ));
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(accent())
        .title(Span::styled(" ▶ Custom speed test ", label()));
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), rect);
}
