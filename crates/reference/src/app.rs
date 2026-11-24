//! Application state and the operations on it, independent of how it's drawn.
//!
//! Slow work (HTTP, `task`, `timew`) runs on the tokio runtime and reports back as a `Msg` over
//! a channel. The UI thread never awaits: it draws, polls keys, and drains messages. That keeps
//! the event loop simple and means the terminal can be handed to `$EDITOR` at any moment.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use anyhow::Result;
use chrono::{DateTime, Local, NaiveDate, Utc};

use crate::config::{Config, TimeMode};
use crate::forge::{self, Forge, ForgeAction};
use crate::model::{Comment, Epic, WorkItem, merge_duplicates};
use crate::next_steps::{self, NextStep};
use crate::sort::{self, EpicRow, EpicSort, ItemSort, Priority, PriorityMap, Sort};
use crate::tracker::{DayLog, Status, Tracker};

pub struct Row {
    pub item: WorkItem,
    pub steps: Vec<NextStep>,
    pub priority: Option<Priority>,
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
    /// Show items whose start date is still ahead.
    pub show_waiting: bool,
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
    pub time_mode: TimeMode,
    pub log_date: NaiveDate,
    pub log: Option<Result<DayLog, String>>,
    /// Keyed by `WorkItem::key`. Missing means not fetched yet.
    pub comments: HashMap<String, Comments>,
    pub message: Option<Message>,
}

impl AppState {
    pub fn loading(&self) -> bool {
        self.forges.iter().any(|f| f.loading)
    }

    /// Rows matching the filter, in display order.
    pub fn visible(&self) -> Vec<&Row> {
        let needle = self.filter.to_lowercase();
        let today = Local::now().date_naive();
        self.rows
            .iter()
            .filter(|r| self.epic_filter.is_none() || r.item.epic == self.epic_filter)
            .filter(|r| self.show_waiting || !r.item.is_waiting(today))
            .filter(|r| {
                needle.is_empty()
                    || [
                        &r.item.title,
                        &r.item.reference,
                        &r.item.project,
                        &r.item.forge,
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&needle))
                    || r.item
                        .labels
                        .iter()
                        .any(|l| l.to_lowercase().contains(&needle))
            })
            .collect()
    }

    /// Epics from every forge, in `sort` order.
    pub fn epics(&self, sort: Sort<EpicSort>) -> Vec<EpicRow<'_>> {
        let mut epics: Vec<EpicRow> = self
            .forges
            .iter()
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

    /// Items hidden because they haven't started yet.
    pub fn waiting(&self) -> usize {
        let today = Local::now().date_naive();
        self.rows
            .iter()
            .filter(|r| r.item.is_waiting(today))
            .count()
    }

    pub fn toggle_waiting(&mut self) {
        self.show_waiting = !self.show_waiting;
        self.fix_selection();
    }

    pub fn set_epic_filter(&mut self, epic: Option<String>) {
        self.epic_filter = epic;
        self.fix_selection();
    }

    pub fn selected_row(&self) -> Option<&Row> {
        let key = self.selected.as_deref()?;
        self.rows.iter().find(|r| r.item.key() == key)
    }

    pub fn is_tracking(&self, item: &WorkItem) -> bool {
        self.tracking.active.as_ref().and_then(|a| a.url.as_deref()) == Some(item.url.as_str())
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
                steps: next_steps::suggest(&item),
                priority: self.priorities.of(&item.labels),
                item,
            })
            .collect();
        self.resort();
        self.fix_selection();
    }

    pub fn notify(&mut self, text: impl Into<String>, error: bool) {
        self.message = Some(Message {
            text: text.into(),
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
    /// Forge dates copied onto existing tasks; the number that changed.
    DatesSynced(Result<usize>),
    Day(NaiveDate, Result<DayLog>),
    Comments {
        key: String,
        updated_at: DateTime<Utc>,
        result: Result<Vec<Comment>>,
    },
    /// A write finished. `refetch` names the forge whose data it changed.
    Done {
        result: Result<String>,
        refetch: Option<String>,
    },
}

pub struct App {
    pub state: AppState,
    pub open_cmd: String,
    forges: Vec<Arc<dyn Forge>>,
    tracker: Arc<Tracker>,
    rt: tokio::runtime::Handle,
    tx: mpsc::Sender<Msg>,
    rx: mpsc::Receiver<Msg>,
    refresh_every: Duration,
    last_refresh: Instant,
    last_status: Instant,
    comments_pending: HashSet<String>,
    /// The selected key and when it became selected, to wait for the selection to settle.
    settled: Option<(String, Instant)>,
}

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
        )));
        let tracker = Arc::new(rt.block_on(Tracker::new(&cfg.taskwarrior)));
        let (tx, rx) = mpsc::channel();
        let state = AppState {
            forges: forges
                .iter()
                .map(|f| ForgeState {
                    name: f.name().into(),
                    items: vec![],
                    error: None,
                    loading: false,
                    fetched_at: None,
                    epics: vec![],
                    epic_error: None,
                })
                .collect(),
            rows: vec![],
            selected: None,
            filter: String::new(),
            epic_filter: None,
            show_waiting: false,
            items_sort: Sort::new(cfg.ui.sort.items),
            by_type: false,
            epics_sort: Sort::new(cfg.ui.sort.epics),
            headers: cfg.ui.headers,
            priorities: cfg.priority.clone(),
            tracking: Status::default(),
            time_mode: tracker.mode(),
            log_date: Local::now().date_naive(),
            log: None,
            comments: HashMap::new(),
            message: None,
        };
        let mut app = App {
            state,
            open_cmd: cfg.open_cmd.clone(),
            forges,
            tracker,
            rt,
            tx,
            rx,
            refresh_every: Duration::from_secs(cfg.refresh_secs.max(30)),
            last_refresh: Instant::now(),
            last_status: Instant::now(),
            comments_pending: HashSet::new(),
            settled: None,
        };
        app.refresh();
        app.refresh_tracking();
        app.load_day();
        Ok(app)
    }

    fn spawn(&self, job: impl Future<Output = Msg> + Send + 'static) {
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            // The receiver only goes away on quit, when nobody cares about the result.
            let _ = tx.send(job.await);
        });
    }

    pub fn refresh(&mut self) {
        self.last_refresh = Instant::now();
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
        let Some(forge) = self.forges.iter().find(|f| f.name() == item.forge).cloned() else {
            return;
        };
        let item = item.clone();
        self.comments_pending.insert(item.key().to_string());
        self.spawn(async move {
            Msg::Comments {
                key: item.key().to_string(),
                updated_at: item.updated_at,
                result: forge.comments(&item).await,
            }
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
            0 => Local::now().date_naive(),
            n => self.state.log_date + chrono::Duration::days(n),
        };
        self.state.log = None;
        self.load_day();
    }

    fn selected_item(&mut self) -> Option<WorkItem> {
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
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::Done {
                result: tracker.toggle(&item).await,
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
        let tracker = self.tracker.clone();
        self.spawn(async move {
            Msg::Done {
                result: tracker.annotate(&item, &text).await,
                refetch: None,
            }
        });
    }

    pub fn perform(&mut self, action: ForgeAction) {
        let Some(item) = self.selected_item() else {
            return;
        };
        let Some(forge) = self.forges.iter().find(|f| f.name() == item.forge).cloned() else {
            self.state
                .notify(format!("No forge named {}", item.forge), true);
            return;
        };
        self.state.notify(format!("{}…", action.verb()), false);
        // Finishing the task being tracked stops the clock first. The Timewarrior hook would do
        // that on its own, but direct mode has nothing watching `task done`.
        let stop_first = matches!(action, ForgeAction::MarkTodoDone)
            && item.task_uuid().is_some()
            && self.state.is_tracking(&item);
        let tracker = self.tracker.clone();
        self.spawn(async move {
            let result = match stop_first {
                true => tracker.stop().await.map(drop),
                false => Ok(()),
            };
            Msg::Done {
                result: match result {
                    Ok(()) => forge.perform(&item, &action).await,
                    Err(e) => Err(e),
                },
                refetch: Some(forge.name().to_string()),
            }
        });
    }

    pub fn open_selected(&mut self) {
        match self.selected_item() {
            Some(item) if item.task_uuid().is_some() => self
                .state
                .notify("Taskwarrior tasks have no web page", true),
            Some(item) => self.open_url(&item.url),
            None => {}
        }
    }

    pub fn open_url(&mut self, url: &str) {
        let mut parts = self.open_cmd.split_whitespace();
        let Some(program) = parts.next() else { return };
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
        while let Ok(msg) = self.rx.try_recv() {
            self.handle(msg);
        }
        self.load_comments();
        if self.last_refresh.elapsed() >= self.refresh_every {
            self.refresh();
        }
        if self.last_status.elapsed() >= Duration::from_secs(60) {
            self.refresh_tracking();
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
                        fs.items = items;
                        fs.error = None;
                        fs.fetched_at = Some(Local::now());
                        Some(fs.items.clone())
                    }
                    // Keep the stale items: something to look at beats an empty list.
                    Err(e) => {
                        fs.error = Some(format!("{e:#}"));
                        None
                    }
                };
                self.state.rebuild_rows();
                if let Some(items) = fresh {
                    let tracker = self.tracker.clone();
                    self.spawn(async move { Msg::DatesSynced(tracker.sync_dates(&items).await) });
                }
            }
            Msg::Epics { forge, result } => {
                let Some(fs) = self.state.forges.iter_mut().find(|f| f.name == forge) else {
                    return;
                };
                match result {
                    Ok(epics) => {
                        fs.epics = epics;
                        fs.epic_error = None;
                    }
                    Err(e) => fs.epic_error = Some(format!("{e:#}")),
                }
            }
            Msg::DatesSynced(Ok(0)) => {}
            Msg::DatesSynced(Ok(n)) => self
                .state
                .notify(format!("Copied forge dates onto {n} task(s)"), false),
            Msg::DatesSynced(Err(e)) => self.state.notify(format!("task dates: {e:#}"), true),
            Msg::Tracking(Ok(status)) => self.state.tracking = status,
            Msg::Tracking(Err(e)) => self.state.notify(format!("tracking: {e:#}"), true),
            Msg::Day(date, result) if date == self.state.log_date => {
                self.state.log = Some(result.map_err(|e| format!("{e:#}")))
            }
            Msg::Day(..) => {}
            Msg::Comments {
                key,
                updated_at,
                result,
            } => {
                self.comments_pending.remove(&key);
                let result = result.map_err(|e| format!("{e:#}"));
                self.state
                    .comments
                    .insert(key, Comments { updated_at, result });
            }
            Msg::Done { result, refetch } => {
                match result {
                    Ok(text) => self.state.notify(text, false),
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
        }
    }
}
