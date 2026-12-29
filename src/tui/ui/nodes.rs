//! Inline Nodes panel: group selector, test toolbar and clickable node list.

use super::*;

pub(super) fn draw_nodes_panel(frame: &mut Frame, area: Rect, app: &mut App) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let edit = " [✎ Edit] ";
    let edit_w = UnicodeWidthStr::width(edit) as u16;
    let block = panel("◇ Nodes")
        .title_top(Line::from(Span::styled(edit, label())).alignment(Alignment::Right));
    if area.width > edit_w + 14 {
        add_hit(
            app,
            area,
            Rect::new(
                area.x + area.width.saturating_sub(edit_w + 1),
                area.y,
                edit_w,
                1,
            ),
            HitAction::OpenNodeEditor,
        );
    }
    let inner = inner_rect(area);
    if inner.width == 0 || inner.height == 0 {
        frame.render_widget(block, area);
        return;
    }
    let Some(_) = app.current_group() else {
        frame.render_widget(block, area);
        let message = if app.subs.active().is_none() {
            "No active subscription.\nPress S to manage subscriptions, then start the core with s."
        } else if !app.status.running {
            "Core is not running.\nPress s (or click the Core switch) to start it."
        } else {
            "No proxy groups were found in the active subscription."
        };
        frame.render_widget(
            Paragraph::new(message)
                .wrap(Wrap { trim: true })
                .style(muted()),
            inner,
        );
        return;
    };

    frame.render_widget(block, area);

    // Group selector row at the top of the panel.
    let (group_line, name_w) = {
        let g = app.current_group().expect("group checked above");
        let name_budget = inner.width.saturating_sub(12).max(4) as usize;
        let name = fit_display(&g.name, name_budget);
        let name_w = UnicodeWidthStr::width(name.as_str()) as u16;
        let idx = app.selected_group + 1;
        let total = app.groups.len();
        let suffix_full = format!(
            "  [{idx}/{total}]  {} · current: {}  ·  mode: {}{}",
            g.kind,
            g.now.clone().unwrap_or_else(|| "-".into()),
            app.cfg.proxy.mode,
            if g.kind.eq_ignore_ascii_case("Selector") {
                "  ·  Enter/click selects"
            } else {
                "  ·  automatic group"
            }
        );
        let prefix_w = 5usize + name_w as usize;
        let suffix = fit_display(
            &suffix_full,
            (inner.width as usize).saturating_sub(prefix_w),
        );
        let spans = vec![
            Span::raw(" "),
            Span::styled("‹ ", accent()),
            Span::styled(name, Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)),
            Span::styled(" ›", accent()),
            Span::styled(suffix, muted()),
        ];
        (Line::from(spans), name_w)
    };
    let group_y = inner.y;
    frame.render_widget(
        Paragraph::new(group_line),
        Rect::new(inner.x, group_y, inner.width, 1),
    );
    add_hit(
        app,
        inner,
        Rect::new(inner.x + 1, group_y, 2, 1),
        HitAction::ProxyPrevGroup,
    );
    add_hit(
        app,
        inner,
        Rect::new(inner.x + 3 + name_w, group_y, 2, 1),
        HitAction::ProxyNextGroup,
    );

    let toolbar_h = if inner.height >= 5 { 1 } else { 0 };
    let list_top = group_y.saturating_add(1);
    let list_height = inner.height.saturating_sub(1).saturating_sub(toolbar_h);
    let list_rect = Rect::new(inner.x, list_top, inner.width, list_height);

    if toolbar_h > 0 {
        let toolbar_y = list_top.saturating_add(list_height);
        let row = Rect::new(inner.x, toolbar_y, inner.width, 1);
        let buttons = [
            ("▶ Test node", HitAction::ProxyTestNode),
            ("▶ Test all", HitAction::ProxyTestAll),
            ("✎ Custom test", HitAction::ProxyTestCustom),
        ];
        let line = toolbar_line(app, inner, inner.x, toolbar_y, &buttons);
        frame.render_widget(Paragraph::new(line), row);
    }

    let Some(grp) = app.current_group() else {
        return;
    };
    if list_height == 0 {
        return;
    }
    let count = grp.nodes.len();
    if count == 0 {
        frame.render_widget(
            Paragraph::new("This group has no nodes.").style(muted()),
            list_rect,
        );
        return;
    }

    let rows = list_height as usize;
    let selected = app.selected_node.min(count - 1);
    let mut offset = app.nodes_list.offset().min(count.saturating_sub(rows));
    if selected < offset {
        offset = selected;
    }
    if rows > 0 && selected >= offset + rows {
        offset = selected + 1 - rows;
    }
    offset = offset.min(count.saturating_sub(rows));

    let inner_width = list_rect.width as usize;
    let items: Vec<ListItem> = grp.nodes[offset..]
        .iter()
        .take(rows)
        .map(|node| {
            let (delay_text, delay_style) = delay_display(app, node);
            let delay_w = UnicodeWidthStr::width(delay_text.as_str());
            let marker = if node.selected { "●" } else { "○" };
            let mut left = format!(" {marker} {} ", node.name);
            if !node.kind.is_empty() {
                left.push_str(&format!("[{}] ", node.kind));
            }
            let max_left = inner_width.saturating_sub(delay_w + 2);
            let left = fit_display(&left, max_left.max(8));
            let left_w = UnicodeWidthStr::width(left.as_str());
            let pad = inner_width.saturating_sub(left_w + delay_w + 1);
            let line = Line::from(vec![
                Span::styled(
                    left,
                    Style::new().add_modifier(if node.selected {
                        Modifier::BOLD
                    } else {
                        Modifier::empty()
                    }),
                ),
                Span::raw(" ".repeat(pad)),
                Span::styled(delay_text, delay_style),
                Span::raw(" "),
            ]);
            ListItem::new(line)
        })
        .collect();
    app.nodes_list.select(Some(selected));
    *app.nodes_list.offset_mut() = offset;
    let mut visible = ratatui::widgets::ListState::default().with_selected(Some(selected - offset));
    let list = List::new(items).highlight_style(highlight());
    frame.render_stateful_widget(list, list_rect, &mut visible);
    register_row_hits(app, list_rect, offset, count, HitAction::ProxyNode);
}

fn delay_display(app: &App, node: &crate::engine::NodeView) -> (String, Style) {
    if let Some(outcome) = app.delay_cache.get(&node.name) {
        return match outcome {
            DelayOutcome::Ok { delay_ms } => {
                let style = if *delay_ms <= 300 {
                    ok_style()
                } else if *delay_ms <= 800 {
                    warn_style()
                } else {
                    err_style()
                };
                (format!("{delay_ms} ms"), style)
            }
            DelayOutcome::Timeout => ("timeout".to_string(), err_style()),
            DelayOutcome::Failed { .. } => ("failed".to_string(), err_style()),
        };
    }
    match node.delay {
        Some(d) => {
            let style = if d <= 300 {
                ok_style()
            } else if d <= 800 {
                warn_style()
            } else {
                err_style()
            };
            (format!("{d} ms"), style)
        }
        None => ("-".to_string(), muted()),
    }
}
