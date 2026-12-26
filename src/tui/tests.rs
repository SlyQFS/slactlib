use super::*;
use ratatui::{backend::TestBackend, Terminal};

#[derive(Default)]
struct Fake {
    applied: usize,
    reviews: usize,
    fail: bool,
    fail_apply: bool,
}
impl Backend for Fake {
    fn processes(&mut self) -> Result<Vec<String>, String> {
        Ok(vec!["code".into(), "game.exe".into()])
    }
    fn profiles(&mut self) -> Result<Profiles, String> {
        Ok(serde_json::from_value(serde_json::json!({"profiles":{"Desktop":null,"Gaming":null,"AI":null},"auto_switch":true})).unwrap())
    }
    fn review(
        &mut self,
        settings: &Settings,
        _: &BTreeSet<String>,
        _: Base,
    ) -> Result<Review, String> {
        self.reviews += 1;
        if self.fail {
            return Err("Cannot read profiles".into());
        }
        let items = slactlib::setup::names(settings.work_enabled)
            .into_iter()
            .map(|n| Item {
                name: n.into(),
                existing: (n == "DESKTOP").then(|| "hash".into()),
                consent: false,
            })
            .collect::<Vec<_>>();
        let gpu = items.iter().map(|_| None).collect();
        let risks = vec![(false, false); items.len()];
        Ok(Review {
            items,
            gpu,
            baseline: Some("baseline".into()),
            risks,
        })
    }
    fn apply(&mut self, plan: &Review, _: Base, _: &mut Settings) -> Result<(), String> {
        assert!(plan
            .items
            .iter()
            .all(|item| item.existing.is_none() || item.consent));
        self.applied += 1;
        if self.fail_apply {
            Err("Partial apply; review again".into())
        } else {
            Ok(())
        }
    }
}
fn app(supported: bool) -> App {
    App::new(
        Settings::default(),
        vec!["code".into(), "game.exe".into()],
        supported,
        true,
    )
}

#[test]
fn work_is_optional_and_retains_selections_on_reenable() {
    let (demo, _) = backend::demo_data();
    assert!(!demo.work_enabled);
    let mut a = app(true);
    let mut f = Fake::default();
    a.settings.work.push("code".into());
    a.index = 2;
    key(&mut a, &mut f, KeyCode::Enter);
    key(&mut a, &mut f, KeyCode::Char('t'));
    assert!(a.settings.work_enabled);
    key(&mut a, &mut f, KeyCode::Char('t'));
    assert!(!a.settings.work_enabled);
    assert_eq!(a.settings.work, ["code"]);
    assert_eq!(slactlib::setup::names(false), ["DESKTOP", "GAME"]);
    key(&mut a, &mut f, KeyCode::Char('t'));
    assert!(a.settings.work_enabled);
    assert_eq!(a.settings.work, ["code"]);
}
fn key(a: &mut App, f: &mut Fake, k: KeyCode) {
    a.key(k, f);
}
fn open_save(a: &mut App, f: &mut Fake) {
    a.index = HOME_ACTIONS
        .iter()
        .position(|action| *action == HomeAction::Save)
        .unwrap();
    key(a, f, KeyCode::Enter);
    assert_eq!(a.view, View::Save);
}
fn rendered(a: &App, w: u16, h: u16) -> String {
    let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
    t.draw(|frame| render(frame, a)).unwrap();
    t.backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect()
}
#[test]
fn save_requires_explicit_yes_and_no_keeps_draft() {
    let (mut a, mut f) = (app(true), Fake::default());
    a.settings.steam = true;
    open_save(&mut a, &mut f);
    let text = rendered(&a, 100, 30);
    assert!(text.contains("Reuse DESKTOP"));
    assert!(text.contains("Create GAME"));
    assert!(text.contains("LACT cleanup may reset"));
    assert_eq!(a.index, 0);
    key(&mut a, &mut f, KeyCode::Enter); // No, default.
    assert_eq!(f.applied, 0);
    assert!(a.dirty());
    open_save(&mut a, &mut f);
    key(&mut a, &mut f, KeyCode::Char('y')); // cannot confirm an unseen plan
    assert_eq!(f.applied, 0);
    rendered(&a, 100, 30);
    key(&mut a, &mut f, KeyCode::Right);
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(f.applied, 1);
    assert_eq!(a.view, View::Done);
    assert!(!a.dirty());
}
#[test]
fn unknown_version_never_selects_default_automatically() {
    let (mut a, mut f) = (app(false), Fake::default());
    assert_eq!(a.base, None);
    a.index = 3;
    key(&mut a, &mut f, KeyCode::Enter);
    assert_ne!(a.view, View::Save);
    assert_eq!(f.reviews, 0);
}
#[test]
fn default_inheritance_and_cleanup_are_disclosed_before_yes() {
    let (mut a, mut f) = (app(true), Fake::default());
    a.base = Some(Base::Default);
    open_save(&mut a, &mut f);
    let text = rendered(&a, 100, 30);
    assert!(text.contains("Default copies existing LACT baseline tuning"));
    assert!(text.contains("LACT cleanup may reset"));
    key(&mut a, &mut f, KeyCode::Char('y'));
    assert_eq!(f.applied, 1);
}
#[test]
fn save_requires_scroll_for_long_plan_and_resize() {
    let (mut a, mut f) = (app(true), Fake::default());
    open_save(&mut a, &mut f);
    a.review.as_mut().unwrap().items[0].name = "Long profile ".repeat(45);
    rendered(&a, 60, 18);
    assert!(!a.save_allowed.get());
    key(&mut a, &mut f, KeyCode::Char('y'));
    assert_eq!(f.applied, 0);
    for _ in 0..a.save_max_scroll.get() {
        key(&mut a, &mut f, KeyCode::Down);
    }
    rendered(&a, 60, 18);
    assert!(a.save_allowed.get());
    rendered(&a, 50, 15);
    assert!(!a.save_allowed.get());
    key(&mut a, &mut f, KeyCode::Char('y'));
    assert_eq!(f.applied, 0);
    rendered(&a, 60, 18);
    key(&mut a, &mut f, KeyCode::Char('y'));
    assert_eq!(f.applied, 1);
}
#[test]
fn leaving_dirty_screen_can_discard_and_cancel() {
    let (mut a, mut f) = (app(true), Fake::default());
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Games);
    key(&mut a, &mut f, KeyCode::Char(' '));
    key(&mut a, &mut f, KeyCode::Esc);
    assert!(a.guard.is_some());
    key(&mut a, &mut f, KeyCode::Esc);
    assert_eq!(a.view, View::Games);
    assert!(a.guard.is_none());
}
#[test]
fn failed_review_never_enables_apply() {
    let (mut a, mut f) = (
        app(true),
        Fake {
            fail: true,
            ..Fake::default()
        },
    );
    a.index = 3;
    key(&mut a, &mut f, KeyCode::Enter);
    assert_ne!(a.view, View::Save);
    assert_eq!(f.applied, 0);
}

#[test]
fn partial_apply_requires_fresh_save_plan_and_yes() {
    let (mut a, mut f) = (
        app(true),
        Fake {
            fail_apply: true,
            ..Fake::default()
        },
    );
    open_save(&mut a, &mut f);
    rendered(&a, 100, 30);
    key(&mut a, &mut f, KeyCode::Char('y'));
    assert_eq!(a.view, View::Error);
    assert!(a.review.is_none());
    key(&mut a, &mut f, KeyCode::Enter);
    open_save(&mut a, &mut f);
    assert!(!a.save_allowed.get());
    assert!(!a.review.as_ref().unwrap().items[0].consent);
    assert_eq!(f.applied, 1);
}
#[test]
fn renders_at_all_sizes_and_after_resize() {
    let a = app(true);
    for (w, h) in [(80, 24), (100, 30), (120, 40), (80, 24)] {
        let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
        t.draw(|f| render(f, &a)).unwrap();
        let text: String = t
            .backend()
            .buffer()
            .content
            .iter()
            .map(|c| c.symbol())
            .collect();
        for word in ["GAME", "WORK", "DESKTOP", "Game detection", "Save settings"] {
            assert!(text.contains(word), "{w}x{h}: missing {word}");
        }
    }
}

#[test]
fn mappings_select_exact_names_and_reject_active_duplicates() {
    let (mut a, mut f) = (app(true), Fake::default());
    a.index = 1;
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Mappings);
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Targets);
    key(&mut a, &mut f, KeyCode::Enter); // Follow
    assert_eq!(a.settings.target(Mode::Desktop), None);
    a.index = 1;
    key(&mut a, &mut f, KeyCode::Enter);
    a.index = a
        .filtered_choices()
        .iter()
        .position(|c| matches!(c, Choice::Existing(n) if n == "Gaming"))
        .unwrap();
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.settings.target(Mode::Game), Some("Gaming"));
    a.index = 2;
    key(&mut a, &mut f, KeyCode::Enter);
    a.index = a
        .filtered_choices()
        .iter()
        .position(|c| matches!(c, Choice::Existing(n) if n == "Gaming"))
        .unwrap();
    key(&mut a, &mut f, KeyCode::Enter); // off WORK may retain a duplicate
    a.view = View::Work;
    key(&mut a, &mut f, KeyCode::Char('t'));
    assert!(!a.settings.work_enabled);
    assert!(a.notice.contains("different"));
}

#[test]
fn mapping_and_doctor_render_at_minimum_size() {
    let (mut a, mut f) = (app(true), Fake::default());
    for index in [1, 4] {
        a.index = index;
        key(&mut a, &mut f, KeyCode::Enter);
        for (w, h) in [(80, 24), (100, 30)] {
            let mut t = Terminal::new(TestBackend::new(w, h)).unwrap();
            t.draw(|f| render(f, &a)).unwrap();
        }
        key(&mut a, &mut f, KeyCode::Esc);
    }
}

#[test]
fn game_review_scroll_reaches_last_wrapped_line() {
    let mut a = app(true);
    a.settings.mappings = Some(slactlib::config::ProfileMappings {
        desktop: slactlib::config::DesktopTarget::Follow,
        game: "A mapped GAME profile name long enough to wrap across several terminal rows and force the review details beyond the small terminal viewport".into(),
        work: None,
    });
    a.game_review = Some(GameReview::Demo);
    let mut t = Terminal::new(TestBackend::new(60, 18)).unwrap();
    t.draw(|f| render(f, &a)).unwrap();
    assert!(a.game_max_scroll.get() > 0);
    a.game_scroll = a.game_max_scroll.get();
    t.draw(|f| render(f, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect();
    assert!(text.contains("unknown."));
}

#[test]
fn search_toggle_and_stale_removal() {
    let (mut a, mut f) = (app(true), Fake::default());
    key(&mut a, &mut f, KeyCode::Enter);
    key(&mut a, &mut f, KeyCode::Char('/'));
    for c in "GAME".chars() {
        key(&mut a, &mut f, KeyCode::Char(c));
    }
    assert_eq!(a.entries(), vec!["game.exe"]);
    key(&mut a, &mut f, KeyCode::Enter);
    key(&mut a, &mut f, KeyCode::Char(' '));
    assert_eq!(a.settings.games, vec!["game.exe"]);
    a.live.clear();
    key(&mut a, &mut f, KeyCode::Char(' '));
    assert!(a.settings.games.is_empty());
    key(&mut a, &mut f, KeyCode::Esc);
    assert!(a.guard.is_none()); // Back to the original draft.
    assert_eq!(a.view, View::Home);
}

#[test]
fn quit_and_leave_guards_preserve_or_discard_edits() {
    let (mut a, mut f) = (app(true), Fake::default());
    a.index = 2;
    key(&mut a, &mut f, KeyCode::Enter);
    key(&mut a, &mut f, KeyCode::Char('t'));
    key(&mut a, &mut f, KeyCode::Esc);
    key(&mut a, &mut f, KeyCode::Down);
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Home);
    assert!(!a.settings.work_enabled);
    assert!(!a.dirty());
    a.index = 2;
    key(&mut a, &mut f, KeyCode::Enter);
    key(&mut a, &mut f, KeyCode::Char('t'));
    key(&mut a, &mut f, KeyCode::Esc);
    key(&mut a, &mut f, KeyCode::Enter); // Keep.
    assert!(a.dirty());
    key(&mut a, &mut f, KeyCode::Char('q'));
    assert_eq!(a.guard, Some(Guard::Quit));
    assert!(a.key(KeyCode::Esc, &mut f));
    key(&mut a, &mut f, KeyCode::Char('q'));
    key(&mut a, &mut f, KeyCode::Up);
    assert!(!a.key(KeyCode::Enter, &mut f));
}

#[test]
fn same_terminal_resizes_without_colors_and_handles_long_names() {
    let mut a = app(true);
    a.color = false;
    a.live = ["a".repeat(240)].into_iter().collect();
    a.view = View::Games;
    let mut t = Terminal::new(TestBackend::new(120, 40)).unwrap();
    for (w, h) in [(120, 40), (100, 30), (80, 24), (100, 30)] {
        t.backend_mut().resize(w, h);
        t.draw(|f| render(f, &a)).unwrap();
        let buffer = t.backend().buffer();
        assert_eq!(buffer.area.width, w);
        assert!(buffer
            .content
            .iter()
            .all(|c| c.fg == ratatui::style::Color::Reset && c.bg == ratatui::style::Color::Reset));
    }
    a.live.clear();
    t.draw(|f| render(f, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("No matching processes"));
}

#[test]
fn help_returns_to_original_screen_and_cancel_discards_save_plan() {
    let (mut a, mut f) = (app(true), Fake::default());
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Games);
    key(&mut a, &mut f, KeyCode::Char('?'));
    assert_eq!(a.view, View::Help);
    key(&mut a, &mut f, KeyCode::Esc);
    assert_eq!(a.view, View::Games);
    key(&mut a, &mut f, KeyCode::Esc);
    open_save(&mut a, &mut f);
    rendered(&a, 100, 30);
    key(&mut a, &mut f, KeyCode::Char('n'));
    assert!(a.review.is_none());
    open_save(&mut a, &mut f);
    assert!(!a.save_allowed.get());
    assert_eq!(f.reviews, 2);
}
#[test]
fn quit_can_save_draft_without_bypassing_confirmation() {
    let (mut a, mut f) = (app(true), Fake::default());
    a.settings.steam = true;
    key(&mut a, &mut f, KeyCode::Char('q'));
    assert_eq!(a.guard_index, 2);
    key(&mut a, &mut f, KeyCode::Up);
    key(&mut a, &mut f, KeyCode::Up);
    key(&mut a, &mut f, KeyCode::Enter);
    assert_eq!(a.view, View::Save);
    assert_eq!(f.applied, 0);
    rendered(&a, 100, 30);
    assert!(!a.key(KeyCode::Char('y'), &mut f));
    assert_eq!(f.applied, 1);
}
#[test]
fn compact_home_shows_all_actions_and_help_scrolls() {
    let (settings, processes) = backend::demo_data();
    let mut a = App::new(settings, processes, true, true);
    let mut f = backend::Demo;
    let mut t = Terminal::new(TestBackend::new(60, 18)).unwrap();
    t.draw(|frame| render(frame, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    for action in HOME_ACTIONS {
        assert!(
            text.contains(action.label()),
            "missing action {}",
            action.label()
        );
    }
    a.key(KeyCode::Char('?'), &mut f);
    t.draw(|frame| render(frame, &a)).unwrap();
    let end = a.help_max_scroll.get();
    assert!(end > 0);
    for _ in 0..end {
        a.key(KeyCode::Down, &mut f);
    }
    t.draw(|frame| render(frame, &a)).unwrap();
    let text: String = t
        .backend()
        .buffer()
        .content
        .iter()
        .map(|c| c.symbol())
        .collect();
    assert!(text.contains("AI_GUIDE.md"));
    a.key(KeyCode::Esc, &mut f);
    assert_eq!(a.view, View::Home);
}

#[test]
#[ignore = "headless demo screenshots: scripts/capture-tui.py"]
fn export_demo_frames() {
    use std::path::PathBuf;
    let dest = PathBuf::from(std::env::var_os("SLACTLIB_CAPTURE_DIR").expect("output directory"));
    let (settings, processes) = backend::demo_data();
    let mut a = App::new(settings, processes, true, true);
    a.color = true;
    let mut demo = backend::Demo;
    let mut t = Terminal::new(TestBackend::new(96, 24)).unwrap();
    let mut shot = |name: &str, app: &App| {
        t.draw(|frame| render(frame, app)).unwrap();
        let buffer = t.backend().buffer();
        let data = serde_json::json!({"width":buffer.area.width,"height":buffer.area.height,
          "cells":buffer.content.iter().map(|c| serde_json::json!([c.symbol(),format!("{:?}",c.fg),format!("{:?}",c.bg),c.modifier.contains(ratatui::style::Modifier::BOLD),c.modifier.contains(ratatui::style::Modifier::REVERSED)])).collect::<Vec<_>>()});
        std::fs::write(dest.join(format!("{name}.json")), data.to_string()).unwrap();
    };
    shot("home", &a);
    for (action, name) in [
        (HomeAction::Games, "processes"),
        (HomeAction::Mappings, "mappings"),
        (HomeAction::Work, "work"),
        (HomeAction::Save, "save"),
        (HomeAction::Doctor, "doctor"),
    ] {
        a.index = HOME_ACTIONS
            .iter()
            .position(|item| *item == action)
            .unwrap();
        a.key(KeyCode::Enter, &mut demo);
        shot(name, &a);
        if action == HomeAction::Mappings {
            a.key(KeyCode::Enter, &mut demo);
            shot("targets", &a);
        }
        a.home();
    }
    a.key(KeyCode::Char('a'), &mut demo);
    shot("game-review", &a);
}
