//! Subscriptions: compact/list panel on the main dashboard and the floating
//! manager overlay.

use super::*;

fn subscription_item(
    app: &App,
    sub: &crate::subscriptions::Subscription,
    inner_width: usize,
) -> ListItem<'static> {
    let active = app.subs.active.as_deref() == Some(sub.id.as_str());
    let marker = if active { "●" } else { "○" };
    let marker_style = if active { ok_style() } else { muted() };
    let auto = if app.subs_overlay {
        format!("Auto {}  ", sub.auto_update)
    } else {
        String::new()
    };
    let head_w = 3
        + UnicodeWidthStr::width(sub.name.as_str())
        + 2
        + 2
        + sub.id.len()
        + 2
        + 16
        + 2
        + auto.len();
    let url_budget = inner_width.saturating_sub(head_w);
    let url_text = if url_budget >= 8 {
        fit_display(&sub.url, url_budget)
    } else {
        String::new()
    };
    let line = Line::from(vec![
        Span::styled(format!(" {marker} "), marker_style),
        Span::styled(
            format!("{}  ", sub.name),
            Style::new().add_modifier(if active {
                Modifier::BOLD
            } else {
                Modifier::empty()
            }),
        ),
        Span::styled(
            auto,
            if sub.auto_update.enabled {
                ok_style()
            } else {
                muted()
            },
        ),
        Span::styled(format!("[{}]  ", sub.id), muted()),
        Span::styled(
            format!("{}  ", crate::util::format_time_short(sub.updated_at)),
            muted(),
        ),
        Span::styled(url_text, muted()),
    ]);
    ListItem::new(line)
}

fn current_node_text(app: &App, budget: usize) -> String {
    let Some(group) = app.groups.first() else {
        return "core stopped / no groups".to_string();
    };
    let now = group
        .now
        .clone()
        .filter(|now| !now.trim().is_empty())
        .unwrap_or_else(|| "-".to_string());
    fit_display(&format!("{} → {now}", group.name), budget)
}

pub(super) fn draw_main_subscriptions(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let manage = " [≡ Manage] ";
    let details = " [ⓘ Details] ";
    let manage_w = UnicodeWidthStr::width(manage) as u16;
    let details_w = UnicodeWidthStr::width(details) as u16;
    let show_details = area.width >= manage_w + details_w + 19;
    let title_line = if show_details {
        Line::from(vec![
            Span::styled(manage, label()),
            Span::styled(details, label()),
        ])
        .alignment(Alignment::Right)
    } else {
        Line::from(Span::styled(manage, label())).alignment(Alignment::Right)
    };
    let block = panel("▤ Subscriptions").title_top(title_line);
    if area.width > manage_w + 14 {
        let buttons_w = if show_details {
            manage_w + details_w
        } else {
            manage_w
        };
        let x = area.x + area.width.saturating_sub(buttons_w + 1);
        add_hit(
            app,
            area,
            Rect::new(x, area.y, manage_w, 1),
            HitAction::OpenSubscriptions,
        );
        if show_details {
            add_hit(
                app,
                area,
                Rect::new(x + manage_w, area.y, details_w, 1),
                HitAction::OpenDetails,
            );
        }
    }
    let inner = inner_rect(area);
    if inner.width == 0 || inner.height == 0 {
        frame.render_widget(block, area);
        return;
    }
    let count = app.subs.subscriptions.len();
    if area.height >= 7 {
        if count == 0 {
            frame.render_widget(
                Paragraph::new(vec![
                    Line::default(),
                    Line::from(Span::styled(
                        "  No subscriptions yet.",
                        Style::new().add_modifier(Modifier::BOLD),
                    )),
                    Line::from("  Press S or click [≡ Manage] to add one."),
                ])
                .block(block),
                area,
            );
            return;
        }
        let inner_width = inner.width as usize;
        let items: Vec<ListItem> = app
            .subs
            .subscriptions
            .iter()
            .map(|sub| subscription_item(app, sub, inner_width))
            .collect();
        app.subs_list.select(Some(app.selected_sub.min(count - 1)));
        let list = List::new(items).block(block).highlight_style(highlight());
        frame.render_stateful_widget(list, area, &mut app.subs_list);
        let offset = app.subs_list.offset();
        register_list_hits(app, area, offset, count, HitAction::SubscriptionRow);
        return;
    }

    // Compact summary for shorter layouts.
    let inner_w = inner.width as usize;
    let budget = inner_w.saturating_sub(13);
    let mut lines: Vec<Line<'static>> = Vec::new();
    match app.subs.active() {
        Some(sub) => lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Active ", label()),
            Span::styled(
                fit_display(&format!("{} [{}]", sub.name, sub.id), budget),
                Style::new().add_modifier(Modifier::BOLD),
            ),
        ])),
        None => lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Active ", label()),
            Span::styled(fit_display("none — press S to add", budget), warn_style()),
        ])),
    }
    if inner.height >= 2 {
        let runtime = if let Some(err) = &app.status.runtime_error {
            format!("error: {err}")
        } else if let Some(summary) = &app.status.runtime_summary {
            format!(
                "{} rules · {} groups",
                summary.total_rules,
                summary.groups.len()
            )
        } else {
            "not generated".to_string()
        };
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Runtime ", label()),
            Span::raw(fit_display(&runtime, budget)),
        ]));
    }
    if inner.height >= 3 {
        lines.push(Line::from(vec![
            Span::raw(" "),
            Span::styled("Proxy ", label()),
            Span::raw(current_node_text(app, budget)),
        ]));
    }
    frame.render_widget(Paragraph::new(Text::from(lines)).block(block), area);
}

pub(super) fn draw_subscriptions_overlay(frame: &mut Frame, area: Rect, app: &mut App) {
    let width = 88.min(area.width.saturating_sub(4)).max(40);
    let height = 20.min(area.height.saturating_sub(2)).max(10);
    let rect = popup_rect(area, width, height);
    frame.render_widget(Clear, rect);
    add_hit(app, rect, rect, HitAction::ModalBody);
    let count = app.subs.subscriptions.len();
    frame.render_widget(panel(format!("▤ Subscriptions ({count})")), rect);
    let inner = inner_rect(rect);
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let one_row = inner.width >= 71;
    let toolbar_rows = if one_row { 1 } else { 2 };
    let mut row_y = inner.y;
    if one_row {
        let buttons = [
            ("⊕ Add", HitAction::SubAdd),
            ("✎ Edit", HitAction::SubEdit),
            ("✓ Use", HitAction::SubUse),
            ("↻ Update", HitAction::SubUpdate),
            ("↻ All", HitAction::SubUpdateAll),
            ("✕ Delete", HitAction::SubDelete),
            ("✕ Close", HitAction::CloseSubscriptions),
        ];
        let line = toolbar_line(app, inner, inner.x, row_y, &buttons);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, row_y, inner.width, 1),
        );
        row_y = row_y.saturating_add(1);
    } else {
        let buttons_a = [
            ("⊕ Add", HitAction::SubAdd),
            ("✎ Edit", HitAction::SubEdit),
            ("✓ Use", HitAction::SubUse),
            ("✕ Delete", HitAction::SubDelete),
        ];
        let line = toolbar_line(app, inner, inner.x, row_y, &buttons_a);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, row_y, inner.width, 1),
        );
        row_y = row_y.saturating_add(1);
        let buttons_b = [
            ("↻ Update", HitAction::SubUpdate),
            ("↻ All", HitAction::SubUpdateAll),
            ("✕ Close", HitAction::CloseSubscriptions),
        ];
        let line = toolbar_line(app, inner, inner.x, row_y, &buttons_b);
        frame.render_widget(
            Paragraph::new(line),
            Rect::new(inner.x, row_y, inner.width, 1),
        );
        row_y = row_y.saturating_add(1);
    }
    let list_height = inner
        .height
        .saturating_sub(toolbar_rows)
        .min(inner.y.saturating_add(inner.height).saturating_sub(row_y));
    let list_rect = Rect::new(inner.x, row_y, inner.width, list_height);
    if list_height == 0 {
        return;
    }
    if count == 0 {
        let lines = vec![
            Line::default(),
            Line::from(Span::styled(
                "  No subscriptions yet.",
                Style::new().add_modifier(Modifier::BOLD),
            )),
            Line::default(),
            Line::from("  Press n or click [⊕ Add] to add one (name optional + URL)."),
            Line::from(Span::styled(
                "  URL: https://, http:// or file:///absolute/path.yaml",
                muted(),
            )),
            Line::default(),
            Line::from("  Clash YAML, base64 YAML, URI lists and SIP008 JSON are supported."),
        ];
        frame.render_widget(
            Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false }),
            list_rect,
        );
        return;
    }
    let inner_width = list_rect.width as usize;
    let items: Vec<ListItem> = app
        .subs
        .subscriptions
        .iter()
        .map(|sub| subscription_item(app, sub, inner_width))
        .collect();
    app.subs_list.select(Some(app.selected_sub.min(count - 1)));
    let list = List::new(items).highlight_style(highlight());
    frame.render_stateful_widget(list, list_rect, &mut app.subs_list);
    let offset = app.subs_list.offset();
    register_row_hits(app, list_rect, offset, count, HitAction::SubscriptionRow);
}
