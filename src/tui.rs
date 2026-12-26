use crossterm::event::{self, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::Frame;
use serde_json::Value;
use slactlib::{
    config::{DesktopTarget, Settings},
    ipc::Profiles,
    observe::toggle_live,
    policy::Mode,
    setup::Item,
};
use std::{cell::Cell, collections::BTreeSet, io, time::Duration};

mod backend;
mod render;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Home,
    Games,
    Work,
    Base,
    Save,
    Help,
    Error,
    Done,
    Mappings,
    Targets,
    Doctor,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HomeAction {
    Games,
    Mappings,
    Work,
    Save,
    Doctor,
    Base,
    Help,
}
const HOME_ACTIONS: [HomeAction; 7] = [
    HomeAction::Games,
    HomeAction::Mappings,
    HomeAction::Work,
    HomeAction::Save,
    HomeAction::Doctor,
    HomeAction::Base,
    HomeAction::Help,
];
impl HomeAction {
    fn label(self) -> &'static str {
        match self {
            Self::Games => "Game detection",
            Self::Mappings => "Profile mappings",
            Self::Work => "Work apps",
            Self::Save => "Save settings",
            Self::Doctor => "Diagnostics",
            Self::Base => "New profile base",
            Self::Help => "Help",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Base {
    Empty,
    Default,
}
struct Review {
    items: Vec<Item>,
    gpu: Vec<Option<Value>>,
    baseline: Option<String>,
    risks: Vec<(bool, bool)>,
}
trait Backend {
    fn processes(&mut self) -> Result<Vec<String>, String>;
    fn profiles(&mut self) -> Result<Profiles, String>;
    fn diagnostics(&mut self, settings: &Settings) -> Result<Vec<String>, String> {
        Ok(slactlib::doctor::report(&self.profiles()?, settings))
    }
    fn review(
        &mut self,
        settings: &Settings,
        creates: &BTreeSet<String>,
        base: Base,
    ) -> Result<Review, String>;
    fn apply(&mut self, review: &Review, base: Base, settings: &mut Settings)
        -> Result<(), String>;
    fn backup_id(&self) -> Option<&str> {
        None
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Guard {
    Leave,
    Quit,
}
#[derive(Clone)]
struct Draft {
    settings: Settings,
    base: Option<Base>,
    creates: BTreeSet<String>,
}
impl Draft {
    fn same(&self, other: &Self) -> bool {
        self.base == other.base
            && self.creates == other.creates
            && self.settings.mappings == other.settings.mappings
            && self.settings.games == other.settings.games
            && self.settings.work == other.settings.work
            && self.settings.work_enabled == other.settings.work_enabled
            && self.settings.steam == other.settings.steam
    }
}
enum GameReview {
    Live(Box<crate::gaming::ApprovalPreview>),
    Demo,
}
struct App {
    view: View,
    game_review: Option<GameReview>,
    game_scroll: usize,
    game_max_scroll: Cell<usize>,
    game_visible: Cell<bool>,
    refresh_backend: bool,
    base: Option<Base>,
    guard: Option<Guard>,
    review: Option<Review>,
    index: usize,
    settings: Settings,
    saved: Draft,
    checkpoint: Option<Draft>,
    live: BTreeSet<String>,
    empty_supported: bool,
    demo: bool,
    color: bool,
    query: String,
    searching: bool,
    guard_index: usize,
    save_scroll: usize,
    save_max_scroll: Cell<usize>,
    save_allowed: Cell<bool>,
    quit_after_save: bool,
    notice: String,
    backup_id: Option<String>,
    help_from: View,
    help_index: usize,
    help_max_scroll: Cell<usize>,
    error_from: View,
    creates: BTreeSet<String>,
    profiles: Option<Profiles>,
    role: Mode,
    choices: Vec<Choice>,
    diagnostics: Vec<String>,
}
#[derive(Clone, Debug)]
enum Choice {
    Follow,
    Existing(String),
    Create(String),
}
impl Choice {
    fn label(&self) -> String {
        match self {
            Self::Follow => "Follow LACT (no idle hold)".into(),
            Self::Existing(n) => format!("Use {}", slactlib::doctor::safe_name(n)),
            Self::Create(n) => format!("Create canonical {}", slactlib::doctor::safe_name(n)),
        }
    }
}
impl App {
    fn new(settings: Settings, processes: Vec<String>, empty_supported: bool, demo: bool) -> Self {
        let base = empty_supported.then_some(Base::Empty);
        let saved = Draft {
            settings: settings.clone(),
            base,
            creates: BTreeSet::new(),
        };
        Self {
            view: View::Home,
            game_review: None,
            game_scroll: 0,
            game_max_scroll: Cell::new(0),
            game_visible: Cell::new(false),
            refresh_backend: false,
            base,
            guard: None,
            review: None,
            index: 0,
            settings,
            saved,
            checkpoint: None,
            live: processes.into_iter().collect(),
            empty_supported,
            demo,
            color: std::env::var_os("NO_COLOR").is_none(),
            query: String::new(),
            searching: false,
            guard_index: 0,
            save_scroll: 0,
            save_max_scroll: Cell::new(0),
            save_allowed: Cell::new(false),
            quit_after_save: false,
            notice: String::new(),
            backup_id: None,
            help_from: View::Home,
            help_index: 0,
            help_max_scroll: Cell::new(0),
            error_from: View::Home,
            creates: BTreeSet::new(),
            profiles: None,
            role: Mode::Desktop,
            choices: Vec::new(),
            diagnostics: Vec::new(),
        }
    }
    fn draft(&self) -> Draft {
        Draft {
            settings: self.settings.clone(),
            base: self.base,
            creates: self.creates.clone(),
        }
    }
    fn dirty(&self) -> bool {
        !self.draft().same(&self.saved)
    }
    fn edit(&mut self, view: View) {
        self.checkpoint = Some(self.draft());
        self.view = view;
        self.index = 0;
        self.query.clear();
        self.searching = false;
        self.notice.clear();
    }
    fn home(&mut self) {
        self.view = View::Home;
        self.index = 0;
        self.checkpoint = None;
        self.review = None;
        self.save_scroll = 0;
        self.save_allowed.set(false);
        self.quit_after_save = false;
        self.query.clear();
        self.searching = false;
        self.notice.clear();
    }
    fn leave(&mut self) {
        if self
            .checkpoint
            .as_ref()
            .is_some_and(|c| !c.same(&self.draft()))
        {
            self.guard = Some(Guard::Leave);
            self.guard_index = 0;
        } else {
            self.home();
        }
    }
    fn entries(&self) -> Vec<String> {
        let selected = match self.view {
            View::Games => &self.settings.games,
            View::Work => &self.settings.work,
            _ => return Vec::new(),
        };
        let query = self.query.to_lowercase();
        self.live
            .iter()
            .chain(selected.iter())
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|n| n.to_lowercase().contains(&query))
            .collect()
    }
    fn begin_save(&mut self, backend: &mut dyn Backend, quit: bool) {
        let Some(base) = self.base else {
            self.edit(View::Base);
            self.notice = "Choose a base before saving.".into();
            return;
        };
        match backend.review(&self.settings, &self.creates, base) {
            Ok(mut plan) => {
                for item in &mut plan.items {
                    item.consent = false;
                }
                self.review = Some(plan);
                self.view = View::Save;
                self.index = 0; // No is the safe default.
                self.save_scroll = 0;
                self.save_max_scroll.set(0);
                self.save_allowed.set(false);
                self.quit_after_save = quit;
                self.notice.clear();
            }
            Err(e) => self.error(e, View::Home),
        }
    }
    fn confirm_save(&mut self, backend: &mut dyn Backend) -> bool {
        if !self.save_allowed.get() {
            self.notice = "Scroll through the full plan before confirming.".into();
            return true;
        }
        let (Some(mut plan), Some(base)) = (self.review.take(), self.base) else {
            self.error(
                "The save plan is unavailable. Open Save settings again.".into(),
                View::Home,
            );
            return true;
        };
        // Yes authorizes the entire displayed plan, including all reuse and safety terms.
        for item in &mut plan.items {
            item.consent = true;
        }
        self.save_allowed.set(false);
        match backend.apply(&plan, base, &mut self.settings) {
            Ok(()) => {
                self.creates.clear();
                self.saved = self.draft();
                self.backup_id = backend.backup_id().map(str::to_owned);
                self.notice.clear();
                if self.quit_after_save {
                    return false;
                }
                self.view = View::Done;
                self.index = 0;
            }
            Err(e) => {
                self.quit_after_save = false;
                self.error(e, View::Home);
            }
        }
        true
    }
    fn count(&self) -> usize {
        match self.view {
            View::Home => HOME_ACTIONS.len(),
            View::Help => self.help_max_scroll.get() + 1,
            View::Games | View::Work => self.entries().len(),
            View::Base => 2,
            View::Save => 2,
            View::Mappings => 3,
            View::Targets => self.filtered_choices().len(),
            View::Doctor => self.diagnostics.len(),
            _ => 0,
        }
    }
    fn filtered_choices(&self) -> Vec<Choice> {
        let query = self.query.to_lowercase();
        self.choices
            .iter()
            .filter(|c| c.label().to_lowercase().contains(&query))
            .cloned()
            .collect()
    }
    fn move_index(&mut self, down: bool) {
        self.index = if down {
            (self.index + 1).min(self.count().saturating_sub(1))
        } else {
            self.index.saturating_sub(1)
        };
    }
    fn error(&mut self, message: String, from: View) {
        self.notice = message;
        self.error_from = from;
        self.view = View::Error;
        self.index = 0;
    }
    fn key(&mut self, key: KeyCode, backend: &mut dyn Backend) -> bool {
        if self.game_review.is_some() {
            match key {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => {
                    self.game_review = None;
                    self.notice = "Approval cancelled.".into();
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    self.game_scroll = self
                        .game_scroll
                        .min(self.game_max_scroll.get())
                        .saturating_sub(1);
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.game_scroll = (self.game_scroll + 1).min(self.game_max_scroll.get());
                }
                KeyCode::Char('y') if self.game_visible.get() => {
                    let review = self.game_review.take().unwrap();
                    if self.dirty() {
                        self.notice =
                            "Save or discard the setup draft before approving GAME.".into();
                    } else {
                        match review {
                            GameReview::Demo => {
                                self.notice =
                                    "Demo approval simulated. No settings were saved.".into();
                            }
                            GameReview::Live(preview) => {
                                match crate::gaming::apply_game(&preview) {
                                    Ok(settings) => {
                                        self.settings = settings;
                                        self.saved = self.draft();
                                        self.refresh_backend = true;
                                        self.notice = "Approval saved. Start when ready: systemctl --user start slactlib.service".into();
                                    }
                                    Err(e) => self.error(
                                        format!("{e:#}. Reopen Review GAME before retrying."),
                                        View::Home,
                                    ),
                                }
                            }
                        }
                    }
                }
                _ => (),
            }
            return true;
        }
        if self.view == View::Save {
            match key {
                KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('q') => self.home(),
                KeyCode::Left => self.index = 0,
                KeyCode::Right => self.index = 1,
                KeyCode::Tab => self.index = 1 - self.index.min(1),
                KeyCode::Up | KeyCode::Char('k') => {
                    self.save_scroll = self
                        .save_scroll
                        .min(self.save_max_scroll.get())
                        .saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.save_scroll = (self.save_scroll + 1).min(self.save_max_scroll.get())
                }
                KeyCode::Char('y') => return self.confirm_save(backend),
                KeyCode::Enter if self.index == 1 => return self.confirm_save(backend),
                KeyCode::Enter => self.home(),
                _ => {}
            }
            return true;
        }
        if key == KeyCode::Char('s') && self.view == View::Home && self.guard.is_none() {
            self.begin_save(backend, false);
            return true;
        }
        if key == KeyCode::Char('a') && self.view == View::Home && self.guard.is_none() {
            if self.dirty() {
                self.notice = "Save or discard the setup draft before approving GAME.".into();
            } else {
                let review = if self.demo {
                    Ok(GameReview::Demo)
                } else {
                    crate::gaming::preview_game(&self.settings)
                        .map(|preview| GameReview::Live(Box::new(preview)))
                };
                match review {
                    Ok(review) => {
                        self.game_review = Some(review);
                        self.game_scroll = 0;
                        self.notice.clear();
                    }
                    Err(e) => self.error(format!("{e:#}. Stop slactlib.service or the foreground watcher before approving."), View::Home),
                }
            }
            return true;
        }
        if let Some(guard) = self.guard {
            let count = 3;
            match key {
                KeyCode::Esc => self.guard = None,
                KeyCode::Up | KeyCode::Char('k') => {
                    self.guard_index = self.guard_index.saturating_sub(1)
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    self.guard_index = (self.guard_index + 1).min(count - 1)
                }
                KeyCode::Enter | KeyCode::Char(' ') => {
                    self.guard = None;
                    match (guard, self.guard_index) {
                        (Guard::Leave, 0) => self.home(),
                        (Guard::Leave, 1) => {
                            if let Some(c) = self.checkpoint.take() {
                                self.settings = c.settings;
                                self.base = c.base;
                                self.creates = c.creates;
                            }
                            self.home();
                        }
                        (Guard::Quit, 0) => self.begin_save(backend, true),
                        (Guard::Quit, 1) => return false,
                        _ => {}
                    }
                }
                _ => {}
            }
            return true;
        }
        if self.searching {
            match key {
                KeyCode::Esc => {
                    self.searching = false;
                    self.query.clear();
                    self.index = 0;
                }
                KeyCode::Enter => self.searching = false,
                KeyCode::Backspace => {
                    self.query.pop();
                    self.index = 0;
                }
                KeyCode::Char(c) => {
                    self.query.push(c);
                    self.index = 0;
                }
                _ => {}
            }
            return true;
        }
        if key == KeyCode::Char('q') {
            if self.dirty() && self.view != View::Done {
                self.guard = Some(Guard::Quit);
                self.guard_index = 2;
                // Start on Stay, never on discard.
            } else {
                return false;
            }
            return true;
        }
        if key == KeyCode::Char('?') && self.view != View::Help && self.view != View::Error {
            self.help_from = self.view;
            self.help_index = self.index;
            self.view = View::Help;
            self.index = 0;
            return true;
        }
        match key {
            KeyCode::Up | KeyCode::Char('k') => self.move_index(false),
            KeyCode::Down | KeyCode::Char('j') => self.move_index(true),
            KeyCode::Esc => match self.view {
                View::Home => {
                    if self.dirty() {
                        self.guard = Some(Guard::Quit);
                        self.guard_index = 2;
                    } else {
                        return false;
                    }
                }
                View::Games | View::Work | View::Base | View::Mappings => self.leave(),
                View::Targets => {
                    self.view = View::Mappings;
                    self.index = match self.role {
                        Mode::Desktop => 0,
                        Mode::Game => 1,
                        Mode::Work => 2,
                    };
                }
                View::Doctor => self.home(),
                View::Help => {
                    self.view = self.help_from;
                    self.index = self.help_index;
                }
                View::Error => {
                    self.view = self.error_from;
                    self.notice.clear();
                }
                View::Save | View::Done => self.home(),
            },
            KeyCode::Char('/') if matches!(self.view, View::Games | View::Work | View::Targets) => {
                self.searching = true;
                self.query.clear();
                self.index = 0;
            }
            KeyCode::Char('s') if self.view == View::Games => {
                self.settings.steam = !self.settings.steam
            }
            KeyCode::Char('t') if self.view == View::Work => {
                self.settings.work_enabled = !self.settings.work_enabled;
                if let Err(e) = self.settings.validate_mappings() {
                    self.settings.work_enabled = false;
                    self.notice = e.to_string();
                } else {
                    self.notice.clear();
                }
            }
            KeyCode::Char('r') if matches!(self.view, View::Games | View::Work) => {
                match backend.processes() {
                    Ok(p) => {
                        self.live = p.into_iter().collect();
                        self.index = 0;
                        self.notice = "Process list refreshed.".into();
                    }
                    Err(e) => self.error(e, self.view),
                }
            }
            KeyCode::Enter | KeyCode::Char(' ') => match self.view {
                View::Home => match HOME_ACTIONS.get(self.index) {
                    Some(HomeAction::Games) => self.edit(View::Games),
                    Some(HomeAction::Work) => self.edit(View::Work),
                    Some(HomeAction::Base) => self.edit(View::Base),
                    Some(HomeAction::Save) => self.begin_save(backend, false),
                    Some(HomeAction::Help) => {
                        self.help_from = View::Home;
                        self.help_index = self.index;
                        self.view = View::Help;
                        self.index = 0;
                    }
                    Some(HomeAction::Mappings) => match backend.profiles() {
                        Ok(p) => {
                            self.profiles = Some(p);
                            self.edit(View::Mappings);
                        }
                        Err(e) => self.error(e, View::Home),
                    },
                    Some(HomeAction::Doctor) => match backend.diagnostics(&self.settings) {
                        Ok(lines) => {
                            self.diagnostics = lines;
                            self.view = View::Doctor;
                            self.index = 0;
                        }
                        Err(e) => self.error(e, View::Home),
                    },
                    _ => {}
                },
                View::Mappings => {
                    self.role = [Mode::Desktop, Mode::Game, Mode::Work][self.index];
                    self.choices.clear();
                    if self.role == Mode::Desktop {
                        self.choices.push(Choice::Follow);
                    }
                    if let Some(p) = &self.profiles {
                        self.choices
                            .extend(p.profiles.keys().cloned().map(Choice::Existing));
                    }
                    let canonical = match self.role {
                        Mode::Desktop => "DESKTOP",
                        Mode::Game => "GAME",
                        Mode::Work => "WORK",
                    };
                    if !self
                        .profiles
                        .as_ref()
                        .is_some_and(|p| p.profiles.contains_key(canonical))
                    {
                        self.choices.push(Choice::Create(canonical.into()));
                    }
                    self.query.clear();
                    self.searching = false;
                    self.view = View::Targets;
                    self.index = 0;
                }
                View::Targets => {
                    if let Some(choice) = self.filtered_choices().get(self.index).cloned() {
                        let mut m = self.settings.effective_mappings();
                        let name = match &choice {
                            Choice::Follow => None,
                            Choice::Existing(n) | Choice::Create(n) => Some(n.clone()),
                        };
                        let previous = match self.role {
                            Mode::Desktop => match &m.desktop {
                                DesktopTarget::Named(n) => Some(n.clone()),
                                _ => None,
                            },
                            Mode::Game => Some(m.game.clone()),
                            Mode::Work => m.work.clone(),
                        };
                        match self.role {
                            Mode::Desktop => {
                                m.desktop = name.map_or(DesktopTarget::Follow, DesktopTarget::Named)
                            }
                            Mode::Game => {
                                if let Some(n) = name {
                                    m.game = n;
                                }
                            }
                            Mode::Work => m.work = name,
                        }
                        let mut next = self.settings.clone();
                        next.mappings = Some(m);
                        if let Err(e) = next.validate_mappings() {
                            self.notice = e.to_string();
                        } else {
                            if next.effective_mappings() != self.settings.effective_mappings() {
                                if let Some(n) = &previous {
                                    next.fingerprints.remove(n);
                                }
                                if let Some(n) = next.target(self.role).map(str::to_owned) {
                                    next.fingerprints.remove(&n);
                                }
                            }
                            self.settings = next;
                            if let Some(n) = previous {
                                self.creates.remove(&n);
                            }
                            if let Choice::Create(n) = choice {
                                self.creates.insert(n);
                            }
                            self.notice.clear();
                            self.view = View::Mappings;
                            self.query.clear();
                            self.searching = false;
                            self.index = match self.role {
                                Mode::Desktop => 0,
                                Mode::Game => 1,
                                Mode::Work => 2,
                            };
                        }
                    }
                }
                View::Doctor => self.home(),
                View::Games | View::Work => {
                    if let Some(name) = self.entries().get(self.index).cloned() {
                        // Recheck live processes before adding; stale selections remain removable.
                        match backend.processes() {
                            Ok(p) => {
                                self.live = p.into_iter().collect();
                                let list = if self.view == View::Games {
                                    &mut self.settings.games
                                } else {
                                    &mut self.settings.work
                                };
                                if !toggle_live(list, &name, self.live.contains(&name)) {
                                    self.notice =
                                        "Process is no longer running; refresh the list.".into();
                                } else {
                                    self.notice.clear();
                                }
                                self.index = self.index.min(self.count().saturating_sub(1));
                            }
                            Err(e) => self.error(e, self.view),
                        }
                    }
                }
                View::Base => {
                    if self.index == 0 && !self.empty_supported {
                        self.notice = "Empty is not verified for this LACT version.".into();
                    } else {
                        self.base = Some(if self.index == 0 {
                            Base::Empty
                        } else {
                            Base::Default
                        });
                        self.notice = if self.base == Some(Base::Default) {
                            "Default can copy existing GPU tuning. Consent is required in Review."
                                .into()
                        } else {
                            "Empty selected. LACT may reset active settings when switching.".into()
                        };
                    }
                }
                View::Save => unreachable!("save dialog handled before general navigation"),
                View::Help => {
                    self.view = self.help_from;
                    self.index = self.help_index;
                }
                View::Error => {
                    self.view = self.error_from;
                    self.notice.clear();
                }
                View::Done => self.home(),
            },
            _ => {}
        }
        true
    }
}

fn render(f: &mut Frame, app: &App) {
    render::draw(f, app);
}

pub fn run(demo: bool) -> anyhow::Result<()> {
    run_with_rules(demo, None)
}

pub fn run_with_rules(demo: bool, rules: Option<slactlib::backup::Rules>) -> anyhow::Result<()> {
    use crossterm::{
        execute,
        terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
    };
    use ratatui::{backend::CrosstermBackend, Terminal};
    struct Screen;
    impl Drop for Screen {
        fn drop(&mut self) {
            let _ = disable_raw_mode();
            let _ = execute!(io::stdout(), LeaveAlternateScreen);
        }
    }
    let (mut backend, settings, processes, empty_supported): (Box<dyn Backend>, _, _, _) = if demo {
        let (settings, processes) = backend::demo_data();
        (Box::new(backend::Demo), settings, processes, true)
    } else {
        let (live, settings, processes, empty_supported) = backend::Live::open()?;
        (Box::new(live), settings, processes, empty_supported)
    };
    let mut app = App::new(settings, processes, empty_supported, demo);
    if let Some(rules) = rules {
        rules.apply(&mut app.settings);
        app.notice = "Snapshot rules loaded as a draft. Review and consent again.".into();
    }
    enable_raw_mode()?;
    let _screen = Screen;
    execute!(io::stdout(), EnterAlternateScreen)?;
    let mut terminal = Terminal::new(CrosstermBackend::new(io::stdout()))?;
    loop {
        terminal.draw(|f| render(f, &app))?;
        if event::poll(Duration::from_millis(250))? {
            if let event::Event::Key(k) = event::read()? {
                if k.kind != KeyEventKind::Press {
                    continue;
                }
                let key = if k.code == KeyCode::Char('c')
                    && k.modifiers.contains(KeyModifiers::CONTROL)
                {
                    KeyCode::Char('q')
                } else {
                    k.code
                };
                if !app.key(key, backend.as_mut()) {
                    break;
                }
                if app.refresh_backend {
                    app.refresh_backend = false;
                    match backend::Live::open() {
                        Ok((live_backend, settings, processes, empty_supported)) => {
                            backend = Box::new(live_backend);
                            app.settings = settings;
                            app.saved = app.draft();
                            app.live = processes.into_iter().collect();
                            app.empty_supported = empty_supported;
                        }
                        Err(e) => app.error(
                            format!("Approval saved, but refresh failed: {e}. Reopen setup."),
                            View::Home,
                        ),
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
