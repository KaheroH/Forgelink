//! Application state and the operations on it, independent of how it's drawn.
//!
//! Slow work (HTTP, `task`, `timew`) runs on the tokio runtime and reports back as a `Msg` over
//! a channel. The UI thread never awaits: it draws, polls keys, and drains messages. That keeps
//! the event loop simple and means the terminal can be handed to `$EDITOR` at any moment.
//!
//! Each job carries the span it was spawned in, so its result is handled, and logged, under
//! the same trace ID as the key that started it.

mod adhoc;
mod lists;
mod media;
pub use adhoc::{AdHoc, LogPick, parse_new_listened, parse_new_played, parse_new_reached, parse_progress, progress_prompt, progress_target, split_day};
pub use media::{
    Finishing, Pending, finishing, fmt_minutes, reached_prompt, session_reached, split_note, split_of, split_prompt, time_left,
    unit_minutes,
};
mod planning;
mod words;

pub use planning::DayMove;

use std::collections::{HashMap, HashSet};
use std::pin::Pin;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Days, Local, NaiveDate, Utc};
use tracing::{Instrument, Span, debug, info, info_span, warn};

use crate::config::{Config, PlanConfig, TimeMode};
use crate::forge::{self, Forge, ForgeAction};
use crate::keys::{Action, Keymap};
use crate::model::{Comment, Epic, WorkItem, merge_duplicates};
use crate::plan;
use crate::review::Review;
use crate::sort::{self, EpicRow, EpicSort, ItemSort, Priority, PriorityMap, Sort};
use crate::store::{Saved, Store};
use crate::trace;
use crate::tracker::taskwarrior::Taskwarrior;
use crate::tracker::{self, DayLog, Status, Tracker};

/// How often tracking is re-read even when the timew watcher is quiet (or unavailable).
const STATUS_EVERY: Duration = Duration::from_secs(60);
/// Timewarrior rewrites a file in several steps; wait for it to settle before reading.
const TIMEW_SETTLE: Duration = Duration::from_millis(200);

pub struct Row {
    pub item: WorkItem,
    pub priority: Option<Priority>,
}

impl Row {
    /// Whether the `/` filter keeps this row. `needle` is already lowercase.
    fn matches(&self, needle: &str) -> bool {
        let item = &self.item;
        needle.is_empty()
            || [&item.title, &item.reference, &item.project, &item.forge]
                .into_iter()
                .chain(&item.labels)
                .any(|s| s.to_lowercase().contains(needle))
    }
}

/// Why a row is left out of the list until `W` asks for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deferred {
    /// Its start date is still ahead.
    Waiting,
    /// Reviewed, and hidden until this day.
    Reviewed(NaiveDate),
}

pub struct ForgeState {
    pub name: String,
    pub items: Vec<WorkItem>,
    pub error: Option<String>,
    pub loading: bool,
    pub fetched_at: Option<DateTime<Local>>,
    pub epics: Vec<Epic>,
    pub epic_error: Option<String>,
}

impl ForgeState {
    fn new(name: &str) -> Self {
        ForgeState {
            name: name.into(),
            items: vec![],
            error: None,
            loading: false,
            fetched_at: None,
            epics: vec![],
            epic_error: None,
        }
    }
}

/// Comments as fetched for one version of an item. A newer `updated_at` on the item means
/// something happened (often a new comment), so they're fetched again.
pub struct Comments {
    pub updated_at: DateTime<Utc>,
    pub result: Result<Vec<Comment>, String>,
}

pub struct Message {
    pub text: String,
    pub error: bool,
    pub at: Instant,
}

/// Everything panes are allowed to read.
pub struct AppState {
    pub forges: Vec<ForgeState>,
    pub rows: Vec<Row>,
    pub selected: Option<String>,
    pub filter: String,
    /// URL of the epic the items list is narrowed to.
    pub epic_filter: Option<String>,
    /// The area the items list is narrowed to, from Enter in the areas pane.
    pub area_filter: Option<String>,
    /// Show items that are waiting or reviewed.
    pub show_deferred: bool,
    /// Show chunks in the items list as rows of their own, rather than folded into their issue.
    pub show_chunks: bool,
    /// Reviews, hidden forges and hidden areas, as last saved.
    pub saved: Saved,
    /// Shared rather than per pane, because the selection moves through rows in display order.
    pub items_sort: Sort<ItemSort>,
    /// Group items by type before applying `items_sort`.
    pub by_type: bool,
    /// Where epics panes start; each keeps its own sort after that.
    pub epics_sort: Sort<EpicSort>,
    /// Where table panes start; each keeps its own after that.
    pub headers: bool,
    pub priorities: PriorityMap,
    pub tracking: Status,
    /// Key of the row the running interval belongs to, worked out by `retrack`.
    pub tracked: Option<String>,
    pub time_mode: TimeMode,
    pub log_date: NaiveDate,
    pub log: Option<Result<DayLog, String>>,
    /// Keyed by `WorkItem::key`. Missing means not fetched yet.
    pub comments: HashMap<String, Comments>,
    pub message: Option<Message>,
    pub plan: PlanConfig,
    pub keys: Keymap,
    /// Keys of tasks picked up to be dropped on a day together, in the order they were grabbed.
    pub grabbed: Vec<String>,
    /// Where `V` started a range: the key selected then. `x` grabs every row from there to the
    /// selection, in the focused pane's order.
    pub visual: Option<String>,
    /// `[media]`: the feelings `d` offers, and reading speed for time estimates.
    pub media: crate::config::MediaConfig,
    /// A chunk or session `d` is part-way through finishing, between its prompts.
    pub pending: Option<media::Pending>,
    /// The day the plan panes show.
    pub plan_day: NaiveDate,
    /// tend's apps and task types, from `~/.config/tend/registry.toml`.
    pub registry: tend::Registry,
    /// Why the registry is empty, when it couldn't be read.
    pub registry_error: Option<String>,
    /// Unit states for the Directory: `None` until first read.
    pub units: Option<Result<std::collections::BTreeMap<String, crate::tendlink::Unit>, String>>,
    /// The app the Directory panes show.
    pub app_selected: Option<String>,
    /// This machine's name, to tell local apps from ones launched over ssh.
    pub host: String,
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

impl AppState {
    pub fn loading(&self) -> bool {
        self.forges.iter().any(|f| f.loading)
    }

    pub fn forge_hidden(&self, name: &str) -> bool {
        self.saved.hidden_forges.contains(name)
    }

    /// The items list's progress cell for `item`: its area fields' short form, or for a dish,
    /// its attempts. `None` when there's nothing to show.
    pub fn area_progress(&self, item: &WorkItem) -> Option<String> {
        if item.area() == "cooking" && item.planning.parent.is_none() && item.task_uuid().is_some()
        {
            let (count, last) = crate::fields::attempts(&self.rows, item.key());
            return Some(crate::fields::cooking_progress(count, last));
        }
        item.planning.fields.progress()
    }

    /// Whether anything was logged on a media entry: progress, or a finished chunk or session.
    /// Unmark pauses a started entry, and Lists shows in-progress ones not begun apart.
    pub fn entry_started(&self, item: &WorkItem) -> bool {
        let progress = ["page", "episode", "played"].iter().any(|k| item.planning.fields.get(k).and_then(|v| v.parse::<u32>().ok()).is_some_and(|n| n > 0));
        progress
            || self.rows.iter().any(|r| {
                r.item.planning.parent.as_deref() == Some(item.key()) && r.item.is_done() && (r.item.planning.tend.span.is_some() || r.item.planning.tend.days.is_some())
            })
    }

    pub fn area_hidden(&self, name: &str) -> bool {
        self.saved.hidden_areas.contains(name)
    }

    /// Each area's open and today counts, hidden areas included so they can be shown again.
    pub fn area_counts(&self) -> Vec<crate::area::Count> {
        crate::area::counts(
            &self.rows,
            today(),
            self.saved.hidden_areas.iter().map(String::as_str),
        )
    }

    pub fn deferred(&self, item: &WorkItem, today: NaiveDate) -> Option<Deferred> {
        if let Some(review) = self.saved.reviews.get(item.key())
            && review.lapsed(item, today).is_none()
        {
            return Some(Deferred::Reviewed(review.until));
        }
        item.is_waiting(today).then_some(Deferred::Waiting)
    }

    /// Rows from forges and areas that aren't hidden, ignoring every other filter.
    pub fn shown_rows(&self) -> impl Iterator<Item = &Row> {
        self.rows
            .iter()
            .filter(|r| r.item.on_plan())
            .filter(|r| !self.forge_hidden(&r.item.forge))
            .filter(|r| !self.area_hidden(r.item.area()))
    }

    /// Rows matching every filter, in display order.
    pub fn visible(&self) -> Vec<&Row> {
        let needle = self.filter.to_lowercase();
        let today = today();
        let folded = if self.show_chunks {
            HashSet::new()
        } else {
            plan::folded_chunks(&self.rows)
        };
        self.shown_rows()
            .filter(|r| !r.item.is_done())
            .filter(|r| !folded.contains(r.item.key()))
            .filter(|r| self.epic_filter.is_none() || r.item.epic == self.epic_filter)
            .filter(|r| {
                self.area_filter
                    .as_deref()
                    .is_none_or(|area| r.item.area() == area)
            })
            .filter(|r| self.show_deferred || self.deferred(&r.item, today).is_none())
            .filter(|r| r.matches(&needle))
            .collect()
    }

    /// How many rows are waiting and how many reviewed, among forges and areas that are shown.
    pub fn deferred_counts(&self) -> (usize, usize) {
        let today = today();
        self.shown_rows()
            .filter_map(|r| self.deferred(&r.item, today))
            .fold((0, 0), |(w, r), d| match d {
                Deferred::Waiting => (w + 1, r),
                Deferred::Reviewed(_) => (w, r + 1),
            })
    }

    /// Epics from every shown forge, in `sort` order.
    pub fn epics(&self, sort: Sort<EpicSort>) -> Vec<EpicRow<'_>> {
        let mut epics: Vec<EpicRow> = self
            .forges
            .iter()
            .filter(|f| !self.forge_hidden(&f.name))
            .flat_map(|f| &f.epics)
            .map(|epic| EpicRow {
                epic,
                yours: self.mine_in(epic),
                priority: self.priorities.of(&epic.labels),
            })
            .collect();
        epics.sort_by(|a, b| sort::compare_epics(a, b, sort));
        epics
    }

    pub fn set_items_sort(&mut self, sort: Sort<ItemSort>) {
        self.items_sort = sort;
        self.resort();
    }

    pub fn toggle_by_type(&mut self) {
        self.by_type = !self.by_type;
        self.resort();
    }

    fn resort(&mut self) {
        let (sort, by_type) = (self.items_sort, self.by_type);
        self.rows
            .sort_by(|a, b| sort::compare_rows(a, b, sort, by_type));
    }

    /// How many of my rows sit in this epic.
    pub fn mine_in(&self, epic: &Epic) -> usize {
        self.rows
            .iter()
            .filter(|r| r.item.epic.as_deref() == Some(&epic.url))
            .count()
    }

    pub fn epic_by_url(&self, url: &str) -> Option<&Epic> {
        self.forges
            .iter()
            .flat_map(|f| &f.epics)
            .find(|e| e.url == url)
    }

    /// Chunks folded into their issue, which `toggle_chunks` lists on their own.
    pub fn folded_chunks(&self) -> usize {
        plan::folded_chunks(&self.rows)
            .into_iter()
            .filter(|key| {
                self.rows
                    .iter()
                    .any(|r| r.item.key() == *key && !r.item.is_done())
            })
            .count()
    }

    pub fn toggle_chunks(&mut self) {
        self.show_chunks = !self.show_chunks;
        debug!(
            show_chunks = self.show_chunks,
            "toggled chunks in the items list"
        );
        self.fix_selection();
    }

    pub fn toggle_deferred(&mut self) {
        self.show_deferred = !self.show_deferred;
        self.fix_selection();
    }

    pub fn set_epic_filter(&mut self, epic: Option<String>) {
        self.epic_filter = epic;
        self.fix_selection();
    }

    pub fn set_area_filter(&mut self, area: Option<String>) {
        info!(
            area = area.as_deref(),
            "narrowed items to an area, or stopped narrowing"
        );
        self.area_filter = area;
        self.fix_selection();
    }

    /// Select a row by key, for panes that list rows their own way.
    pub fn select(&mut self, key: String) {
        self.selected = Some(key);
    }

    pub fn selected_row(&self) -> Option<&Row> {
        let key = self.selected.as_deref()?;
        self.rows.iter().find(|r| r.item.key() == key)
    }

    pub fn is_tracking(&self, item: &WorkItem) -> bool {
        self.tracked.as_deref() == Some(item.key())
    }

    /// Work out which row the running interval belongs to: the one its tags name, or failing
    /// that Taskwarrior's active task. Called whenever rows or tracking change.
    fn retrack(&mut self) {
        let (tracked, why) = match &self.tracking.running {
            None => (None, "nothing is running in timew"),
            Some(running) => match tracker::owner(running, &self.rows, |r| &r.item) {
                Some(row) => (
                    Some(row.item.key().to_string()),
                    "the interval's tags name it",
                ),
                None => match &self.tracking.active_task {
                    Some(key) if self.rows.iter().any(|r| r.item.key() == key) => (
                        Some(key.clone()),
                        "no tag names an item, but it is the active task",
                    ),
                    _ => (None, "no item matches the running interval"),
                },
            },
        };
        if tracked != self.tracked {
            info!(
                tracked = tracked.as_deref(),
                interval = self.tracking.running.as_ref().map(|i| i.title()),
                reason = why,
                "tracked item changed"
            );
            self.tracked = tracked;
        }
    }

    /// Move the selection within the visible rows. `delta` is clamped, `isize::MIN/MAX` jump to the ends.
    pub fn move_selection(&mut self, delta: isize) {
        let keys: Vec<String> = self
            .visible()
            .iter()
            .map(|r| r.item.key().to_string())
            .collect();
        if keys.is_empty() {
            return;
        }
        let current = self
            .selected
            .as_ref()
            .and_then(|k| keys.iter().position(|v| v == k));
        let next = match current {
            None => 0,
            Some(i) => i.saturating_add_signed(delta).min(keys.len() - 1),
        };
        self.selected = Some(keys[next].clone());
    }

    /// Before `key` drops out of the list, select its neighbour, so the selection stays where
    /// you were working instead of jumping to the top.
    fn step_off(&mut self, key: &str) {
        let visible = self.visible();
        let Some(at) = visible.iter().position(|r| r.item.key() == key) else {
            return;
        };
        let next = visible
            .get(at + 1)
            .or(at.checked_sub(1).and_then(|i| visible.get(i)));
        self.selected = next.map(|r| r.item.key().to_string());
    }

    /// Make sure something visible is selected after the rows or filter changed.
    fn fix_selection(&mut self) {
        let visible = self.visible();
        let still_there = self
            .selected
            .as_ref()
            .is_some_and(|k| visible.iter().any(|r| r.item.key() == k));
        if !still_there {
            self.selected = visible.first().map(|r| r.item.key().to_string());
        }
    }

    pub fn set_filter(&mut self, filter: String) {
        self.filter = filter;
        self.fix_selection();
    }

    fn rebuild_rows(&mut self) {
        let all = self
            .forges
            .iter()
            .flat_map(|f| f.items.iter().cloned())
            .collect();
        self.rows = merge_duplicates(all)
            .into_iter()
            .map(|item| Row {
                priority: self.priorities.of(&item.labels),
                item,
            })
            .collect();
        self.resort();
        self.retrack();
        // A refresh only moves the selection when the row is gone. The plan panes select rows
        // the items list doesn't show (chunks, finished tasks), and a refresh every minute
        // shouldn't snatch them away.
        let gone = self
            .selected
            .as_ref()
            .is_none_or(|k| !self.rows.iter().any(|r| r.item.key() == k));
        if gone {
            self.fix_selection();
        }
    }

    /// Forget reviews that no longer hide their item, and say whether any went.
    fn drop_lapsed_reviews(&mut self) -> bool {
        let today = today();
        let lapsed: Vec<(String, &str)> = self
            .rows
            .iter()
            .filter_map(|r| {
                let why = self
                    .saved
                    .reviews
                    .get(r.item.key())?
                    .lapsed(&r.item, today)?;
                Some((r.item.key().to_string(), why))
            })
            .collect();
        for (key, why) in &lapsed {
            info!(item = %key, reason = why, "showing a reviewed item again");
            self.saved.reviews.remove(key);
        }
        !lapsed.is_empty()
    }

    /// Every message the user sees is logged too, so the log reads like the status bar did.
    pub fn notify(&mut self, text: impl Into<String>, error: bool) {
        let text = text.into();
        if error {
            warn!(message = %text, "shown as an error");
        } else {
            info!(message = %text, "shown");
        }
        self.message = Some(Message {
            text,
            error,
            at: Instant::now(),
        });
    }
}

/// Results of background jobs.
pub enum Msg {
    Fetched {
        forge: String,
        result: Result<Vec<WorkItem>>,
    },
    Epics {
        forge: String,
        result: Result<Vec<Epic>>,
    },
    Tracking(Result<Status>),
    /// Timewarrior's data changed on disk, by forgelink or anyone else.
    TimewChanged,
    /// Forge dates copied onto existing tasks; the number that changed.
    DatesSynced(Result<usize>),
    Day(NaiveDate, Result<DayLog>),
    Comments {
        key: String,
        updated_at: DateTime<Utc>,
        result: Result<Vec<Comment>>,
    },
    /// The date typed into the review prompt, resolved by Taskwarrior.
    ReviewDate {
        key: String,
        result: Result<NaiveDate>,
    },
    /// Writing notes counted after a Taskwarrior fetch; see `app::words`.
    WordCounts(Vec<words::Counted>),
    /// A write finished. `refetch` names the forge whose data it changed.
    Done {
        result: Result<String>,
        refetch: Option<String>,
    },
    /// A plan write finished; see `App::plan_write`.
    Planned(Result<String>),
    /// The registered apps' systemd units, for the Directory.
    Units(Result<std::collections::BTreeMap<String, crate::tendlink::Unit>, String>),
}

pub struct App {
    pub state: AppState,
    pub open_cmd: String,
    forges: Vec<Arc<dyn Forge>>,
    tracker: Arc<Tracker>,
    store: Store,
    rt: tokio::runtime::Handle,
    tx: mpsc::Sender<(Span, Msg)>,
    rx: mpsc::Receiver<(Span, Msg)>,
    /// Kept alive for as long as the app runs; `None` when timew's data can't be watched.
    _timew_watcher: Option<notify::RecommendedWatcher>,
    refresh_every: Duration,
    last_refresh: Instant,
    last_status: Instant,
    /// When to re-read tracking after the watcher saw timew write.
    timew_settles: Option<Instant>,
    comments_pending: HashSet<String>,
    /// The selected key and when it became selected, to wait for the selection to settle.
    settled: Option<(String, Instant)>,
    /// Plan changes go through one queue, so they reach Taskwarrior in the order they were made.
    tw: Arc<Taskwarrior>,
    writes: tokio::sync::mpsc::UnboundedSender<(Span, Job)>,
    /// Plan writes queued or running. Taskwarrior isn't refetched until this is back to zero:
    /// a fetch between two writes would undo the second one on screen for a moment.
    writes_pending: usize,
    /// The vault writing tasks' `note` paths are relative to. `None` turns word counts off.
    vault: Option<std::path::PathBuf>,
}

/// A plan write waiting its turn.
type Job = Pin<Box<dyn Future<Output = Msg> + Send>>;

impl App {
    pub fn new(cfg: &Config, rt: tokio::runtime::Handle) -> Result<App> {
        let mut forges = cfg
            .forges
            .iter()
            .map(forge::build)
            .collect::<Result<Vec<_>>>()?;
        // Not configured like the others: it reads the same Taskwarrior the tracker writes.
        forges.push(Arc::new(forge::taskwarrior::TaskSource::new(
            &cfg.taskwarrior,
            cfg.plan.history_days,
        )));
        let tracker = Arc::new(rt.block_on(Tracker::new(&cfg.taskwarrior)));
        let store = Store::new(Store::default_path());
        let (tx, rx) = mpsc::channel();
        let (writes, mut queue) = tokio::sync::mpsc::unbounded_channel::<(Span, Job)>();
        let results = tx.clone();
        rt.spawn(async move {
            while let Some((span, job)) = queue.recv().await {
                let msg = job.instrument(span.clone()).await;
                if results.send((span, msg)).is_err() {
                    break;
                }
            }
        });
        let tracking_off = tracker.mode() == TimeMode::Off;
        let watcher = if tracking_off {
            info!("not watching timew's data because [taskwarrior] time is off");
            None
        } else {
            let tx = tx.clone();
            let watcher = tracker::timewarrior::watch(move || {
                // The receiver only goes away on quit.
                let _ = tx.send((Span::none(), Msg::TimewChanged));
            });
            match watcher {
                Ok(w) => Some(w),
                Err(e) => {
                    warn!(error = %format!("{e:#}"), "polling tracking every 60 s because timew's data can't be watched");
                    None
                }
            }
        };
        let mut keys = Keymap::new(&cfg.keys)?;
        if tracking_off {
            info!("unbound the tracking keys because [taskwarrior] time is off");
            keys.unbind(&[Action::Track, Action::StopTracking]);
            if keys.bind_if_free(Action::StartWork, "s") {
                info!("bound s to start_work because tracking no longer uses it");
            } else {
                info!(
                    "left start_work's keys as they are because it already has one or s is taken"
                );
            }
        }
        let (registry, registry_error) = crate::tendlink::load_registry();
        info!(apps = registry.apps.len(), types = registry.types.len(), error = ?registry_error, "tend registry loaded (empty when missing: Lists types and the Directory are then empty)");
        let state = AppState {
            forges: forges.iter().map(|f| ForgeState::new(f.name())).collect(),
            rows: vec![],
            selected: None,
            filter: String::new(),
            epic_filter: None,
            area_filter: None,
            show_deferred: false,
            show_chunks: false,
            saved: store.load(today()),
            items_sort: Sort::new(cfg.ui.sort.items),
            by_type: false,
            epics_sort: Sort::new(cfg.ui.sort.epics),
            headers: cfg.ui.headers,
            priorities: cfg.priority.clone(),
            tracking: Status::default(),
            tracked: None,
            time_mode: tracker.mode(),
            log_date: today(),
            log: None,
            comments: HashMap::new(),
            message: None,
            plan: cfg.plan.clone(),
            keys,
            grabbed: vec![],
            visual: None,
            media: cfg.media.clone(),
            pending: None,
            plan_day: Local::now().date_naive(),
            registry,
            registry_error,
            units: None,
            app_selected: None,
            host: crate::tendlink::hostname(),
        };
        let mut app = App {
            state,
            open_cmd: cfg.open_cmd.clone(),
            forges,
            tracker,
            store,
            rt,
            tx,
            rx,
            _timew_watcher: watcher,
            refresh_every: Duration::from_secs(cfg.refresh_secs.max(30)),
            last_refresh: Instant::now(),
            last_status: Instant::now(),
            timew_settles: None,
            comments_pending: HashSet::new(),
            settled: None,
            tw: Arc::new(Taskwarrior::new(&cfg.taskwarrior.tag)),
            writes,
            writes_pending: 0,
            vault: match cfg.writing.vault_dir() {
                Some((dir, from)) => {
                    info!(vault = %dir.display(), from, "counting writing notes in this vault");
                    Some(dir)
                }
                None => {
                    info!(
                        "word counts are off because neither [writing] vault nor $WRITING_VAULT is set"
                    );
                    None
                }
            },
        };
        app.refresh();
        app.refresh_tracking();
        app.load_day();
        Ok(app)
    }

    /// Run `job` in the background, under the current span and trace ID.
    fn spawn(&self, job: impl Future<Output = Msg> + Send + 'static) {
        let tx = self.tx.clone();
        let span = Span::current();
        let job = trace::scoped(trace::current(), job).instrument(span.clone());
        self.rt.spawn(async move {
            // The receiver only goes away on quit, when nobody cares about the result.
            let _ = tx.send((span, job.await));
        });
    }

    /// Run `f` as a job of its own, with a fresh trace ID, for work no key asked for.
    fn background(&mut self, job: &'static str, f: impl FnOnce(&mut Self)) {
        let id = trace::new_id();
        crate::undo::skip(&id);
        let _trace = trace::enter(&id);
        let _span = info_span!("background", trace_id = %id, job).entered();
        f(self)
    }

    fn forge_named(&self, name: &str) -> Option<Arc<dyn Forge>> {
        self.forges.iter().find(|f| f.name() == name).cloned()
    }

    pub fn refresh(&mut self) {
        self.last_refresh = Instant::now();
        self.refresh_units();
        // Give failed comment fetches another go; good ones refresh when their item changes.
        self.state.comments.retain(|_, c| c.result.is_ok());
        for i in 0..self.forges.len() {
            self.refetch(i);
            let forge = self.forges[i].clone();
            self.spawn(async move {
                Msg::Epics {
                    forge: forge.name().to_string(),
                    result: forge.epics().await,
                }
            });
        }
    }

    fn refetch(&mut self, index: usize) {
        let forge = self.forges[index].clone();
        if forge.name() == forge::taskwarrior::NAME && self.writes_pending > 0 {
            debug!(
                pending = self.writes_pending,
                "not fetching tasks yet: plan writes are queued, and the last one refetches"
            );
            return;
        }
        debug!(forge = forge.name(), "fetching items");
        self.state.forges[index].loading = true;
        self.spawn(async move {
            Msg::Fetched {
                forge: forge.name().to_string(),
                result: forge.fetch().await,
            }
        });
    }

    /// Fetch comments for the selected item once the selection has rested for a moment, so
    /// holding `j` doesn't fire one request per row it passes.
    fn load_comments(&mut self) {
        let Some(item) = self.state.selected_row().map(|r| &r.item) else {
            return;
        };
        let fresh = self
            .state
            .comments
            .get(item.key())
            .is_some_and(|c| c.updated_at == item.updated_at);
        if fresh || self.comments_pending.contains(item.key()) {
            return;
        }
        match &self.settled {
            Some((key, since)) if key == item.key() => {
                if since.elapsed() < Duration::from_millis(300) {
                    return;
                }
            }
            _ => {
                self.settled = Some((item.key().to_string(), Instant::now()));
                return;
            }
        }
        let Some(forge) = self.forge_named(&item.forge) else {
            return;
        };
        let item = item.clone();
        self.comments_pending.insert(item.key().to_string());
        self.background("comments", |app| {
            debug!(
                key = item.key(),
                "fetching comments because the selection settled"
            );
            app.spawn(async move {
                Msg::Comments {
                    key: item.key().to_string(),
                    updated_at: item.updated_at,
                    result: forge.comments(&item).await,
                }
            });
        });
    }

    pub fn refresh_tracking(&mut self) {
        self.last_status = Instant::now();
        let tracker = self.tracker.clone();
        self.spawn(async move { Msg::Tracking(tracker.status().await) });
    }

    pub fn load_day(&mut self) {
        let tracker = self.tracker.clone();
        let date = self.state.log_date;
        self.spawn(async move { Msg::Day(date, tracker.day_log(date).await) });
    }

    pub fn shift_day(&mut self, days: i64) {
        self.state.log_date = match days {
            0 => today(),
            n => self.state.log_date + chrono::Duration::days(n),
        };
        self.state.log = None;
        self.load_day();
    }

    pub(super) fn selected_item(&mut self) -> Option<WorkItem> {
        let item = self.state.selected_row().map(|r| r.item.clone());
        if item.is_none() {
            self.state.notify("Nothing selected", true);
        }
        item
    }

    pub fn toggle_tracking(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let tracked = self.state.is_tracking(&item);
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::Done {
                result: tracker.toggle(&item, tracked).await,
                refetch: None,
            }
        });
    }

    pub fn stop_tracking(&mut self) {
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::Done {
                result: tracker.stop().await,
                refetch: None,
            }
        });
    }

    pub fn annotate(&mut self, text: String) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let tracked = self.state.is_tracking(&item);
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::Done {
                result: tracker.annotate(&item, &text, tracked).await,
                refetch: None,
            }
        });
    }

    /// `R`: hide the selected item for `days` (tomorrow when `None`), or bring back one that is
    /// already reviewed when no count was given.
    pub fn review(&mut self, days: Option<u32>) {
        let Some(item) = self.selected_item() else {
            return;
        };
        if days.is_none() && self.state.saved.reviews.remove(item.key()).is_some() {
            info!(item = %item.reference, "unreviewed because R was pressed on a reviewed item");
            self.save();
            self.state
                .notify(format!("{} is back in the list", item.reference), false);
            return;
        }
        let days = days.unwrap_or(1);
        let Some(until) = today().checked_add_days(Days::new(days.into())) else {
            self.state
                .notify(format!("{days} days is past the end of the calendar"), true);
            return;
        };
        info!(item = %item.reference, days, %until, "reviewing for a count of days");
        self.mark_reviewed(&item, until);
    }

    /// `0R`: hide the selected item until a date Taskwarrior can read.
    pub fn review_until(&mut self, expr: String) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::ReviewDate {
                key: item.key().to_string(),
                result: tracker.date(&expr).await,
            }
        });
    }

    fn mark_reviewed(&mut self, item: &WorkItem, until: NaiveDate) {
        if !self.state.show_deferred {
            self.state.step_off(item.key());
        }
        self.state
            .saved
            .reviews
            .insert(item.key().to_string(), Review::of(item, until, Utc::now()));
        self.save();
        self.state.fix_selection();
        self.state.notify(
            format!(
                "Reviewed {} – back {}",
                item.reference,
                until.format("%a %d %b")
            ),
            false,
        );
    }

    pub fn toggle_forge(&mut self, name: String) {
        let hidden = !self.state.saved.hidden_forges.remove(&name);
        if hidden {
            self.state.saved.hidden_forges.insert(name.clone());
        }
        info!(forge = %name, hidden, "toggled a forge's items");
        self.save();
        self.state.fix_selection();
        let what = if hidden { "hidden" } else { "shown" };
        self.state.notify(format!("{name} items {what}"), false);
    }

    pub fn toggle_area(&mut self, name: String) {
        let hidden = !self.state.saved.hidden_areas.remove(&name);
        if hidden {
            self.state.saved.hidden_areas.insert(name.clone());
        }
        let rows = self
            .state
            .rows
            .iter()
            .filter(|r| r.item.area() == name)
            .count();
        info!(area = %name, hidden, rows, "toggled an area's rows");
        self.save();
        self.state.fix_selection();
        let what = if hidden { "hidden" } else { "shown" };
        self.state.notify(format!("{name} {what}"), false);
    }

    /// `v` in Lists: which types and phases show. Saved, like hidden forges.
    pub fn set_list_filter(&mut self, filter: crate::store::ListFilter) {
        info!(hidden = ?filter.hidden_types, done = filter.done, "lists filter set: hidden types and whether finished and dropped entries show");
        let n = filter.hidden_types.len();
        let done = if filter.done { "finished and dropped shown" } else { "finished and dropped hidden" };
        self.state.saved.lists = filter;
        self.save();
        self.state.fix_selection();
        let types = if n == 0 { "every type".to_string() } else { format!("{n} types hidden") };
        self.state.notify(format!("Lists: {types}, {done}"), false);
    }

    fn save(&mut self) {
        if let Err(e) = self.store.save(&self.state.saved) {
            self.state.notify(format!("saving state: {e:#}"), true);
        }
    }

    /// `u`: take back the newest step of Taskwarrior writes made from a key this session.
    pub fn undo(&mut self) {
        let Some(step) = crate::undo::pop_undo() else {
            self.state.notify("Nothing to undo", false);
            return;
        };
        let tw = self.tw.clone();
        self.plan_write(async move {
            match tw.undo_step(&step).await {
                Ok(crate::undo::Applied::Done) => {
                    let label = step.label();
                    crate::undo::undone(step);
                    Ok(format!("Undid: {label} · C-r redo"))
                }
                Ok(crate::undo::Applied::Changed(task)) => {
                    info!(label = %step.label(), %task, "dropped the step from undo because a task changed after it");
                    anyhow::bail!("{task} has changed since, so it's left as it is and the step is dropped from undo")
                }
                Err(e) => {
                    crate::undo::restore_undo(step);
                    Err(e)
                }
            }
        });
    }

    /// `C-r`: put back the newest undone step.
    pub fn redo(&mut self) {
        let Some(step) = crate::undo::pop_redo() else {
            self.state.notify("Nothing to redo", false);
            return;
        };
        let tw = self.tw.clone();
        self.plan_write(async move {
            match tw.redo_step(&step).await {
                Ok(crate::undo::Applied::Changed(task)) => {
                    info!(label = %step.label(), %task, "dropped the step from redo because a task changed after the undo");
                    anyhow::bail!("{task} has changed since, so it's left as it is and the step is dropped from redo")
                }
                Ok(crate::undo::Applied::Done) => {
                    let label = step.label();
                    info!(%label, "redid a step");
                    crate::undo::redone(step);
                    Ok(format!("Redid: {label}"))
                }
                Err(e) => {
                    crate::undo::restore_redo(step);
                    Err(e)
                }
            }
        });
    }

    /// `s` with tracking off: work begins. A chunk of an issue starts its issue, since the
    /// issue is what carries a status; anything else starts itself.
    pub fn start_work(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let parent = item
            .planning
            .parent
            .as_deref()
            .filter(|p| item.task_uuid().is_some() && !p.starts_with(crate::model::TASK_URL));
        let target = match parent {
            Some(key) => match self.state.rows.iter().find(|r| r.item.key() == key) {
                Some(row) => {
                    debug!(chunk = %item.reference, issue = %row.item.reference, "starting the chunk's issue, which carries the status");
                    row.item.clone()
                }
                None => {
                    self.state.notify(
                        format!("{}'s issue isn't on the list", item.reference),
                        true,
                    );
                    return;
                }
            },
            None => item,
        };
        self.perform_on(target, ForgeAction::StartWork);
    }

    pub fn perform(&mut self, action: ForgeAction) {
        let Some(item) = self.selected_item() else {
            return;
        };
        self.perform_on(item, action);
    }

    fn perform_on(&mut self, item: WorkItem, action: ForgeAction) {
        let Some(forge) = self.forge_named(&item.forge) else {
            self.state
                .notify(format!("No forge named {}", item.forge), true);
            return;
        };
        self.state.notify(format!("{}…", action.verb()), false);
        // Finishing the task being tracked stops the clock first. The Timewarrior hook would do
        // that on its own, but direct mode has nothing watching `task done`.
        let stop_first = matches!(action, ForgeAction::MarkDone { .. })
            && item.task_uuid().is_some()
            && self.state.is_tracking(&item);
        let tracker = self.tracker.clone();
        self.spawn(async move {
            let result = async {
                if stop_first {
                    tracker.stop().await?;
                }
                forge.perform(&item, &action).await
            };
            Msg::Done {
                result: result.await,
                refetch: Some(forge.name().to_string()),
            }
        });
    }

    /// Open the selected item's web page. A chunk has none of its own, so it opens its issue's.
    pub fn open_selected(&mut self) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let parent = item.planning.parent.clone();
        match item.task_uuid() {
            None => self.open_url(&item.url.clone()),
            Some(_) => match parent.filter(|p| !p.starts_with(crate::model::TASK_URL)) {
                Some(url) => {
                    debug!(%url, "opening the chunk's issue, because a task has no page");
                    self.open_url(&url)
                }
                None => self
                    .state
                    .notify("Taskwarrior tasks have no web page", true),
            },
        }
    }

    pub fn open_url(&mut self, url: &str) {
        let mut parts = self.open_cmd.split_whitespace();
        let Some(program) = parts.next() else { return };
        debug!(program, url, "opening");
        let spawned = std::process::Command::new(program)
            .args(parts)
            .arg(url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
        if let Err(e) = spawned {
            self.state.notify(format!("{}: {e}", self.open_cmd), true);
        }
    }

    /// Apply finished jobs and kick off periodic refreshes. Called every frame.
    pub fn tick(&mut self) {
        while let Ok((span, msg)) = self.rx.try_recv() {
            let _span = span.entered();
            self.handle(msg);
        }
        self.load_comments();
        if self.last_refresh.elapsed() >= self.refresh_every {
            self.background("refresh", Self::refresh);
        }
        if self.timew_settles.is_some_and(|at| at <= Instant::now()) {
            self.timew_settles = None;
            self.background("timew changed", |app| {
                app.refresh_tracking();
                app.load_day();
            });
        } else if self.last_status.elapsed() >= STATUS_EVERY
            && self.state.time_mode != TimeMode::Off
        {
            self.background("tracking poll", Self::refresh_tracking);
        }
        if self
            .state
            .message
            .as_ref()
            .is_some_and(|m| m.at.elapsed() > Duration::from_secs(6))
        {
            self.state.message = None;
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Fetched { forge, result } => {
                let Some(fs) = self.state.forges.iter_mut().find(|f| f.name == forge) else {
                    return;
                };
                fs.loading = false;
                let fresh = match result {
                    Ok(items) => {
                        info!(forge = %forge, items = items.len(), "fetched items");
                        fs.items = items;
                        fs.error = None;
                        fs.fetched_at = Some(Local::now());
                        Some(fs.items.clone())
                    }
                    // Keep the stale items: something to look at beats an empty list.
                    Err(e) => {
                        warn!(forge = %forge, error = %format!("{e:#}"), "fetch failed, keeping the last items");
                        fs.error = Some(format!("{e:#}"));
                        None
                    }
                };
                self.state.rebuild_rows();
                if self.state.drop_lapsed_reviews() {
                    self.save();
                    self.state.fix_selection();
                }
                if let Some(items) = fresh {
                    let tracker = self.tracker.clone();
                    self.spawn(async move { Msg::DatesSynced(tracker.sync_dates(&items).await) });
                    if forge == forge::taskwarrior::NAME {
                        self.count_words();
                    }
                }
            }
            Msg::Epics { forge, result } => {
                let Some(fs) = self.state.forges.iter_mut().find(|f| f.name == forge) else {
                    return;
                };
                match result {
                    Ok(epics) => {
                        debug!(forge = %forge, epics = epics.len(), "fetched epics");
                        fs.epics = epics;
                        fs.epic_error = None;
                    }
                    Err(e) => {
                        warn!(forge = %forge, error = %format!("{e:#}"), "epics fetch failed");
                        fs.epic_error = Some(format!("{e:#}"))
                    }
                }
            }
            Msg::WordCounts(counted) => {
                self.background("word counts", |app| app.apply_word_counts(counted))
            }
            Msg::DatesSynced(Ok(0)) => {}
            Msg::DatesSynced(Ok(n)) => self
                .state
                .notify(format!("Copied forge dates onto {n} task(s)"), false),
            Msg::DatesSynced(Err(e)) => self.state.notify(format!("task dates: {e:#}"), true),
            Msg::Tracking(Ok(status)) => {
                self.state.tracking = status;
                self.state.retrack();
            }
            Msg::Tracking(Err(e)) => self.state.notify(format!("tracking: {e:#}"), true),
            Msg::TimewChanged => {
                if self.timew_settles.is_none() {
                    debug!("timew data changed, re-reading once it settles");
                    self.timew_settles = Some(Instant::now() + TIMEW_SETTLE);
                }
            }
            Msg::Day(date, result) if date == self.state.log_date => {
                if let Err(e) = &result {
                    warn!(%date, error = format!("{e:#}"), "day log failed");
                }
                self.state.log = Some(result.map_err(|e| format!("{e:#}")))
            }
            Msg::Day(date, _) => debug!(
                %date,
                showing = %self.state.log_date,
                "dropped a day log because another day is showing now"
            ),
            Msg::Comments {
                key,
                updated_at,
                result,
            } => {
                self.comments_pending.remove(&key);
                match &result {
                    Ok(comments) => debug!(%key, comments = comments.len(), "fetched comments"),
                    Err(e) => warn!(%key, error = format!("{e:#}"), "comment fetch failed"),
                }
                let result = result.map_err(|e| format!("{e:#}"));
                self.state
                    .comments
                    .insert(key, Comments { updated_at, result });
            }
            Msg::ReviewDate { key, result } => {
                let Some(item) = self
                    .state
                    .rows
                    .iter()
                    .find(|r| r.item.key() == key)
                    .map(|r| r.item.clone())
                else {
                    return;
                };
                match result {
                    Ok(until) if until > today() => {
                        info!(item = %item.reference, %until, "reviewing until a typed date");
                        self.mark_reviewed(&item, until)
                    }
                    Ok(until) => self
                        .state
                        .notify(format!("{until} isn't after today"), true),
                    Err(e) => self.state.notify(format!("{e:#}"), true),
                }
            }
            Msg::Done { result, refetch } => {
                match result {
                    Ok(text) => {
                        info!(result = %text, "action finished");
                        self.state.notify(text, false)
                    }
                    Err(e) => self.state.notify(format!("{e:#}"), true),
                }
                // A tracker write changes Taskwarrior, which is a source too; a forge write
                // can stop the clock (`task done` on the active task), so both refresh both.
                let name = refetch.as_deref().unwrap_or(forge::taskwarrior::NAME);
                if let Some(i) = self.forges.iter().position(|f| f.name() == name) {
                    self.refetch(i);
                }
                self.refresh_tracking();
                self.load_day();
            }
            Msg::Units(result) => {
                if let Err(e) = &result {
                    warn!(error = %e, "unit states unavailable");
                }
                self.state.units = Some(result);
            }
            Msg::Planned(result) => {
                self.writes_pending = self.writes_pending.saturating_sub(1);
                match result {
                    Ok(text) => self.state.notify(text, false),
                    // The screen already shows the change; the refetch below takes it back.
                    Err(e) => self.state.notify(format!("{e:#}"), true),
                }
                if self.writes_pending == 0
                    && let Some(i) = self
                        .forges
                        .iter()
                        .position(|f| f.name() == forge::taskwarrior::NAME)
                {
                    debug!("plan writes drained, so fetching tasks to confirm them");
                    self.refetch(i);
                }
            }
        }
    }
}
