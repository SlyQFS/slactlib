use super::{App, Base, GameReview, Guard, View, HOME_ACTIONS};
use ratatui::{
    layout::{Constraint, Direction, Layout, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span, Text},
    widgets::{Block, BorderType, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap},
    Frame,
};

fn visible(name: &str) -> String {
    slactlib::doctor::safe_name(name)
}

fn accent(app: &App) -> Style {
    if app.color {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    }
}
fn muted(app: &App) -> Style {
    if app.color {
        Style::default().fg(Color::Gray)
    } else {
        Style::default()
    }
}
fn warning(app: &App) -> Style {
    if app.color {
        Style::default()
            .fg(Color::Yellow)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    }
}
fn focus(app: &App) -> Style {
    let s = Style::default().add_modifier(Modifier::BOLD);
    if app.color {
        s.fg(Color::Black).bg(Color::Cyan)
    } else {
        s.add_modifier(Modifier::REVERSED)
    }
}
fn panel<'a>(app: &App, title: &'a str, active: bool) -> Block<'a> {
    Block::default()
        .title(format!(" {title} "))
        .borders(Borders::TOP)
        .border_type(BorderType::Plain)
        .border_style(if active { accent(app) } else { muted(app) })
        .title_style(if active { accent(app) } else { muted(app) })
}
fn paragraph(f: &mut Frame, area: Rect, block: Block<'_>, text: impl Into<Text<'static>>) {
    f.render_widget(
        Paragraph::new(text).block(block).wrap(Wrap { trim: false }),
        area,
    );
}
fn list(
    f: &mut Frame,
    app: &App,
    area: Rect,
    title: &str,
    items: Vec<ListItem<'static>>,
    index: usize,
) {
    let empty = items.is_empty();
    let mut state = ListState::default().with_selected((!empty).then_some(index));
    let widget = List::new(items)
        .block(panel(app, title, true))
        .highlight_symbol("> ")
        .highlight_style(focus(app));
    f.render_stateful_widget(widget, area, &mut state);
}
fn columns(area: Rect) -> (Rect, Rect) {
    let parts = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage(58),
            Constraint::Length(1),
            Constraint::Min(0),
        ])
        .split(area);
    (parts[0], parts[2])
}
fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = area.width.min(width);
    let h = area.height.min(height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}
fn home(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = columns(area);
    let items = HOME_ACTIONS
        .iter()
        .map(|action| ListItem::new(action.label()))
        .collect();
    list(f, app, left, "Setup", items, app.index);
    let mapping = app.settings.effective_mappings();
    let desktop = match mapping.desktop {
        slactlib::config::DesktopTarget::Follow => "Follow LACT".into(),
        slactlib::config::DesktopTarget::Named(name) => visible(&name),
    };
    let work = if app.settings.work_enabled {
        mapping
            .work
            .as_deref()
            .map(visible)
            .unwrap_or_else(|| "Not mapped".into())
    } else {
        "Off".into()
    };
    let lines = vec![
        Line::from(vec![
            Span::styled("GAME     ", accent(app)),
            Span::raw(visible(&mapping.game)),
        ]),
        Line::from(vec![
            Span::styled("DESKTOP  ", muted(app)),
            Span::raw(desktop),
        ]),
        Line::from(vec![Span::styled("WORK     ", muted(app)), Span::raw(work)]),
        Line::from(""),
        Line::from(format!(
            "Steam: {}",
            if app.settings.steam { "On" } else { "Off" }
        )),
        Line::from(format!("Manual games: {}", app.settings.games.len())),
        Line::from(format!(
            "New profiles: {}",
            match app.base {
                Some(Base::Empty) => "Empty",
                Some(Base::Default) => "Default",
                None => "Choose base",
            }
        )),
        Line::from(Span::styled("GAME > WORK > DESKTOP", muted(app))),
    ];
    paragraph(f, right, panel(app, "Configured profiles", false), lines);
}

fn mappings(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = columns(area);
    let m = app.settings.effective_mappings();
    let rows = [
        (
            "DESKTOP",
            match m.desktop {
                slactlib::config::DesktopTarget::Follow => "Follow LACT".into(),
                slactlib::config::DesktopTarget::Named(n) => visible(&n),
            },
        ),
        ("GAME", visible(&m.game)),
        (
            "WORK",
            format!(
                "{}{}",
                m.work
                    .as_deref()
                    .map(visible)
                    .unwrap_or_else(|| "not mapped".into()),
                if app.settings.work_enabled {
                    ""
                } else {
                    " (off)"
                }
            ),
        ),
    ];
    let items = rows
        .into_iter()
        .map(|(role, name)| {
            ListItem::new(vec![
                Line::from(Span::styled(role, accent(app))),
                Line::from(format!("  {name}")),
            ])
        })
        .collect();
    list(f, app, left, "Profile mappings", items, app.index);
    paragraph(f, right, panel(app, "Mapping rules", false),
        "Choose an existing LACT profile for each role.\n\nFollow LACT releases the hold at idle; native rules stay in LACT.\n\nWORK is optional. Active roles must use different profiles.");
}
fn targets(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = columns(area);
    let items = app
        .filtered_choices()
        .iter()
        .map(|c| ListItem::new(visible(&c.label())))
        .collect();
    list(f, app, left, "Available targets", items, app.index);
    let names = app
        .profiles
        .as_ref()
        .map(|p| p.profiles.keys().cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let suggestions = slactlib::setup::suggest(app.role, &names)
        .iter()
        .map(|n| visible(n))
        .collect::<Vec<_>>()
        .join(", ");
    let hint = if suggestions.is_empty() {
        "No name suggestion. Choose explicitly.".into()
    } else {
        format!("Name matches: {suggestions}. Names are suggestions only; multiple matches require a choice.")
    };
    paragraph(f, right, panel(app, "Selection help", false),
        format!("{}\n\n{}\n\nSearch with /. Existing rules and hooks can affect switching; inspect them in Review.\n\n{}",
            if app.searching { format!("Search: {}_", app.query) } else { format!("Search: {}", app.query) },
            hint, app.filtered_choices().get(app.index).map(|c| c.label()).unwrap_or_default()));
}
fn doctor(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = columns(area);
    let width = usize::from(left.width.saturating_sub(3));
    let items = app
        .diagnostics
        .iter()
        .map(|line| {
            let mut text = visible(line);
            if Line::from(text.as_str()).width() > width {
                while Line::from(text.as_str()).width() >= width && !text.is_empty() {
                    text.pop();
                }
                text.push('…');
            }
            ListItem::new(text)
        })
        .collect();
    list(f, app, left, "Local findings", items, app.index);
    paragraph(
        f,
        right,
        panel(app, "Explanation", false),
        app.diagnostics
            .get(app.index)
            .cloned()
            .unwrap_or_else(|| "No findings.".into()),
    );
}
fn processes(f: &mut Frame, app: &App, area: Rect) {
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Length(3), Constraint::Min(0)])
        .split(area);
    let names = app.entries();
    let (selected, setting, enabled) = if app.view == View::Games {
        (&app.settings.games, "Steam", app.settings.steam)
    } else {
        (&app.settings.work, "WORK", app.settings.work_enabled)
    };
    let filter = if app.searching {
        format!("{}▏", app.query)
    } else if app.query.is_empty() {
        "All processes".into()
    } else {
        app.query.clone()
    };
    paragraph(
        f,
        parts[0],
        panel(app, "Filter /", app.searching),
        vec![
            Line::from(format!(
                "{}: {}  |  {} selected",
                setting,
                if enabled { "On" } else { "Off" },
                selected.len()
            )),
            Line::from(visible(&filter)),
        ],
    );
    if names.is_empty() {
        paragraph(
            f,
            parts[1],
            panel(app, "Processes", false),
            "No matching processes. Change the filter or press r to refresh.",
        );
        return;
    }
    let items = names
        .iter()
        .map(|name| {
            ListItem::new(Line::from(vec![
                Span::raw(if selected.contains(name) {
                    "[x] "
                } else {
                    "[ ] "
                }),
                Span::raw(visible(name)),
                Span::styled(
                    if app.live.contains(name) {
                        ""
                    } else {
                        " (not running)"
                    },
                    muted(app),
                ),
            ]))
        })
        .collect();
    list(f, app, parts[1], "Processes", items, app.index);
}

fn base(f: &mut Frame, app: &App, area: Rect) {
    let (left, right) = columns(area);
    let items = [
        (
            "Empty",
            if app.empty_supported {
                "No GPU entries"
            } else {
                "Not verified for this version"
            },
        ),
        ("Default", "Copy LACT baseline"),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (name, detail))| {
        let chosen = matches!(
            (i, app.base),
            (0, Some(Base::Empty)) | (1, Some(Base::Default))
        );
        ListItem::new(vec![
            Line::from(format!("{} {name}", if chosen { "[x]" } else { "[ ]" })),
            Line::from(Span::styled(format!("    {detail}"), muted(app))),
        ])
    })
    .collect();
    list(f, app, left, "Base for new profiles", items, app.index);
    let lines = vec![
        Line::from(Span::styled("Switching can reset settings.", warning(app))),
        Line::from(""),
        Line::from("Empty has no GPU entries. LACT cleanup can still reset active settings."),
        Line::from(""),
        Line::from("Default may copy existing tuning. Review and consent before applying."),
        Line::from(""),
        Line::from(Span::styled(
            "Existing profiles are never overwritten.",
            muted(app),
        )),
    ];
    paragraph(f, right, panel(app, "What this means", false), lines);
}
fn save(f: &mut Frame, app: &App, area: Rect) {
    let Some(plan) = &app.review else {
        app.save_allowed.set(false);
        paragraph(
            f,
            area,
            panel(app, "Save settings", true),
            "No save plan. Press Esc to return.",
        );
        return;
    };
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([Constraint::Min(1), Constraint::Length(3)])
        .split(area);
    let mut lines = vec![
        Line::from(Span::styled("Save this configuration?", accent(app))),
        Line::from(format!(
            "Steam: {}  |  Manual games: {}  |  WORK: {}",
            if app.settings.steam { "On" } else { "Off" },
            app.settings.games.len(),
            if app.settings.work_enabled {
                "On"
            } else {
                "Off"
            }
        )),
        Line::from(""),
    ];
    for (i, item) in plan.items.iter().enumerate() {
        if item.existing.is_some() {
            let gpu = plan
                .gpu
                .get(i)
                .and_then(Option::as_ref)
                .and_then(|v| v.as_object())
                .map(|gpus| format!("{} stored GPU entries", gpus.len()))
                .unwrap_or_else(|| "GPU data unavailable".into());
            lines.push(Line::from(format!("Reuse {} · {gpu}", visible(&item.name))));
            if let Some((rule, hook)) = plan.risks.get(i) {
                if *rule {
                    lines.push(Line::from("  Native rule may be suspended during hold."));
                }
                if *hook {
                    lines.push(Line::from(Span::styled(
                        "  Hooks may run on switch.",
                        warning(app),
                    )));
                }
            }
        } else {
            let base = if app.base == Some(Base::Default) {
                "Default"
            } else {
                "Empty"
            };
            lines.push(Line::from(format!(
                "Create {} · {base}",
                visible(&item.name)
            )));
        }
    }
    lines.push(Line::from(""));
    if app.base == Some(Base::Default) && plan.items.iter().any(|i| i.existing.is_none()) {
        lines.push(Line::from(Span::styled(
            "Default copies existing LACT baseline tuning.",
            warning(app),
        )));
    }
    lines.push(Line::from(Span::styled(
        "LACT cleanup may reset active GPU settings when switching.",
        warning(app),
    )));
    lines.push(Line::from(
        "Yes saves this plan and accepts the listed actions and risks.",
    ));
    let block = panel(app, "Confirmation", false);
    let inner = block.inner(parts[0]);
    let content = Paragraph::new(lines).wrap(Wrap { trim: true });
    let max_scroll = content
        .line_count(inner.width)
        .saturating_sub(usize::from(inner.height));
    app.save_max_scroll.set(max_scroll);
    let scroll = app.save_scroll.min(max_scroll);
    let allowed = inner.height > 0 && scroll == max_scroll;
    app.save_allowed.set(allowed);
    f.render_widget(content.scroll((scroll as u16, 0)).block(block), parts[0]);
    let mut buttons = vec![
        Span::styled(
            " No ",
            if app.index == 0 {
                focus(app)
            } else {
                Style::default()
            },
        ),
        Span::raw("  "),
        Span::styled(
            " Yes ",
            if !allowed {
                muted(app)
            } else if app.index == 1 {
                focus(app)
            } else {
                Style::default()
            },
        ),
    ];
    if !allowed {
        buttons.push(Span::styled("  Scroll down to enable Yes", warning(app)));
    }
    paragraph(
        f,
        parts[1],
        panel(app, "Save settings", true),
        Line::from(buttons),
    );
}

fn game_review(f: &mut Frame, app: &App) {
    let area = f.area();
    app.game_visible.set(area.width >= 60 && area.height >= 18);
    if !app.game_visible.get() {
        f.render_widget(
            Paragraph::new("Resize the terminal to at least 60x18. Esc/n/q cancels."),
            area,
        );
        return;
    }
    let parts = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(5),
        ])
        .split(area);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("Review GAME", accent(app)),
            Span::raw(if app.demo { "  /  DEMO" } else { "  /  Live" }),
        ]))
        .block(panel(app, "Approval review", true)),
        parts[0],
    );

    let mut lines = Vec::<Line<'static>>::new();
    let (profile, exclusive, gpu, rule) = match app.game_review.as_ref().unwrap() {
        GameReview::Live(preview) => (
            visible(&preview.profile),
            if app.settings.exclusive_approval.is_some() {
                "on (native rule disabled)"
            } else {
                "off"
            },
            preview.gpu.clone(),
            Some(if preview.rule.is_null() {
                "None".into()
            } else {
                visible(&preview.rule.to_string())
            }),
        ),
        GameReview::Demo => (
            visible(&app.settings.effective_mappings().game),
            "off",
            vec![("0000:01:00.0".into(), serde_json::json!({"power_cap": 250}))],
            None,
        ),
    };
    lines.push(Line::from(vec![
        Span::styled("Profile  ", accent(app)),
        Span::raw(profile),
    ]));
    lines.push(Line::from(vec![
        Span::styled("Exclusive  ", accent(app)),
        Span::raw(exclusive),
    ]));
    if let Some(rule) = rule {
        lines.push(Line::from(vec![
            Span::styled("Native rule  ", accent(app)),
            Span::raw(rule),
        ]));
    }
    lines.push(Line::from(Span::styled(
        "Saved GPU settings (known safe fields)",
        accent(app),
    )));
    if gpu.is_empty() {
        lines.push(Line::from("No saved GPU entries."));
    }
    for (id, fields) in gpu {
        lines.push(Line::from(Span::styled(format!("GPU {id}"), accent(app))));
        if let Some(fields) = fields.as_object() {
            if fields.is_empty() {
                lines.push(Line::from("  No known saved fields."));
            }
            for (name, value) in fields {
                let label = if name == "power_cap" {
                    "Power limit"
                } else {
                    name
                };
                let value = match value {
                    serde_json::Value::Null => "None".into(),
                    serde_json::Value::String(s) => s.clone(),
                    _ => value.to_string(),
                };
                lines.push(Line::from(vec![
                    Span::raw("  "),
                    Span::styled(format!("{label}: "), accent(app)),
                    Span::raw(visible(&value)),
                    if name == "power_cap" {
                        Span::raw(" W")
                    } else {
                        Span::raw("")
                    },
                ]));
            }
        }
    }
    lines.push(Line::from(Span::styled(
        "Local settings only. No LACT writes; hardware state is unknown.",
        muted(app),
    )));
    let block = panel(app, "", false).borders(Borders::ALL);
    let inner = block.inner(parts[1]);
    let paragraph = Paragraph::new(lines.clone()).wrap(Wrap { trim: true });
    let max_scroll = paragraph
        .line_count(inner.width)
        .saturating_sub(usize::from(inner.height));
    app.game_max_scroll.set(max_scroll);
    let scroll = app.game_scroll.min(max_scroll);
    let title = format!("Saved profile  {} / {}", scroll + 1, max_scroll + 1);
    f.render_widget(
        paragraph
            .scroll((scroll as u16, 0))
            .block(panel(app, &title, false).borders(Borders::ALL)),
        parts[1],
    );
    let footer = if app.demo {
        "Demo is simulated; local only, no LACT writes.
y approve   Esc/n/q/Ctrl+C cancel   Up/Down scroll"
    } else {
        "Stop: systemctl --user stop slactlib.service
y approve   Esc/n/q/Ctrl+C cancel   Up/Down scroll
Start: systemctl --user start slactlib.service"
    };
    f.render_widget(
        Paragraph::new(footer)
            .style(accent(app))
            .wrap(Wrap { trim: true })
            .block(panel(app, "Confirmation", true)),
        parts[2],
    );
}

fn help(f: &mut Frame, app: &App, area: Rect) {
    let text = vec![
        Line::from(Span::styled("Navigation", accent(app))),
        Line::from("Arrows / j k move. Enter opens. Space toggles. Esc goes back."),
        Line::from("? opens Help. q quits with a draft guard."),
        Line::from(Span::styled("Selection", accent(app))),
        Line::from("/ filters processes; s toggles Steam; t toggles WORK; r refreshes."),
        Line::from("WORK is optional. Turning it off keeps selections."),
        Line::from(Span::styled("Safety", warning(app))),
        Line::from("Save settings lists actions and risks. Yes saves; No cancels."),
        Line::from("Default may copy tuning. The wizard does not set GPU values."),
        Line::from("Exclusive GAME is opt-in. Stop the watcher before applying."),
        Line::from("slactlib gaming status | exclusive [--apply] | restore [--apply]"),
        Line::from("Approve changed GAME settings: slactlib gaming approve [--apply]"),
        Line::from("The native rule stays disabled until restored. Review before restore."),
        Line::from("slactlib delay [0..10] sets GAME exit delay (default 2 s)."),
        Line::from("Snapshots: slactlib backup --help. Guide: AI_GUIDE.md."),
    ];
    let block = panel(app, "Keyboard & limits", true);
    let inner = block.inner(area);
    let content = Paragraph::new(text).wrap(Wrap { trim: true });
    let max_scroll = content
        .line_count(inner.width)
        .saturating_sub(usize::from(inner.height));
    app.help_max_scroll.set(max_scroll);
    f.render_widget(
        content
            .scroll((app.index.min(max_scroll) as u16, 0))
            .block(block),
        area,
    );
}
fn guard(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 58, 10);
    f.render_widget(Clear, area);
    let (title, labels) = match app.guard {
        Some(Guard::Leave) => (
            "Unsaved screen edits",
            vec![
                "Keep edits and return",
                "Discard screen edits",
                "Stay on screen",
            ],
        ),
        _ => (
            "Unsaved draft",
            vec!["Save and quit", "Discard draft and quit", "Stay in setup"],
        ),
    };
    let items: Vec<_> = labels.into_iter().map(ListItem::new).collect();
    let mut state = ListState::default().with_selected(Some(app.guard_index));
    f.render_stateful_widget(
        List::new(items)
            .block(
                panel(app, title, true)
                    .borders(Borders::ALL)
                    .border_type(BorderType::Rounded),
            )
            .highlight_symbol("> ")
            .highlight_style(focus(app)),
        area,
        &mut state,
    );
}
pub fn draw(f: &mut Frame, app: &App) {
    if app.game_review.is_some() {
        game_review(f, app);
        return;
    }
    let screen = f.area();
    if screen.width < 60 || screen.height < 18 {
        app.save_allowed.set(false);
        f.render_widget(
            Paragraph::new("Resize the terminal to at least 60x18. Press q to quit.")
                .wrap(Wrap { trim: true }),
            screen,
        );
        return;
    }
    let area = centered(screen, 108, screen.height);
    let area = Rect::new(
        area.x + 1,
        area.y,
        area.width.saturating_sub(2),
        area.height,
    );
    let rows = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Length(3),
            Constraint::Min(0),
            Constraint::Length(5),
        ])
        .split(area);
    let title = match app.view {
        View::Home => "Profile setup",
        View::Games => "Game detection",
        View::Work => "Work apps",
        View::Base => "New profile base",
        View::Save => "Save settings",
        View::Help => "Help",
        View::Error => "Operation needs attention",
        View::Done => "Settings saved",
        View::Mappings => "Profile mappings",
        View::Targets => "Choose LACT profile",
        View::Doctor => "Local doctor",
    };
    let badge = if app.demo {
        "DEMO"
    } else if app.dirty() {
        "DRAFT"
    } else {
        "SETUP"
    };
    let header = Layout::default()
        .direction(Direction::Horizontal)
        .constraints([Constraint::Min(0), Constraint::Length(8)])
        .split(rows[0]);
    f.render_widget(
        Paragraph::new(Line::from(vec![
            Span::styled("slactlib", accent(app)),
            Span::raw(format!("  /  {title}")),
        ])),
        header[0],
    );
    f.render_widget(Paragraph::new(badge).style(accent(app)), header[1]);
    f.render_widget(
        Paragraph::new(if app.demo {
            "Demo · no settings are written"
        } else {
            "Use Save settings to confirm edits"
        })
        .style(muted(app)),
        Rect::new(rows[0].x, rows[0].y + 1, rows[0].width, 1),
    );
    match app.view {
        View::Home => home(f, app, rows[1]),
        View::Games | View::Work => processes(f, app, rows[1]),
        View::Base => base(f, app, rows[1]),
        View::Mappings => mappings(f, app, rows[1]),
        View::Targets => targets(f, app, rows[1]),
        View::Doctor => doctor(f, app, rows[1]),
        View::Save => save(f, app, rows[1]),
        View::Help => help(f, app, rows[1]),
        View::Error => paragraph(f, rows[1], panel(app, "Error", true), app.notice.clone()),
        View::Done => paragraph(
            f,
            rows[1],
            panel(app, "Result", true),
            if app.demo {
                "Demo save simulated. No LACT connection or configuration writes occurred."
            } else {
                "Profiles are ready and the configuration is saved. Start slactlib-watch when ready."
            },
        ),
    }
    let hint = if app.guard.is_some() {
        "Arrows / j k: move   Enter: choose   Esc: stay"
    } else if app.searching {
        "Type to filter   Enter: finish   Esc: clear"
    } else {
        match app.view {
            View::Home => "↑ ↓ Move   Enter Open   s Save   a Approve GAME   ? Help   q Quit",
            View::Games => "Space: toggle   /: search   s: Steam   r: refresh   Esc: back",
            View::Work => "Space: toggle   /: search   t: WORK   r: refresh   Esc: back",
            View::Base => "Enter / Space: select base   Esc: back   ?: help",
            View::Save => "← → Choose   Enter Confirm   y Yes   n/Esc No   ↑ ↓ Scroll",
            View::Help => "↑ ↓ Scroll   Enter / Esc Return   q Quit",
            View::Error => "Enter / Esc: return and review again",
            View::Done => "Enter: Home   q: quit",
            View::Mappings => "Arrows / j k: move   Enter: choose role   Esc: back",
            View::Targets => "Enter: select   /: search   Esc: back",
            View::Doctor => "Arrows / j k: findings   Esc: back",
        }
    };
    f.render_widget(
        Paragraph::new(hint)
            .style(accent(app))
            .wrap(Wrap { trim: true }),
        Rect::new(rows[2].x, rows[2].y + 1, rows[2].width, 2),
    );
    if !app.notice.is_empty() && app.view != View::Error {
        f.render_widget(
            Paragraph::new(app.notice.as_str())
                .style(warning(app))
                .wrap(Wrap { trim: true }),
            Rect::new(rows[2].x, rows[2].y + 3, rows[2].width, 2),
        );
    }
    if app.guard.is_some() {
        guard(f, app);
    }
    if app.view == View::Done {
        if let Some(id) = &app.backup_id {
            f.render_widget(
                Paragraph::new(format!("Snapshot: {id}")).style(muted(app)),
                Rect::new(
                    rows[1].x + 2,
                    rows[1].y + 4,
                    rows[1].width.saturating_sub(4),
                    1,
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{backend::TestBackend, Terminal};

    #[test]
    fn help_shows_opt_in_and_delay_at_80_by_24() {
        let mut app = App::new(Default::default(), Vec::new(), true, true);
        app.view = View::Help;
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let text: String = terminal
            .backend()
            .buffer()
            .content
            .iter()
            .map(|cell| cell.symbol())
            .collect();
        for line in [
            "Exclusive GAME is opt-in",
            "slactlib gaming status | exclusive [--apply] | restore [--apply]",
            "The native rule stays disabled until restored",
            "slactlib delay [0..10] sets GAME exit delay (default 2 s).",
        ] {
            assert!(text.contains(line), "missing: {line}");
        }
    }
}
