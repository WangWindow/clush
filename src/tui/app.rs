//! TUI application state, key handling and background jobs.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{Builder, JoinHandle};
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::layout::Rect;
use ratatui::widgets::ListState;

use crate::api::DelayOutcome;
use crate::auto_update::AutoUpdate;
use crate::config::{AppConfig, ProxyMode, SystemProxyBackend};
use crate::engine::{Engine, GroupView, StatusInfo, TestOptions};
use crate::geo::GeoTarget;
use crate::subscriptions::{Subscription, SubscriptionsFile, validate_subscription_url};
use crate::tui::input::TextInput;
use crate::util::{format_time_short, human_size, validate_display_name};

/// Action to retry after the terminal has temporarily been released to sudo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TunRetry {
    ToggleOn,
    StartCore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastLevel {
    Info,
    Success,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
pub struct Toast {
    pub text: String,
    pub level: ToastLevel,
    pub until: Instant,
}

#[derive(Debug, Clone)]
pub struct Busy {
    pub label: String,
    pub started: Instant,
}

#[derive(Debug)]
pub enum TuiEvent {
    JobDone {
        result: Result<String, String>,
    },
    DelayUpdate {
        node: String,
        outcome: DelayOutcome,
    },
    SiteDone {
        generation: u64,
        index: usize,
        outcome: DelayOutcome,
    },
}

/// Website test tiles shown on the Overview page: (label, host, probe URL).
pub const SITE_TESTS: [(&str, &str, &str); 4] = [
    (
        "Apple",
        "apple.com",
        "https://www.apple.com/library/test/success.html",
    ),
    ("GitHub", "github.com", "https://github.com/"),
    (
        "Google",
        "google.com",
        "https://www.google.com/generate_204",
    ),
    (
        "YouTube",
        "youtube.com",
        "https://www.youtube.com/generate_204",
    ),
];

#[derive(Debug, Clone)]
pub enum ConfirmAction {
    DeleteSub { id: String, name: String },
}

#[derive(Debug, Clone)]
pub enum SubFormMode {
    Add,
    Edit { original: Subscription },
}

#[derive(Debug, Clone)]
pub struct SubForm {
    pub mode: SubFormMode,
    pub name: TextInput,
    pub url: TextInput,
    pub auto_enabled: bool,
    pub schedule: TextInput,
    pub focus: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TestForm {
    pub url: TextInput,
    pub timeout: TextInput,
    pub focus: usize,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct NodeEditorEntry {
    pub name: String,
    pub kind: String,
    pub masked: bool,
    pub was_masked: bool,
}

#[derive(Debug, Clone)]
pub struct NodeEditor {
    pub subscription_id: String,
    pub subscription_name: String,
    pub entries: Vec<NodeEditorEntry>,
    pub selected: usize,
}

#[derive(Debug, Clone)]
pub enum Modal {
    Help {
        scroll: usize,
    },
    Details {
        scroll: usize,
    },
    Confirm {
        title: String,
        message: String,
        action: ConfirmAction,
        confirm_focused: bool,
    },
    SubForm(SubForm),
    TestForm(TestForm),
    NodeEditor(NodeEditor),
}

/// Clickable regions recorded while rendering the UI.
#[derive(Debug, Clone)]
pub struct HitArea {
    pub rect: Rect,
    pub action: HitAction,
}

/// Semantic action attached to a clickable region.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitAction {
    OpenSubscriptions,
    CloseSubscriptions,
    OpenDetails,
    OpenNodeEditor,
    NodeEditorRow(usize),
    NodeEditorApply,
    OverviewToggleCore,
    OverviewToggleTun,
    OverviewToggleSysproxy,
    OverviewSetMode(ProxyMode),
    OverviewUpdateSub,
    OverviewSpeedTest,
    OverviewGeoIp,
    OverviewGeosite,
    OverviewGeoAll,
    SiteTest(usize),
    SiteTestAll,
    ProxyPrevGroup,
    ProxyNextGroup,
    ProxyNode(usize),
    ProxyTestNode,
    ProxyTestAll,
    ProxyTestCustom,
    SubscriptionRow(usize),
    SubAdd,
    SubEdit,
    SubUse,
    SubUpdate,
    SubUpdateAll,
    SubDelete,
    ToggleAutoUpdate,
    ModalBody,
    ModalFocus(usize),
    ModalSubmit,
    ModalCancel,
    ModalConfirm,
}

const IDLE_REFRESH: Duration = Duration::from_secs(3);

struct Snapshot {
    cfg: AppConfig,
    subs: SubscriptionsFile,
    status: StatusInfo,
    groups: Result<Vec<GroupView>>,
}

impl Snapshot {
    fn load(engine: &Engine) -> Result<Self> {
        let cfg = engine.config()?;
        let subs = engine.subscriptions()?;
        let overrides = engine.overrides()?;
        let status = engine.status_for(&cfg, &subs, &overrides, false)?;
        let groups = engine.groups_for_status(&status);
        Ok(Self {
            cfg,
            subs,
            status,
            groups,
        })
    }
}

pub struct App {
    pub engine: Engine,
    pub should_quit: bool,

    pub cfg: AppConfig,
    pub subs: SubscriptionsFile,
    pub status: StatusInfo,
    pub groups: Vec<GroupView>,

    pub selected_group: usize,
    pub selected_node: usize,
    pub selected_sub: usize,

    pub delay_cache: HashMap<String, DelayOutcome>,
    /// Results of the four website probe tiles (None = untested).
    pub site_results: [Option<DelayOutcome>; 4],
    pub site_running: [bool; 4],
    pub site_target: Option<String>,
    site_generation: u64,

    /// Floating subscriptions manager overlay.
    pub subs_overlay: bool,

    pub modal: Option<Modal>,
    pub toast: Option<Toast>,
    pub(crate) tun_elevation: Option<(PathBuf, TunRetry)>,
    pub busy: Option<Busy>,
    pub refresh_error: Option<String>,
    pub tick_count: u64,
    pub last_refresh: Instant,
    refresh: Option<JoinHandle<Result<Snapshot>>>,
    refresh_pending: bool,

    pub subs_list: ListState,
    pub nodes_list: ListState,

    /// Clickable regions rebuilt on every draw.
    pub hit_areas: Vec<HitArea>,
    /// Index of the first subscriptions-overlay hit region.
    pub overlay_hit_start: usize,
    /// Index of the first modal hit region in `hit_areas` (background hits are ignored while a modal is open).
    pub modal_hit_start: usize,
    last_sub_click: Option<(Instant, usize)>,

    tx: Sender<TuiEvent>,
    rx: Receiver<TuiEvent>,
}

impl App {
    pub fn new(engine: Engine) -> Result<Self> {
        let Snapshot {
            cfg,
            subs,
            status,
            groups,
        } = Snapshot::load(&engine)?;
        let refresh_error = groups.as_ref().err().map(|e| format!("{e:#}"));
        let groups = groups.unwrap_or_default();
        let (tx, rx) = mpsc::channel();
        let now = Instant::now();
        let mut app = Self {
            engine,
            should_quit: false,
            cfg,
            subs,
            status,
            groups,
            selected_group: 0,
            selected_node: 0,
            selected_sub: 0,
            delay_cache: HashMap::new(),
            site_results: std::array::from_fn(|_| None),
            site_running: [false; 4],
            site_target: None,
            site_generation: 0,
            subs_overlay: false,
            modal: None,
            toast: None,
            tun_elevation: None,
            busy: None,
            refresh_error,
            refresh: None,
            refresh_pending: false,
            tick_count: 0,
            last_refresh: now,
            subs_list: ListState::default(),
            nodes_list: ListState::default(),
            hit_areas: Vec::new(),
            overlay_hit_start: 0,
            modal_hit_start: 0,
            last_sub_click: None,
            tx,
            rx,
        };
        // If GLOBAL should be first (global mode), land on it.
        if app.cfg.proxy.mode == ProxyMode::Global
            && let Some(idx) = app.groups.iter().position(|g| g.name == "GLOBAL")
        {
            app.selected_group = idx;
        }
        app.site_target = app.primary_proxy_target();
        app.sync_list_states();
        Ok(app)
    }

    pub fn toast(&mut self, level: ToastLevel, text: impl Into<String>) {
        let text = text.into();
        // Strip control characters (including ANSI escapes) from server/core supplied text.
        let cleaned: String = text
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let mut text = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        if text.chars().count() > 600 {
            text = text.chars().take(597).collect::<String>() + "…";
        }
        let ttl = match level {
            ToastLevel::Info | ToastLevel::Success => Duration::from_secs(5),
            ToastLevel::Warn | ToastLevel::Error => Duration::from_secs(8),
        };
        self.toast = Some(Toast {
            text,
            level,
            until: Instant::now() + ttl,
        });
    }

    pub fn active_toast(&self) -> Option<&Toast> {
        self.toast.as_ref().filter(|t| Instant::now() < t.until)
    }

    pub fn current_group(&self) -> Option<&GroupView> {
        self.groups.get(self.selected_group)
    }

    pub fn current_sub(&self) -> Option<&Subscription> {
        self.subs.subscriptions.get(self.selected_sub)
    }

    pub fn current_node(&self) -> Option<&crate::engine::NodeView> {
        self.current_group()
            .and_then(|g| g.nodes.get(self.selected_node))
    }

    // -----------------------------------------------------------------------
    // Periodic work and events
    // -----------------------------------------------------------------------

    pub fn on_tick(&mut self) {
        self.tick_count = self.tick_count.wrapping_add(1);
        let now = Instant::now();
        if self.refresh.as_ref().is_some_and(JoinHandle::is_finished) {
            let result = self.refresh.take().unwrap().join();
            if self.refresh_pending {
                // A mutation finished during this read. Discard its stale result.
                self.refresh_pending = false;
                self.request_refresh();
            } else if self.busy.is_none() {
                match result {
                    Ok(Ok(snapshot)) => self.apply_snapshot(snapshot),
                    Ok(Err(e)) => self.refresh_error = Some(format!("{e:#}")),
                    Err(_) => self.refresh_error = Some("Refresh worker failed".into()),
                }
            }
        }
        if now.duration_since(self.last_refresh) >= IDLE_REFRESH && self.refresh.is_none() {
            self.request_refresh();
        }
        if let Some(t) = &self.toast
            && now >= t.until
        {
            self.toast = None;
        }
    }

    /// Terminal input always wakes the loop immediately. Only active jobs need
    /// the faster cadence for progress, animations and completion messages.
    pub(super) fn poll_timeout(&self) -> Duration {
        if self.busy.is_some() || self.refresh.is_some() || self.site_running.contains(&true) {
            return Duration::from_millis(100);
        }
        let until_refresh = IDLE_REFRESH.saturating_sub(self.last_refresh.elapsed());
        match &self.toast {
            Some(toast) => until_refresh.min(toast.until.saturating_duration_since(Instant::now())),
            None => until_refresh,
        }
    }

    fn request_refresh(&mut self) {
        if self.busy.is_some() {
            return;
        }
        if self.refresh.is_some() {
            self.refresh_pending = true;
            return;
        }
        let engine = self.engine.clone();
        self.last_refresh = Instant::now();
        match Builder::new().spawn(move || Snapshot::load(&engine)) {
            Ok(handle) => self.refresh = Some(handle),
            Err(e) => self.refresh_error = Some(format!("Starting refresh: {e}")),
        }
    }

    /// Process background job events without blocking.
    pub fn pump_events(&mut self) {
        while let Ok(event) = self.rx.try_recv() {
            match event {
                TuiEvent::JobDone { result } => {
                    self.busy = None;
                    match result {
                        Ok(msg) if !msg.is_empty() => self.toast(ToastLevel::Success, msg),
                        Ok(_) => {}
                        Err(err) => self.toast(ToastLevel::Error, err),
                    }
                    self.request_refresh();
                }
                TuiEvent::DelayUpdate { node, outcome } => {
                    self.delay_cache.insert(node, outcome);
                }
                TuiEvent::SiteDone {
                    index,
                    generation,
                    outcome,
                } => {
                    if generation == self.site_generation && index < SITE_TESTS.len() {
                        self.site_running[index] = false;
                        if self.status.running {
                            self.site_results[index] = Some(outcome);
                        }
                    }
                }
            }
        }
    }

    fn sync_list_states(&mut self) {
        self.subs_list
            .select(if self.subs.subscriptions.is_empty() {
                None
            } else {
                Some(self.selected_sub.min(self.subs.subscriptions.len() - 1))
            });
        self.nodes_list.select(self.current_group().and_then(|g| {
            if g.nodes.is_empty() {
                None
            } else {
                Some(self.selected_node.min(g.nodes.len() - 1))
            }
        }));
    }

    /// Reload config/metadata/API state from disk, preserving selections.
    pub fn refresh_snapshot(&mut self) -> Result<()> {
        self.apply_snapshot(Snapshot::load(&self.engine)?);
        Ok(())
    }

    fn apply_snapshot(&mut self, snapshot: Snapshot) {
        let Snapshot {
            cfg,
            subs,
            status,
            groups,
        } = snapshot;
        let mode_changed = self.cfg.proxy.mode != cfg.proxy.mode;
        let identity = |s: &StatusInfo| s.state.as_ref().map(|c| (c.pid, c.start_ticks));
        let changed = identity(&status) != identity(&self.status)
            || subs.active != self.subs.active
            || subs.active().map(|s| (&s.url, s.updated_at))
                != self.subs.active().map(|s| (&s.url, s.updated_at));
        let prev_group = self.current_group().map(|g| g.name.clone());
        let prev_node = self.current_node().map(|n| n.name.clone());
        let prev_sub_id = self.current_sub().map(|s| s.id.clone());

        if changed {
            self.delay_cache.clear();
            self.groups.clear();
        }
        self.refresh_error = groups.as_ref().err().map(|e| format!("{e:#}"));
        if let Ok(groups) = groups {
            self.groups = groups;
        }

        // Preserve subscription selection by id.
        if let Some(id) = prev_sub_id
            && let Some(idx) = subs.subscriptions.iter().position(|s| s.id == id)
        {
            self.selected_sub = idx;
        }
        self.subs = subs;
        self.cfg = cfg;
        self.status = status;

        // Clamp and restore selections.
        self.selected_sub = self
            .selected_sub
            .min(self.subs.subscriptions.len().saturating_sub(1));
        if let Some(name) = prev_group
            && let Some(idx) = self.groups.iter().position(|g| g.name == name)
        {
            self.selected_group = idx;
        }
        self.selected_group = self.selected_group.min(self.groups.len().saturating_sub(1));
        if let Some(name) = prev_node
            && let Some(grp) = self.groups.get(self.selected_group)
            && let Some(idx) = grp.nodes.iter().position(|n| n.name == name)
        {
            self.selected_node = idx;
        }
        if let Some(grp) = self.groups.get(self.selected_group) {
            self.selected_node = self.selected_node.min(grp.nodes.len().saturating_sub(1));
        } else {
            self.selected_node = 0;
        }
        if self
            .groups
            .get(self.selected_group)
            .map(|g| g.nodes.is_empty())
            .unwrap_or(true)
        {
            self.selected_node = 0;
        }
        if mode_changed {
            let global = self.cfg.proxy.mode == ProxyMode::Global;
            if let Some(idx) = self
                .groups
                .iter()
                .position(|g| (g.name == "GLOBAL") == global)
            {
                self.selected_group = idx;
                self.selected_node = 0;
                self.nodes_list = ListState::default();
            }
        }
        self.sync_list_states();
        let target = self.primary_proxy_target();
        if changed || target != self.site_target {
            self.site_generation = self.site_generation.wrapping_add(1);
            self.site_target = target;
            self.site_results = std::array::from_fn(|_| None);
            self.site_running = [false; 4];
        }
    }

    // -----------------------------------------------------------------------
    // Key handling
    // -----------------------------------------------------------------------

    fn try_quit(&mut self) {
        if let Some(busy) = &self.busy {
            let label = busy.label.clone();
            self.toast(
                ToastLevel::Warn,
                format!("`{label}` is still running; wait for it before quitting"),
            );
            return;
        }
        self.should_quit = true;
    }

    pub fn on_key(&mut self, key: KeyEvent) {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            && matches!(key.code, KeyCode::Char('c') | KeyCode::Char('C'))
        {
            self.try_quit();
            return;
        }
        if let Some(modal) = self.modal.take() {
            self.handle_modal_key(key, modal);
            return;
        }
        if self.subs_overlay {
            self.handle_subs_key(key);
            return;
        }
        self.handle_normal_key(key);
    }

    fn plain_char(key: &KeyEvent) -> Option<char> {
        if key.modifiers.contains(KeyModifiers::CONTROL)
            || key.modifiers.contains(KeyModifiers::ALT)
        {
            return None;
        }
        match key.code {
            KeyCode::Char(c) => Some(c),
            _ => None,
        }
    }

    pub fn on_mouse_click(&mut self, column: u16, row: u16) {
        // While a modal is open only its own buttons/fields are clickable;
        // while the subscriptions overlay is open, background hits are blocked.
        let start = if self.modal.is_some() {
            self.modal_hit_start.min(self.hit_areas.len())
        } else if self.subs_overlay {
            self.overlay_hit_start.min(self.hit_areas.len())
        } else {
            0
        };
        let action = self.hit_areas[start..]
            .iter()
            .rev()
            .find(|hit| rect_contains(hit.rect, column, row))
            .map(|hit| hit.action);
        match action {
            Some(action) => self.dispatch_hit(action),
            None => {
                if matches!(self.modal, Some(Modal::Help { .. } | Modal::Details { .. })) {
                    // Clicking outside the Help/Details popup closes it.
                    self.modal = None;
                } else if self.modal.is_none() && self.subs_overlay {
                    // Clicking outside the subscriptions overlay closes it.
                    self.subs_overlay = false;
                }
            }
        }
    }

    pub fn on_mouse_wheel(&mut self, up: bool) {
        if let Some(Modal::Help { scroll } | Modal::Details { scroll }) = &mut self.modal {
            *scroll = if up {
                scroll.saturating_sub(3)
            } else {
                scroll.saturating_add(3)
            };
            return;
        }
        if self.modal.is_some() {
            return;
        }
        if self.subs_overlay {
            let count = self.subs.subscriptions.len();
            self.move_sub(if up { -1 } else { 1 }, count);
            return;
        }
        let count = self.current_group().map(|g| g.nodes.len()).unwrap_or(0);
        self.move_node(if up { -1 } else { 1 }, count);
    }

    fn dispatch_hit(&mut self, action: HitAction) {
        match action {
            HitAction::OpenSubscriptions => self.open_subscriptions_overlay(),
            HitAction::CloseSubscriptions => self.subs_overlay = false,
            HitAction::OpenDetails => self.open_details(),
            HitAction::OpenNodeEditor => self.open_node_editor(),
            HitAction::NodeEditorRow(index) => {
                if let Some(Modal::NodeEditor(editor)) = &mut self.modal
                    && let Some(entry) = editor.entries.get_mut(index)
                {
                    entry.masked = !entry.masked;
                    editor.selected = index;
                }
            }
            HitAction::NodeEditorApply => {
                self.on_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
            }
            HitAction::OverviewToggleCore => self.action_toggle_core(),
            HitAction::OverviewToggleTun => self.action_toggle_tun(),
            HitAction::OverviewToggleSysproxy => self.action_toggle_sysproxy(),
            HitAction::OverviewSetMode(mode) => self.action_set_mode(mode),
            HitAction::SiteTest(index) => self.action_test_site(index),
            HitAction::SiteTestAll => self.action_test_all_sites(),
            HitAction::OverviewUpdateSub => self.action_update_active_sub(),
            HitAction::OverviewSpeedTest => self.action_test_group(None, None),
            HitAction::OverviewGeoIp => self.action_update_geo(GeoTarget::Geoip),
            HitAction::OverviewGeosite => self.action_update_geo(GeoTarget::Geosite),
            HitAction::OverviewGeoAll => self.action_update_geo(GeoTarget::All),
            HitAction::ProxyPrevGroup => self.move_group(-1),
            HitAction::ProxyNextGroup => self.move_group(1),
            HitAction::ProxyNode(index) => {
                let active_already = self
                    .current_group()
                    .and_then(|g| g.nodes.get(index))
                    .map(|n| n.selected)
                    .unwrap_or(false);
                let count = self.current_group().map(|g| g.nodes.len()).unwrap_or(0);
                if index >= count {
                    return;
                }
                self.selected_node = index;
                self.nodes_list.select(Some(index));
                if !active_already {
                    self.action_select_node();
                }
            }
            HitAction::ProxyTestNode => self.action_test_selected_node(),
            HitAction::ProxyTestAll => {
                let group = self.current_group().map(|g| g.name.clone());
                self.action_test_group(group, None);
            }
            HitAction::ProxyTestCustom => self.open_test_form(),
            HitAction::SubscriptionRow(index) => {
                if index >= self.subs.subscriptions.len() {
                    return;
                }
                self.selected_sub = index;
                self.subs_list.select(Some(index));
                let now = Instant::now();
                let double_click = matches!(
                    self.last_sub_click,
                    Some((then, prev)) if prev == index
                        && now.duration_since(then) <= Duration::from_millis(500)
                );
                if double_click {
                    self.last_sub_click = None;
                    self.action_use_selected_sub();
                } else {
                    self.last_sub_click = Some((now, index));
                }
            }
            HitAction::SubAdd => self.open_add_sub(),
            HitAction::SubEdit => self.open_edit_sub(0),
            HitAction::SubUse => self.action_use_selected_sub(),
            HitAction::SubUpdate => {
                if let Some(sub) = self.current_sub() {
                    self.action_update_sub(sub.id.clone());
                }
            }
            HitAction::SubUpdateAll => self.action_update_all_subs(),
            HitAction::SubDelete => self.open_delete_sub_confirm(),
            HitAction::ToggleAutoUpdate => {
                if let Some(Modal::SubForm(form)) = &mut self.modal {
                    form.focus = 2;
                    form.auto_enabled = !form.auto_enabled;
                }
            }
            HitAction::ModalBody => {}
            HitAction::ModalFocus(index) => match &mut self.modal {
                Some(Modal::SubForm(form)) => form.focus = index.min(3),
                Some(Modal::TestForm(form)) => form.focus = index.min(1),
                _ => {}
            },
            HitAction::ModalSubmit => {
                self.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            }
            HitAction::ModalCancel => {
                self.on_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
            }
            HitAction::ModalConfirm => {
                if let Some(Modal::Confirm {
                    confirm_focused, ..
                }) = &mut self.modal
                {
                    *confirm_focused = true;
                }
                self.on_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
            }
        }
    }

    pub fn on_paste(&mut self, text: &str) {
        let Some(modal) = self.modal.as_mut() else {
            return;
        };
        match modal {
            Modal::SubForm(form) => {
                match form.focus {
                    0 => form.name.insert_str(text),
                    1 => form.url.insert_str(text),
                    3 => form.schedule.insert_str(text),
                    _ => return,
                }
                form.error = None;
            }
            Modal::TestForm(form) => {
                if form.focus == 0 {
                    form.url.insert_str(text);
                } else {
                    form.timeout.insert_str(text);
                }
                form.error = None;
            }
            _ => {}
        }
    }

    fn handle_normal_key(&mut self, key: KeyEvent) {
        match Self::plain_char(&key) {
            Some('?') => {
                self.modal = Some(Modal::Help { scroll: 0 });
                return;
            }
            Some('q') => {
                self.try_quit();
                return;
            }
            Some('S') => {
                self.open_subscriptions_overlay();
                return;
            }
            Some('i') => {
                self.open_details();
                return;
            }
            Some('e') => {
                self.open_node_editor();
                return;
            }
            _ => {}
        }
        self.handle_main_key(key);
    }

    fn handle_main_key(&mut self, key: KeyEvent) {
        let count = self.current_group().map(|g| g.nodes.len()).unwrap_or(0);
        match key.code {
            KeyCode::Down => self.move_node(1, count),
            KeyCode::Up => self.move_node(-1, count),
            KeyCode::PageDown => self.move_node(10, count),
            KeyCode::PageUp => self.move_node(-10, count),
            KeyCode::Home => self.jump_node(0, count),
            KeyCode::End => self.jump_node(count.saturating_sub(1), count),
            KeyCode::Left => self.move_group(-1),
            KeyCode::Right => self.move_group(1),
            KeyCode::Enter => self.action_select_node(),
            _ => match Self::plain_char(&key) {
                Some('j') => self.move_node(1, count),
                Some('k') => self.move_node(-1, count),
                Some('h') | Some('[') => self.move_group(-1),
                Some('l') | Some(']') => self.move_group(1),
                Some('s') => self.action_toggle_core(),
                Some('t') => self.action_toggle_tun(),
                Some('p') => self.action_toggle_sysproxy(),
                Some('m') => self.action_cycle_mode(),
                Some('u') => self.action_update_active_sub(),
                Some('U') => self.action_update_all_subs(),
                Some('d') => self.action_test_selected_node(),
                Some('a') | Some('T') => {
                    let group = self.current_group().map(|g| g.name.clone());
                    self.action_test_group(group, None);
                }
                Some('c') => self.open_test_form(),
                Some('g') => self.action_update_geo(GeoTarget::Geoip),
                Some('G') => self.action_update_geo(GeoTarget::All),
                Some('r') => self.request_refresh(),
                _ => {}
            },
        }
    }

    fn handle_subs_key(&mut self, key: KeyEvent) {
        let count = self.subs.subscriptions.len();
        if key.code == KeyCode::Esc {
            self.subs_overlay = false;
            return;
        }
        match key.code {
            KeyCode::Down => self.move_sub(1, count),
            KeyCode::Up => self.move_sub(-1, count),
            KeyCode::Home => self.jump_sub(0, count),
            KeyCode::End => self.jump_sub(count.saturating_sub(1), count),
            KeyCode::Enter => self.action_use_selected_sub(),
            KeyCode::Delete => self.open_delete_sub_confirm(),
            _ => match Self::plain_char(&key) {
                Some('j') => self.move_sub(1, count),
                Some('k') => self.move_sub(-1, count),
                Some('g') => self.jump_sub(0, count),
                Some('G') => self.jump_sub(count.saturating_sub(1), count),
                Some('n') | Some('a') => self.open_add_sub(),
                Some('e') => self.open_edit_sub(0),
                Some('A') => self.open_edit_sub(2),
                Some('d') => self.open_delete_sub_confirm(),
                Some('u') => {
                    if let Some(sub) = self.current_sub() {
                        self.action_update_sub(sub.id.clone());
                    }
                }
                Some('U') => self.action_update_all_subs(),
                Some('r') => self.request_refresh(),
                Some('q') => self.subs_overlay = false,
                Some('?') => self.modal = Some(Modal::Help { scroll: 0 }),
                Some('i') => self.open_details(),
                _ => {}
            },
        }
    }

    fn move_node(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let cur = self.selected_node as i32 + delta;
        self.selected_node = cur.clamp(0, count as i32 - 1) as usize;
        self.nodes_list.select(Some(self.selected_node));
    }

    fn jump_node(&mut self, index: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.selected_node = index.min(count - 1);
        self.nodes_list = ListState::default();
        self.nodes_list.select(Some(self.selected_node));
    }

    fn move_group(&mut self, delta: i32) {
        if self.groups.is_empty() {
            return;
        }
        let cur = self.selected_group as i32 + delta;
        let next = cur.clamp(0, self.groups.len() as i32 - 1) as usize;
        if next != self.selected_group {
            self.selected_group = next;
            self.selected_node = 0;
            self.nodes_list = ListState::default();
            self.nodes_list.select(Some(0));
        }
    }

    fn move_sub(&mut self, delta: i32, count: usize) {
        if count == 0 {
            return;
        }
        let cur = self.selected_sub as i32 + delta;
        self.selected_sub = cur.clamp(0, count as i32 - 1) as usize;
        self.subs_list.select(Some(self.selected_sub));
    }

    fn jump_sub(&mut self, index: usize, count: usize) {
        if count == 0 {
            return;
        }
        self.selected_sub = index.min(count - 1);
        self.subs_list = ListState::default();
        self.subs_list.select(Some(self.selected_sub));
    }

    fn open_subscriptions_overlay(&mut self) {
        self.subs_overlay = true;
        self.last_sub_click = None;
        if let Some(active) = self.subs.active.as_deref()
            && let Some(idx) = self.subs.subscriptions.iter().position(|s| s.id == active)
        {
            self.selected_sub = idx;
        }
        self.selected_sub = self
            .selected_sub
            .min(self.subs.subscriptions.len().saturating_sub(1));
        self.subs_list
            .select(if self.subs.subscriptions.is_empty() {
                None
            } else {
                Some(self.selected_sub)
            });
    }

    fn open_details(&mut self) {
        self.modal = Some(Modal::Details { scroll: 0 });
    }
    fn open_node_editor(&mut self) {
        let Some(sub) = self.subs.active().cloned() else {
            self.toast(
                ToastLevel::Warn,
                "No active subscription. Press S to open Subscriptions and add one.",
            );
            return;
        };
        let masks = match self.engine.node_masks(None) {
            Ok((_, masks)) => masks,
            Err(e) => {
                self.toast(ToastLevel::Error, format!("Loading node masks: {e:#}"));
                return;
            }
        };
        let snapshot_proxies = match self.engine.active_snapshot_proxies() {
            Ok(list) => list,
            Err(e) => {
                self.toast(
                    ToastLevel::Error,
                    format!("Reading subscription nodes: {e:#}"),
                );
                return;
            }
        };
        let masked_set: HashSet<&str> = masks.iter().map(String::as_str).collect();
        let reserved = |name: &str| {
            matches!(
                name,
                "DIRECT"
                    | "REJECT"
                    | "GLOBAL"
                    | "PASS"
                    | "PASS-RULE"
                    | "COMPATIBLE"
                    | "REJECT-DROP"
            )
        };
        let group_kind = |kind: &str| {
            matches!(
                kind,
                "Selector" | "URLTest" | "Fallback" | "LoadBalance" | "Relay"
            )
        };
        let mut seen = HashSet::new();
        let mut entries = Vec::new();
        for (name, kind) in snapshot_proxies {
            if reserved(&name) || !seen.insert(name.clone()) {
                continue;
            }
            entries.push(NodeEditorEntry {
                masked: masked_set.contains(name.as_str()),
                was_masked: masked_set.contains(name.as_str()),
                name,
                kind,
            });
        }
        // Provider nodes (and any nodes only visible through live groups).
        for group in &self.groups {
            for node in &group.nodes {
                if reserved(&node.name) || group_kind(&node.kind) || !seen.insert(node.name.clone())
                {
                    continue;
                }
                entries.push(NodeEditorEntry {
                    masked: masked_set.contains(node.name.as_str()),
                    was_masked: masked_set.contains(node.name.as_str()),
                    name: node.name.clone(),
                    kind: node.kind.clone(),
                });
            }
        }
        // Preserve masked names that are not currently listed in the snapshot/groups.
        for name in &masks {
            if !reserved(name) && seen.insert(name.clone()) {
                entries.push(NodeEditorEntry {
                    name: name.clone(),
                    kind: "masked".into(),
                    masked: true,
                    was_masked: true,
                });
            }
        }
        if entries.is_empty() {
            self.toast(
                ToastLevel::Warn,
                "No nodes found in the active subscription; update it first.",
            );
            return;
        }
        self.modal = Some(Modal::NodeEditor(NodeEditor {
            subscription_id: sub.id,
            subscription_name: sub.name,
            entries,
            selected: 0,
        }));
    }

    fn open_add_sub(&mut self) {
        self.modal = Some(Modal::SubForm(SubForm {
            mode: SubFormMode::Add,
            name: TextInput::default(),
            url: TextInput::default(),
            auto_enabled: false,
            schedule: TextInput::new(&AutoUpdate::default().schedule.to_string()),
            focus: 0,
            error: None,
        }));
    }

    fn open_edit_sub(&mut self, focus: usize) {
        let Some(sub) = self.current_sub() else {
            self.toast(ToastLevel::Warn, "No subscription selected");
            return;
        };
        self.modal = Some(Modal::SubForm(SubForm {
            mode: SubFormMode::Edit {
                original: sub.clone(),
            },
            name: TextInput::new(&sub.name),
            url: TextInput::new(&sub.url),
            auto_enabled: sub.auto_update.enabled,
            schedule: TextInput::new(&sub.auto_update.schedule.to_string()),
            focus,
            error: None,
        }));
    }

    fn open_delete_sub_confirm(&mut self) {
        let Some(sub) = self.current_sub() else {
            self.toast(ToastLevel::Warn, "No subscription selected");
            return;
        };
        let extra = if self.subs.active.as_deref() == Some(sub.id.as_str()) {
            " It is the active subscription; another one will be activated if available, otherwise the core is stopped."
        } else {
            ""
        };
        self.modal = Some(Modal::Confirm {
            title: "Delete subscription".into(),
            message: format!("Delete `{}` [{}]?{extra}", sub.name, sub.id),
            action: ConfirmAction::DeleteSub {
                id: sub.id.clone(),
                name: sub.name.clone(),
            },
            confirm_focused: false,
        });
    }

    // -----------------------------------------------------------------------
    // Modal handling
    // -----------------------------------------------------------------------

    fn handle_modal_key(&mut self, key: KeyEvent, mut modal: Modal) {
        enum Outcome {
            Keep,
            Close,
            Confirm(ConfirmAction),
            SubmitSub,
            SubmitTest,
            ApplyNodeMasks,
        }
        let mut outcome = Outcome::Keep;
        match &mut modal {
            Modal::Help { scroll } | Modal::Details { scroll } => match key.code {
                KeyCode::Esc | KeyCode::Enter => outcome = Outcome::Close,
                KeyCode::Down => *scroll = scroll.saturating_add(1),
                KeyCode::Up => *scroll = scroll.saturating_sub(1),
                KeyCode::PageDown => *scroll = scroll.saturating_add(10),
                KeyCode::PageUp => *scroll = scroll.saturating_sub(10),
                KeyCode::Home => *scroll = 0,
                KeyCode::End => *scroll = usize::MAX,
                _ => match Self::plain_char(&key) {
                    Some('j') => *scroll = scroll.saturating_add(1),
                    Some('k') => *scroll = scroll.saturating_sub(1),
                    Some('q') | Some('?') | Some('i') => outcome = Outcome::Close,
                    _ => {}
                },
            },
            Modal::Confirm {
                action,
                confirm_focused,
                ..
            } => match key.code {
                KeyCode::Esc => outcome = Outcome::Close,
                KeyCode::Left | KeyCode::Right | KeyCode::Tab | KeyCode::BackTab => {
                    *confirm_focused = !*confirm_focused;
                }
                KeyCode::Enter => {
                    if *confirm_focused {
                        outcome = Outcome::Confirm(action.clone());
                    } else {
                        outcome = Outcome::Close;
                    }
                }
                _ => match Self::plain_char(&key) {
                    Some('y') | Some('Y') => outcome = Outcome::Confirm(action.clone()),
                    Some('n') | Some('N') | Some('q') => outcome = Outcome::Close,
                    _ => {}
                },
            },
            Modal::SubForm(form) => match key.code {
                KeyCode::Esc => outcome = Outcome::Close,
                KeyCode::Tab | KeyCode::Down => {
                    form.focus = (form.focus + 1) % 4;
                    form.error = None;
                }
                KeyCode::BackTab | KeyCode::Up => {
                    form.focus = (form.focus + 3) % 4;
                    form.error = None;
                }
                KeyCode::Char(' ') if form.focus == 2 => form.auto_enabled = !form.auto_enabled,
                KeyCode::Enter => outcome = Outcome::SubmitSub,
                _ => {
                    let input = match form.focus {
                        0 => Some(&mut form.name),
                        1 => Some(&mut form.url),
                        3 => Some(&mut form.schedule),
                        _ => None,
                    };
                    if input.is_some_and(|input| input.handle_key(key)) {
                        form.error = None;
                    }
                }
            },
            Modal::NodeEditor(editor) => {
                let count = editor.entries.len();
                match key.code {
                    KeyCode::Esc => outcome = Outcome::Close,
                    KeyCode::Up => {
                        editor.selected = editor.selected.saturating_sub(1);
                    }
                    KeyCode::Down => {
                        if editor.selected + 1 < count {
                            editor.selected += 1;
                        }
                    }
                    KeyCode::PageUp => editor.selected = editor.selected.saturating_sub(10),
                    KeyCode::PageDown => {
                        editor.selected = (editor.selected + 10).min(count.saturating_sub(1));
                    }
                    KeyCode::Home => editor.selected = 0,
                    KeyCode::End => editor.selected = count.saturating_sub(1),
                    KeyCode::Enter | KeyCode::Char(' ') => {
                        if let Some(entry) = editor.entries.get_mut(editor.selected) {
                            entry.masked = !entry.masked;
                        }
                    }
                    _ => match Self::plain_char(&key) {
                        Some('j') => {
                            if editor.selected + 1 < count {
                                editor.selected += 1;
                            }
                        }
                        Some('k') => editor.selected = editor.selected.saturating_sub(1),
                        Some('g') => editor.selected = 0,
                        Some('G') => editor.selected = count.saturating_sub(1),
                        Some('x') | Some('m') => {
                            if let Some(entry) = editor.entries.get_mut(editor.selected) {
                                entry.masked = !entry.masked;
                            }
                        }
                        Some('a') => outcome = Outcome::ApplyNodeMasks,
                        Some('q') | Some('?') => outcome = Outcome::Close,
                        _ => {}
                    },
                }
            }
            Modal::TestForm(form) => match key.code {
                KeyCode::Esc => outcome = Outcome::Close,
                KeyCode::Tab | KeyCode::Down | KeyCode::BackTab | KeyCode::Up => {
                    form.focus = (form.focus + 1) % 2;
                    form.error = None;
                }
                KeyCode::Enter => outcome = Outcome::SubmitTest,
                _ => {
                    let input = if form.focus == 0 {
                        &mut form.url
                    } else {
                        &mut form.timeout
                    };
                    if input.handle_key(key) {
                        form.error = None;
                    }
                }
            },
        }

        if !matches!(outcome, Outcome::Keep | Outcome::Close)
            && let Some(busy) = &self.busy
        {
            let msg = format!("{} is still running. Retry when finished.", busy.label);
            match &mut modal {
                Modal::SubForm(form) => form.error = Some(msg),
                Modal::TestForm(form) => form.error = Some(msg),
                _ => self.toast(ToastLevel::Warn, msg),
            }
            self.modal = Some(modal);
            return;
        }

        match outcome {
            Outcome::Keep => self.modal = Some(modal),
            Outcome::Close => self.modal = None,
            Outcome::Confirm(action) => {
                self.modal = None;
                self.execute_confirm(action);
            }
            Outcome::SubmitSub => {
                let Modal::SubForm(form) = &modal else { return };
                let result = self.validate_sub_form(form);
                match result {
                    Ok((name, url, settings)) => {
                        self.modal = None;
                        self.submit_sub_form(form.mode.clone(), name, url, settings);
                    }
                    Err(msg) => {
                        if let Modal::SubForm(form) = &mut modal {
                            form.error = Some(msg);
                        }
                        self.modal = Some(modal);
                    }
                }
            }
            Outcome::ApplyNodeMasks => {
                let Modal::NodeEditor(editor) = &modal else {
                    return;
                };
                let masks: Vec<String> = editor
                    .entries
                    .iter()
                    .filter(|entry| entry.masked)
                    .map(|entry| entry.name.clone())
                    .collect();
                let changed = editor
                    .entries
                    .iter()
                    .any(|entry| entry.masked != entry.was_masked);
                let sub_id = editor.subscription_id.clone();
                let _sub_name = editor.subscription_name.clone();
                self.modal = None;
                if !changed {
                    self.toast(ToastLevel::Info, "No node mask changes");
                    return;
                }
                self.spawn_job("Applying node masks", move |engine, _tx| {
                    let out = engine.set_node_masks(Some(&sub_id), &masks)?;
                    let mut msg = format!(
                        "Node masks saved for `{}` ({} masked)",
                        out.subscription_name, out.masked
                    );
                    if out.reloaded {
                        msg.push_str("; core reloaded");
                    } else if out.active {
                        msg.push_str("; applies on next start");
                    }
                    Ok(msg)
                });
            }
            Outcome::SubmitTest => {
                let Modal::TestForm(form) = &modal else {
                    return;
                };
                let url = form.url.value().trim().to_string();
                let timeout_raw = form.timeout.value().trim().to_string();
                let validation = (|| -> Result<(String, u64)> {
                    crate::config::validate_http_url("test URL", &url)?;
                    let timeout: u64 = timeout_raw
                        .parse()
                        .map_err(|_| anyhow!("timeout must be a number of milliseconds"))?;
                    if !(100..=60_000).contains(&timeout) {
                        bail!("timeout must be between 100 and 60000 ms");
                    }
                    Ok((url, timeout))
                })();
                match validation {
                    Ok((url, timeout)) => {
                        self.modal = None;
                        let group = self.current_group().map(|g| g.name.clone());
                        self.action_test_group(group, Some((Some(url), Some(timeout))));
                    }
                    Err(e) => {
                        if let Modal::TestForm(form) = &mut modal {
                            form.error = Some(e.to_string());
                        }
                        self.modal = Some(modal);
                    }
                }
            }
        }
    }

    fn validate_sub_form(
        &self,
        form: &SubForm,
    ) -> std::result::Result<(Option<String>, String, AutoUpdate), String> {
        let name_raw = form.name.value().trim().to_string();
        let url_raw = form.url.value().trim().to_string();
        if url_raw.is_empty() {
            return Err("Subscription URL cannot be empty".into());
        }
        let url = validate_subscription_url(&url_raw).map_err(|e| e.to_string())?;
        let name = if name_raw.is_empty() {
            match form.mode {
                SubFormMode::Add => None,
                SubFormMode::Edit { .. } => return Err("Subscription name cannot be empty".into()),
            }
        } else {
            Some(validate_display_name("subscription", &name_raw).map_err(|e| e.to_string())?)
        };
        let settings = AutoUpdate {
            enabled: form.auto_enabled,
            schedule: form
                .schedule
                .value()
                .parse()
                .map_err(|e: anyhow::Error| e.to_string())?,
        };
        Ok((name, url, settings))
    }

    fn execute_confirm(&mut self, action: ConfirmAction) {
        match action {
            ConfirmAction::DeleteSub { id, .. } => {
                self.spawn_job("Deleting subscription", move |engine, _tx| {
                    let out = engine.remove_subscription(&id)?;
                    let mut msg = format!("Removed subscription `{}`", out.removed.name);
                    if let Some(next) = out.new_active {
                        msg.push_str(&format!("; active is now `{}`", next.name));
                    } else if out.stopped_core {
                        msg.push_str("; no subscriptions remain and the core was stopped");
                    }
                    Ok(msg)
                });
            }
        }
    }

    // -----------------------------------------------------------------------
    // Background jobs
    // -----------------------------------------------------------------------

    fn spawn_job<F>(&mut self, label: &str, job: F)
    where
        F: FnOnce(Engine, Sender<TuiEvent>) -> Result<String> + Send + 'static,
    {
        if let Some(busy) = &self.busy {
            let label = busy.label.clone();
            self.toast(
                ToastLevel::Warn,
                format!("`{label}` is still running; wait for it to finish"),
            );
            return;
        }
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        let worker_tx = self.tx.clone();
        match Builder::new().spawn(move || {
            let result = job(engine, worker_tx).map_err(|e| format!("{e:#}"));
            let _ = tx.send(TuiEvent::JobDone { result });
        }) {
            Ok(_) => {
                self.busy = Some(Busy {
                    label: label.into(),
                    started: Instant::now(),
                })
            }
            Err(e) => self.toast(ToastLevel::Error, format!("Starting {label}: {e}")),
        }
    }

    fn action_toggle_core(&mut self) {
        let running = self.status.running;
        if running {
            if self
                .engine
                .live_core_state()
                .is_some_and(|state| !state.detached)
            {
                self.toast(
                    ToastLevel::Warn,
                    "Core is managed by a foreground process (systemd?). Stop/restart it with systemctl or that process.",
                );
                return;
            }
            self.spawn_job("Stopping core", |engine, _tx| {
                let out = engine.stop_core()?;
                Ok(if out.was_running {
                    format!("Core stopped (pid {}).", out.pid.unwrap_or_default())
                } else if out.stale_cleaned {
                    "Removed stale core state (core was not running)".into()
                } else {
                    "Core is not running".into()
                })
            });
        } else {
            if self.subs.active().is_none() {
                self.toast(
                    ToastLevel::Warn,
                    "No active subscription. Press S to open Subscriptions and add one.",
                );
                return;
            }
            if self.cfg.tun.enable
                && let Ok(Some(core)) = self.engine.tun_core_needing_elevation()
            {
                self.tun_elevation = Some((core, TunRetry::StartCore));
                return;
            }
            self.spawn_job("Starting core", |engine, _tx| {
                let out = engine.start_core()?;
                let mut msg = if out.already_running {
                    format!(
                        "Core already running (pid {}, mihomo {})",
                        out.state.pid, out.version.version
                    )
                } else {
                    format!(
                        "Core started (pid {}, mihomo {})",
                        out.state.pid, out.version.version
                    )
                };
                if !out.warnings.is_empty() {
                    msg.push_str(&format!("; warnings: {}", out.warnings.join("; ")));
                }
                Ok(msg)
            });
        }
    }

    fn action_toggle_tun(&mut self) {
        let enable = !self.cfg.tun.enable;
        if enable
            && self.engine.live_core_state().is_some_and(|s| s.detached)
            && let Ok(Some(core)) = self.engine.tun_core_needing_elevation()
        {
            self.tun_elevation = Some((core, TunRetry::ToggleOn));
            return;
        }
        self.spawn_job(
            if enable {
                "Enabling TUN"
            } else {
                "Disabling TUN"
            },
            move |engine, _tx| {
                let change = engine.set_tun(enable)?;
                Ok(match change {
                    crate::engine::TunChange::Restarted(start) => format!(
                        "TUN {}; core restarted (pid {}, mihomo {})",
                        if enable { "enabled" } else { "disabled" },
                        start.state.pid,
                        start.version.version
                    ),
                    crate::engine::TunChange::Unchanged => format!(
                        "TUN is already {}",
                        if enable { "enabled" } else { "disabled" }
                    ),
                    crate::engine::TunChange::RestartRequired => format!(
                        "TUN {} (saved; restart the service/core to apply)",
                        if enable { "enabled" } else { "disabled" }
                    ),
                    crate::engine::TunChange::Saved => format!(
                        "TUN {} (saved; takes effect on next core start)",
                        if enable { "enabled" } else { "disabled" }
                    ),
                })
            },
        );
    }

    /// Hand a pending privilege request to the terminal loop so it can leave
    /// raw mode before running `sudo setcap`.
    pub(crate) fn take_tun_elevation(&mut self) -> Option<(PathBuf, TunRetry)> {
        self.tun_elevation.take()
    }

    /// Retry the action that requested TUN privileges after elevation succeeds.
    pub(crate) fn retry_tun_action(&mut self, retry: TunRetry) {
        match retry {
            TunRetry::ToggleOn => self.action_toggle_tun(),
            TunRetry::StartCore => self.action_toggle_core(),
        }
    }

    pub(crate) fn tun_elevation_failed(&mut self, message: &str) {
        self.toast(
            ToastLevel::Error,
            format!("TUN privilege elevation failed: {message}"),
        );
    }

    fn action_toggle_sysproxy(&mut self) {
        let enable = !self.cfg.system_proxy.enable;
        self.spawn_job(
            if enable {
                "Enabling system proxy"
            } else {
                "Disabling system proxy"
            },
            move |engine, _tx| {
                let st = engine.set_system_proxy(enable)?;
                if enable && !st.active {
                    Ok(format!(
                        "System proxy preference saved ({})",
                        if engine.live_core_state().is_some() {
                            "core not ready"
                        } else {
                            "core is stopped; applies on next start"
                        }
                    ))
                } else if enable {
                    Ok(format!(
                        "System proxy ON via {}",
                        st.active_backend
                            .unwrap_or_else(|| st.resolved_backend.as_str().to_string())
                    ))
                } else {
                    Ok("System proxy OFF".to_string())
                }
            },
        );
    }

    fn action_update_active_sub(&mut self) {
        let Some(sub) = self.subs.active() else {
            self.toast(
                ToastLevel::Warn,
                "No active subscription. Press S to open Subscriptions and add one.",
            );
            return;
        };
        let id = sub.id.clone();
        self.spawn_job("Updating active subscription", move |engine, _tx| {
            let sub = engine.update_subscription(&id)?;
            Ok(format!(
                "Updated `{}` ({})",
                sub.name,
                format_time_short(sub.updated_at)
            ))
        });
    }

    fn action_update_geo(&mut self, target: GeoTarget) {
        let label = match target {
            GeoTarget::Geoip => "Updating GeoIP.dat",
            GeoTarget::Geosite => "Updating GeoSite.dat",
            GeoTarget::Mmdb => "Updating Country.mmdb",
            GeoTarget::Asn => "Updating ASN.mmdb",
            GeoTarget::All => "Updating all geo databases",
        };
        self.spawn_job(label, move |engine, _tx| {
            let out = engine.update_geo(target, None)?;
            let names: Vec<String> = out
                .updated
                .iter()
                .map(|u| format!("{} ({})", u.filename, human_size(u.size)))
                .collect();
            let mut msg = format!("Updated {}", names.join(", "));
            if out.restarted_core {
                msg.push_str("; core restarted");
            } else if out.restart_required {
                msg.push_str("; restart service/core to apply");
            }
            Ok(msg)
        });
    }

    fn action_test_selected_node(&mut self) {
        let Some(group) = self.current_group() else {
            self.toast(
                ToastLevel::Warn,
                "No proxy group available; start the core first",
            );
            return;
        };
        let Some(node) = group.nodes.get(self.selected_node) else {
            self.toast(ToastLevel::Warn, "No node selected");
            return;
        };
        let node_name = node.name.clone();
        let opts = match TestOptions::with_overrides(&self.cfg, None, None, None) {
            Ok(o) => o,
            Err(e) => {
                self.toast(ToastLevel::Error, e.to_string());
                return;
            }
        };
        let node_for_msg = node_name.clone();
        self.spawn_job(
            &format!("Testing {}", fit_label(&node_name)),
            move |engine, tx| {
                let targets = vec![node_name.clone()];
                let results = engine.test_targets(&targets, &opts, |_i, name, outcome| {
                    let _ = tx.send(TuiEvent::DelayUpdate {
                        node: name.to_string(),
                        outcome: outcome.clone(),
                    });
                })?;
                match results.into_iter().next() {
                    Some((_, outcome)) => Ok(format!("{node_for_msg}: {outcome}")),
                    None => Ok("No result".into()),
                }
            },
        );
    }

    fn action_test_group(
        &mut self,
        group: Option<String>,
        custom: Option<(Option<String>, Option<u64>)>,
    ) {
        let (url, timeout) = match custom {
            Some((u, t)) => (u, t),
            None => (None, None),
        };
        let opts = match TestOptions::with_overrides(&self.cfg, url, timeout, None) {
            Ok(o) => o,
            Err(e) => {
                self.toast(ToastLevel::Error, e.to_string());
                return;
            }
        };
        let label = match &group {
            Some(g) => format!("Testing group {}", fit_label(g)),
            None => "Testing proxy group".to_string(),
        };
        self.spawn_job(&label, move |engine, tx| {
            let groups = engine.groups()?;
            let gname = group
                .or_else(|| engine.default_test_group(&groups))
                .ok_or_else(|| anyhow!("no proxy groups available; is the core running?"))?;
            let grp = groups
                .into_iter()
                .find(|g| g.name == gname)
                .ok_or_else(|| anyhow!("proxy group `{gname}` not found"))?;
            let targets: Vec<String> = grp.nodes.into_iter().map(|n| n.name).collect();
            if targets.is_empty() {
                bail!("group `{gname}` has no nodes");
            }
            let results = engine.test_targets(&targets, &opts, |_i, name, outcome| {
                let _ = tx.send(TuiEvent::DelayUpdate {
                    node: name.to_string(),
                    outcome: outcome.clone(),
                });
            })?;
            let ok = results
                .iter()
                .filter(|(_, o)| matches!(o, DelayOutcome::Ok { .. }))
                .count();
            let failed = results.len().saturating_sub(ok);
            Ok(format!(
                "Test `{gname}` done: {ok} ok, {failed} failed/timeout"
            ))
        });
    }

    fn open_test_form(&mut self) {
        if self.current_group().is_none() {
            self.toast(
                ToastLevel::Warn,
                "No proxy group available; start the core first",
            );
            return;
        }
        self.modal = Some(Modal::TestForm(TestForm {
            url: TextInput::new(&self.cfg.test.url),
            timeout: TextInput::new(&self.cfg.test.timeout_ms.to_string()),
            focus: 0,
            error: None,
        }));
    }

    fn action_select_node(&mut self) {
        let Some(group) = self.current_group() else {
            return;
        };
        let kind = group.kind.clone();
        let group_name = group.name.clone();
        let Some(node) = group.nodes.get(self.selected_node) else {
            return;
        };
        let node_name = node.name.clone();
        if node.selected {
            self.toast(
                ToastLevel::Info,
                format!("{group_name} already uses {node_name}"),
            );
            return;
        }
        if !kind.eq_ignore_ascii_case("Selector") {
            self.toast(
                ToastLevel::Warn,
                format!("`{group_name}` is a {kind} group and cannot be selected manually"),
            );
            return;
        }
        self.spawn_job("Switching node", move |engine, _tx| {
            let msg = engine.select_node(Some(group_name.as_str()), node_name.as_str(), None)?;
            Ok(format!("Selected {msg}"))
        });
    }

    fn action_set_mode(&mut self, mode: ProxyMode) {
        if self.cfg.proxy.mode == mode {
            self.toast(ToastLevel::Info, format!("Mode is already {mode}"));
            return;
        }
        self.spawn_job("Changing mode", move |engine, _tx| {
            engine.set_mode(mode)?;
            Ok(format!("Mode set to {mode}"))
        });
    }

    fn action_cycle_mode(&mut self) {
        let next = match self.cfg.proxy.mode {
            ProxyMode::Rule => ProxyMode::Global,
            ProxyMode::Global => ProxyMode::Direct,
            ProxyMode::Direct => ProxyMode::Rule,
        };
        self.action_set_mode(next);
    }

    /// Node (or group) used by the Overview website test tiles: the current
    /// selection of the first non-GLOBAL proxy group, falling back to GLOBAL.
    pub fn primary_proxy_target(&self) -> Option<String> {
        let group = self
            .groups
            .iter()
            .find(|g| g.name != "GLOBAL")
            .or_else(|| self.groups.first())?;
        Some(
            group
                .now
                .clone()
                .filter(|now| !now.trim().is_empty())
                .unwrap_or_else(|| group.name.clone()),
        )
    }

    /// Start all four Overview website probes (used by the `[ Test all ]` title button).
    fn action_test_all_sites(&mut self) {
        if !self.status.running {
            self.toast(
                ToastLevel::Warn,
                "Core is not running. Start it with the Core switch first.",
            );
            return;
        }
        for index in 0..SITE_TESTS.len() {
            if !self.site_running[index] {
                self.action_test_site(index);
            }
        }
    }

    /// Run one website probe tile in the background without blocking other UI actions.
    fn action_test_site(&mut self, index: usize) {
        let Some((_, _, url)) = SITE_TESTS.get(index).copied() else {
            return;
        };
        if !self.status.running {
            self.toast(
                ToastLevel::Warn,
                "Core is not running. Start it with the Core switch first.",
            );
            return;
        }
        if self.site_running[index] {
            return;
        }
        let Some(target) = self.primary_proxy_target() else {
            self.toast(ToastLevel::Warn, "No proxy group available for testing");
            return;
        };
        let opts =
            match TestOptions::with_overrides(&self.cfg, Some(url.to_string()), None, Some(1)) {
                Ok(opts) => opts,
                Err(e) => {
                    self.toast(ToastLevel::Error, e.to_string());
                    return;
                }
            };
        self.site_running[index] = true;
        self.site_results[index] = None;
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        let generation = self.site_generation;
        if let Err(e) = Builder::new().spawn(move || {
            let outcome = match engine.test_targets(&[target], &opts, |_, _, _| {}) {
                Ok(mut results) => results
                    .pop()
                    .map(|(_, outcome)| outcome)
                    .unwrap_or_else(|| DelayOutcome::Failed {
                        message: "no result".to_string(),
                    }),
                Err(e) => DelayOutcome::Failed {
                    message: format!("{e:#}"),
                },
            };
            let _ = tx.send(TuiEvent::SiteDone {
                index,
                generation,
                outcome,
            });
        }) {
            self.site_running[index] = false;
            self.toast(ToastLevel::Error, format!("Starting website test: {e}"));
        }
    }

    // Subscription actions

    fn submit_sub_form(
        &mut self,
        mode: SubFormMode,
        name: Option<String>,
        url: String,
        settings: AutoUpdate,
    ) {
        match mode {
            SubFormMode::Add => {
                self.spawn_job("Adding subscription", move |engine, _tx| {
                    let sub = engine.add_subscription_with_auto_update(
                        name.as_deref(),
                        &url,
                        false,
                        settings,
                    )?;
                    Ok(format!("Added subscription `{}` [{}]", sub.name, sub.id))
                });
            }
            SubFormMode::Edit { original } => {
                self.spawn_job("Saving subscription", move |engine, _tx| {
                    let sub = engine.edit_subscription_with_auto_update(
                        &original,
                        name.as_deref().filter(|n| *n != original.name),
                        (url != original.url).then_some(url.as_str()),
                        (settings != original.auto_update).then_some(settings),
                    )?;
                    Ok(format!("Saved subscription `{}`", sub.name))
                });
            }
        }
    }

    fn action_use_selected_sub(&mut self) {
        let Some(sub) = self.current_sub() else {
            self.toast(ToastLevel::Warn, "No subscription selected");
            return;
        };
        let id = sub.id.clone();
        if self.subs.active.as_deref() == Some(id.as_str()) {
            self.toast(
                ToastLevel::Info,
                format!("`{}` is already active", sub.name),
            );
            return;
        }
        self.spawn_job("Switching subscription", move |engine, _tx| {
            let running = engine.live_core_state().is_some();
            let sub = engine.use_subscription(&id)?;
            Ok(format!(
                "Active subscription: `{}`{}",
                sub.name,
                if running { " (core reloaded)" } else { "" }
            ))
        });
    }

    fn action_update_sub(&mut self, id: String) {
        self.spawn_job("Updating subscription", move |engine, _tx| {
            let sub = engine.update_subscription(&id)?;
            Ok(format!(
                "Updated `{}` ({})",
                sub.name,
                format_time_short(sub.updated_at)
            ))
        });
    }

    fn action_update_all_subs(&mut self) {
        if self.subs.subscriptions.is_empty() {
            self.toast(ToastLevel::Info, "No subscriptions to update");
            return;
        }
        self.spawn_job("Updating all subscriptions", move |engine, _tx| {
            let results = engine.update_all_subscriptions()?;
            let mut ok = 0usize;
            let mut errors = Vec::new();
            for (old, res) in results {
                match res {
                    Ok(_) => ok += 1,
                    Err(e) => errors.push(format!("{}: {e:#}", old.name)),
                }
            }
            if errors.is_empty() {
                Ok(format!("Updated {ok} subscription(s)"))
            } else {
                bail!(
                    "Updated {ok}, failed {}: {}",
                    errors.len(),
                    errors.join("; ")
                )
            }
        });
    }

    /// True when the system proxy should be presented as "armed" (desired on,
    /// core not running yet).
    pub fn sysproxy_armed(&self) -> bool {
        self.cfg.system_proxy.enable && !self.status.system_proxy.active
    }

    /// Human summary for the header or overview.
    pub fn sysproxy_label(&self) -> String {
        if self.status.system_proxy.active {
            "ON".to_string()
        } else if self.cfg.system_proxy.enable {
            "armed".to_string()
        } else {
            "off".to_string()
        }
    }

    pub fn tun_label(&self) -> String {
        match (self.status.running, self.status.active_tun) {
            (true, Some(true)) => "ON".to_string(),
            (true, Some(false)) => "off".to_string(),
            _ => {
                if self.cfg.tun.enable {
                    "armed".to_string()
                } else {
                    "off".to_string()
                }
            }
        }
    }

    pub fn system_proxy_detail(&self) -> String {
        let st = &self.status.system_proxy;
        let mut s = st.to_string();
        if self.cfg.system_proxy.backend == SystemProxyBackend::Env && st.active {
            s.push_str(" — hook: eval \"$(clush shell-hook)\"");
        }
        s
    }
}

fn rect_contains(rect: Rect, column: u16, row: u16) -> bool {
    rect.width > 0
        && rect.height > 0
        && column >= rect.x
        && column < rect.x.saturating_add(rect.width)
        && row >= rect.y
        && row < rect.y.saturating_add(rect.height)
}

fn fit_label(text: &str) -> String {
    if text.chars().count() <= 24 {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(23).collect();
        out.push('…');
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn test_app() -> (std::path::PathBuf, App) {
        let home =
            std::env::temp_dir().join(format!("clush-tui-app-test-{}", crate::util::random_hex(6)));
        let engine = Engine::new(&home, None).unwrap();
        let app = App::new(engine).unwrap();
        (home, app)
    }

    #[test]
    fn overlays_and_help_navigation() {
        let (home, mut app) = test_app();
        // S opens the floating Subscriptions manager; Esc closes it.
        app.on_key(key(KeyCode::Char('S')));
        assert!(app.subs_overlay);
        app.on_key(key(KeyCode::Esc));
        assert!(!app.subs_overlay);
        // i opens the floating Details view.
        app.on_key(key(KeyCode::Char('i')));
        assert!(matches!(app.modal, Some(Modal::Details { .. })));
        app.on_key(key(KeyCode::Char('j')));
        app.on_key(key(KeyCode::Char('j')));
        match &app.modal {
            Some(Modal::Details { scroll }) => assert_eq!(*scroll, 2),
            other => panic!("expected details modal, got {other:?}"),
        }
        app.on_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        // ? opens Help, j/k scroll, Esc closes.
        app.on_key(key(KeyCode::Char('?')));
        assert!(matches!(app.modal, Some(Modal::Help { .. })));
        app.on_key(key(KeyCode::Char('j')));
        match &app.modal {
            Some(Modal::Help { scroll }) => assert_eq!(*scroll, 1),
            other => panic!("expected help modal, got {other:?}"),
        }
        app.on_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        // q quits when no job is running.
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.should_quit);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn invalid_subscription_form_stays_open_with_error() {
        let (home, mut app) = test_app();
        app.on_key(key(KeyCode::Char('S')));
        app.on_key(key(KeyCode::Char('n')));
        assert!(matches!(app.modal, Some(Modal::SubForm(_))));
        for ch in "Bad".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Tab));
        for ch in "ftp://example.com/sub".chars() {
            app.on_key(key(KeyCode::Char(ch)));
        }
        app.on_key(key(KeyCode::Enter));
        match &app.modal {
            Some(Modal::SubForm(form)) => {
                assert_eq!(form.name.value(), "Bad");
                assert_eq!(form.url.value(), "ftp://example.com/sub");
                assert!(
                    form.error
                        .as_deref()
                        .unwrap_or("")
                        .contains("must start with")
                );
            }
            other => panic!("expected sub form to remain open, got {other:?}"),
        }
        // Ctrl-U clears the focused URL field and the error.
        app.on_key(KeyEvent::new(KeyCode::Char('u'), KeyModifiers::CONTROL));
        match &app.modal {
            Some(Modal::SubForm(form)) => {
                assert_eq!(form.url.value(), "");
                assert!(form.error.is_none());
            }
            _ => panic!("form closed unexpectedly"),
        }
        // Esc cancels the form but keeps the Subscriptions overlay open.
        app.on_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        assert!(app.subs_overlay);
        app.on_key(key(KeyCode::Esc));
        assert!(!app.subs_overlay);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn subscription_overlay_confirm_flow() {
        let (home, mut app) = test_app();
        app.subs
            .subscriptions
            .push(crate::subscriptions::Subscription {
                id: "abc123".into(),
                name: "Test".into(),
                url: "https://example.com/sub.yaml".into(),
                created_at: 0,
                updated_at: 0,
                auto_update: Default::default(),
            });
        app.on_key(key(KeyCode::Char('S')));
        app.on_key(key(KeyCode::Char('d')));
        assert!(matches!(app.modal, Some(Modal::Confirm { .. })));
        assert!(app.subs_overlay);
        app.on_key(key(KeyCode::Char('n')));
        assert!(app.modal.is_none());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn busy_submission_preserves_form_and_focus() {
        let (home, mut app) = test_app();
        app.open_add_sub();
        app.on_paste("Example");
        app.on_key(key(KeyCode::Tab));
        app.on_paste("https://example.org/sub");
        app.busy = Some(Busy {
            label: "Updating".into(),
            started: Instant::now(),
        });
        app.on_key(key(KeyCode::Enter));
        let Some(Modal::SubForm(form)) = &app.modal else {
            panic!("lost form")
        };
        assert_eq!(form.name.value(), "Example");
        assert_eq!(form.url.value(), "https://example.org/sub");
        assert_eq!(form.focus, 1);
        assert!(form.error.as_ref().unwrap().contains("Updating"));
        app.on_key(key(KeyCode::Esc));
        assert!(app.modal.is_none());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn old_site_probe_cannot_overwrite_new_target() {
        let (home, mut app) = test_app();
        let generation = app.site_generation;
        app.site_target = Some("previous".into());
        app.site_running[0] = true;
        app.refresh_snapshot().unwrap();
        assert!(!app.site_running[0]);
        app.status.running = true;
        app.site_running[0] = true;
        app.tx
            .send(TuiEvent::SiteDone {
                index: 0,
                generation,
                outcome: DelayOutcome::Timeout,
            })
            .unwrap();
        app.pump_events();
        assert!(app.site_running[0]);
        assert!(app.site_results[0].is_none());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn main_mode_key_refreshes_after_inflight_read() {
        let (home, mut app) = test_app();
        // A completed read from before the mode change is still queued.
        app.request_refresh();
        app.on_key(key(KeyCode::Char('m')));
        assert!(app.busy.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.busy.is_some() || app.refresh.is_some() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            app.pump_events();
            app.on_tick();
        }
        assert_eq!(app.cfg.proxy.mode, ProxyMode::Global);
        assert_eq!(app.status.mode, ProxyMode::Global);
        assert!(app.refresh_error.is_none());
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn node_editor_masks_and_applies_without_deleting_nodes() {
        let home =
            std::env::temp_dir().join(format!("clush-node-edit-{}", crate::util::random_hex(6)));
        std::fs::create_dir_all(&home).unwrap();
        let source = home.join("sub.yaml");
        std::fs::write(
            &source,
            r#"
proxies:
  - name: n1
    type: ss
    server: 127.0.0.1
    port: 1
    cipher: aes-128-gcm
    password: x
  - name: n2
    type: ss
    server: 127.0.0.1
    port: 2
    cipher: aes-128-gcm
    password: x
proxy-groups:
  - name: Proxy
    type: select
    proxies: [n1, n2, DIRECT]
rules:
  - MATCH,Proxy
"#,
        )
        .unwrap();
        let engine = Engine::new(&home, None).unwrap();
        engine
            .add_subscription(None, &format!("file://{}", source.display()), true)
            .unwrap();
        let mut app = App::new(engine).unwrap();
        app.on_key(key(KeyCode::Char('e')));
        let Some(Modal::NodeEditor(editor)) = &app.modal else {
            panic!("expected node editor");
        };
        assert_eq!(
            editor
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["n1", "n2"]
        );
        // Select n2, toggle its mask, and apply.
        app.on_key(key(KeyCode::Char('j')));
        app.on_key(key(KeyCode::Char(' ')));
        match &app.modal {
            Some(Modal::NodeEditor(editor)) => {
                assert!(!editor.entries[0].masked);
                assert!(editor.entries[1].masked);
            }
            other => panic!("expected node editor, got {other:?}"),
        }
        app.on_key(key(KeyCode::Char('a')));
        assert!(app.modal.is_none());
        assert!(app.busy.is_some());
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.busy.is_some() || app.refresh.is_some() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
            app.pump_events();
            app.on_tick();
        }
        let (_, masks) = app.engine.node_masks(None).unwrap();
        assert_eq!(masks, vec!["n2".to_string()]);
        let yaml = std::fs::read_to_string(app.engine.paths.runtime_config()).unwrap();
        let runtime: serde_yaml::Value = serde_yaml::from_str(&yaml).unwrap();
        let proxies: Vec<&str> = runtime["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|p| p["name"].as_str())
            .collect();
        assert_eq!(proxies, vec!["n1", "n2"]);
        let group = runtime["proxy-groups"]
            .as_sequence()
            .unwrap()
            .iter()
            .find(|g| g["name"].as_str() == Some("Proxy"))
            .unwrap();
        let members: Vec<&str> = group["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert_eq!(members, vec!["n1", "DIRECT"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn cannot_quit_while_a_job_is_running() {
        let (home, mut app) = test_app();
        app.busy = Some(Busy {
            label: "Testing".into(),
            started: Instant::now(),
        });
        app.on_key(key(KeyCode::Char('q')));
        assert!(!app.should_quit);
        assert!(matches!(
            app.active_toast().map(|t| t.level),
            Some(ToastLevel::Warn)
        ));
        app.busy = None;
        app.on_key(key(KeyCode::Char('q')));
        assert!(app.should_quit);
        let _ = std::fs::remove_dir_all(home);
    }
}
