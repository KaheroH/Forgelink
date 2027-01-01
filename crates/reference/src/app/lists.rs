//! tend's writes: jot a note into the inbox, triage it into a typed list item, promote a list
//! item to a task (which the dispatcher on htpc then acts on), and retry a failed action. Each
//! goes through the plan write queue like any other Taskwarrior change, after patching the row
//! on screen.

use chrono::{Local, NaiveDate};
use tend::lifecycle::Phase;
use tend::{Stage, State};
use tracing::{info, instrument};

use super::{App, Msg};
use crate::model::WorkItem;
use crate::tracker::taskwarrior::NewTask;

impl App {
    /// Add `text` to the inbox as a plain task with `tend_stage:inbox`.
    #[instrument(skip(self, text), fields(chars = text.len()))]
    pub fn jot(&mut self, text: &str) {
        let tw = self.tw.clone();
        let text = text.to_string();
        self.plan_write(async move {
            let uuid = tw
                .create(&NewTask {
                    description: text.clone(),
                    project: None,
                    scheduled: None,
                    estimate: None,
                    order: None,
                    parent: None,
                })
                .await?;
            tw.modify(uuid, &["tend_stage:inbox".to_string()]).await?;
            Ok(format!("In the inbox: {text}"))
        });
    }

    /// Turn an inbox note into a list item of type `ty` under `life.<area>.<slug>`, or with
    /// `None` into a plain task (no tend stage or type, its project left as it was).
    #[instrument(skip(self))]
    pub fn triage(&mut self, key: &str, ty: Option<String>) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else {
            return self.state.notify(format!("{} isn't a task", item.reference), true);
        };
        let (changes, project, stage, message) = match &ty {
            Some(t) => {
                let area = self.state.registry.types.get(t).and_then(|d| d.area.clone()).unwrap_or_else(|| "lists".into());
                let project = tend::project_for(&area, &item.title);
                info!(ty = %t, %area, %project, "triaged into a list item: project from the type's area and the title");
                (
                    vec![format!("tend_type:{t}"), "tend_stage:list".into(), format!("project:{project}")],
                    Some(project),
                    Some(Stage::List),
                    format!("Listed as {t}: {}", item.title),
                )
            }
            None => (
                vec!["tend_type:".into(), "tend_stage:".into()],
                None,
                None,
                format!("Now a plain task: {}", item.title),
            ),
        };
        self.patch(key, |i| {
            i.planning.tend.ty = ty.clone();
            i.planning.tend.stage = stage;
            if let Some(p) = &project {
                i.project = p.clone();
            }
        });
        self.write_tend(uuid, changes, message);
    }

    /// `+`: a list item (or one logged ad hoc) goes in progress, and a finished or dropped one
    /// is read or watched again. The trace ID of this keypress goes on the task, so the
    /// dispatcher's run and the app it calls continue this trace. Until the action has run once
    /// (`tend_acted`), the state is the lookup's and is cleared, so the action runs.
    #[instrument(skip(self))]
    pub fn promote(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else {
            return self.state.notify(format!("{} isn't a task", item.reference), true);
        };
        match item.planning.tend.phase(item.is_done()) {
            Some(Phase::Finished | Phase::Dropped) => return self.again(key),
            Some(Phase::Paused) => return self.resume(key),
            Some(Phase::Listed) => {}
            Some(Phase::InProgress) if item.planning.tend.stage == Some(Stage::Logged) => {}
            _ => return self.state.notify(format!("{} isn't a list item – + promotes those", item.title), true),
        }
        let (changes, message) = self.promote_changes(&item);
        self.patch(key, |i| {
            i.planning.tend.stage = Some(Stage::Task);
            if tend::lifecycle::promote_clears(i.planning.tend.acted) {
                i.planning.tend.state = None;
                i.planning.tend.status.clear();
            }
        });
        self.write_tend(uuid, changes, message);
    }

    /// The writes and message for promoting `item`.
    fn promote_changes(&self, item: &WorkItem) -> (Vec<String>, String) {
        let ty = item.planning.tend.ty.clone().unwrap_or_default();
        let acts = self.state.registry.types.get(&ty).is_some_and(|t| t.on == tend::Trigger::Promote);
        let acted = item.planning.tend.acted;
        let clears = tend::lifecycle::promote_clears(acted);
        let trace = crate::trace::current().unwrap_or_else(crate::trace::new_id);
        info!(%ty, acts, acted, clears, %trace, "promoted: in progress; the state is cleared only while the action has never run, so the dispatcher runs it once");
        let message = match () {
            _ if acted => format!("{} is in progress again", item.title),
            _ if acts => format!("Promoted {} – the dispatcher will act on it", item.title),
            _ => format!("Promoted {}", item.title),
        };
        let mut changes = vec!["tend_stage:task".into(), format!("tend_trace:{trace}")];
        if clears {
            changes.extend(["tend_state:".to_string(), "tend_status:".to_string()]);
        }
        (changes, message)
    }

    /// `b` or `J` on an entry that isn't in progress puts it there first: a listed one is
    /// promoted and a paused one resumed. Its write is queued ahead of the caller's.
    pub fn start(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else { return };
        match item.planning.tend.phase(item.is_done()) {
            Some(Phase::Listed) => {
                info!(title = %item.title, "starting a listed entry: promoted first");
                self.promote(key);
            }
            Some(Phase::Paused) => {
                info!(title = %item.title, "starting a paused entry: resumed first");
                self.resume(key);
            }
            _ => {}
        }
    }

    /// The entry's open chunks and sessions: (uuid, span, weekdays).
    fn held(&self, key: &str) -> Vec<Held> {
        self.state
            .rows
            .iter()
            .filter(|r| {
                let t = &r.item.planning.tend;
                r.item.planning.parent.as_deref() == Some(key) && (t.span.is_some() || t.days.is_some()) && !r.item.is_done()
            })
            .filter_map(|r| Some((r.item.task_uuid()?, r.item.planning.tend.span, r.item.planning.tend.days.clone())))
            .collect()
    }

    /// `z`: pause an entry in progress, or resume a paused one.
    #[instrument(skip(self))]
    pub fn toggle_pause(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        match item.planning.tend.phase(item.is_done()) {
            Some(Phase::InProgress) => self.pause(key, None),
            Some(Phase::Paused) => self.resume(key),
            _ => self.state.notify(format!("{} isn't in progress or paused – z pauses and resumes those", item.title), true),
        }
    }

    /// Off the plan, with its open chunks and sessions held back with it: `tend_stage:paused`
    /// and `scheduled` cleared on the entry and each of them.
    fn pause(&mut self, key: &str, why: Option<&str>) {
        let Some(item) = self.item(key).cloned() else { return };
        let Some(uuid) = item.task_uuid() else { return };
        let held = self.held(key);
        info!(title = %item.title, held = held.len(), why, "paused: its open chunks and sessions are unscheduled and held back with it");
        let keys: Vec<String> = self.state.rows.iter().filter(|r| held.iter().any(|(u, _, _)| Some(*u) == r.item.task_uuid())).map(|r| r.item.key().to_string()).collect();
        self.patch(key, |i| {
            i.planning.tend.stage = Some(Stage::Paused);
            i.planning.scheduled = None;
        });
        for k in &keys {
            self.patch(k, |i| {
                i.planning.tend.stage = Some(Stage::Paused);
                i.planning.scheduled = None;
            });
        }
        let held_note = match held.len() {
            0 => String::new(),
            n => format!(" – {n} open chunks and sessions held"),
        };
        let message = format!("Paused {}{held_note}{}", item.title, why.map(|w| format!(" ({w})")).unwrap_or_default());
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.modify(uuid, &["tend_stage:paused".to_string(), "scheduled:".to_string()]).await?;
            for (child, _, _) in held {
                tw.modify(child, &["tend_stage:paused".to_string(), "scheduled:".to_string()]).await?;
            }
            Ok(message)
        });
    }

    /// In progress again, its held chunks back on the plan from today: the chunks in span
    /// order on their weekdays, each session on its next weekday.
    fn resume(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else { return };
        let Some(uuid) = item.task_uuid() else { return };
        let held = self.held(key);
        let today = Local::now().date_naive();
        let mut chunks: Vec<_> = held.iter().filter(|(_, span, _)| span.is_some()).collect();
        chunks.sort_by_key(|(_, span, _)| span.map(|s| s.0));
        let weekdays = super::media::days_from_text(chunks.iter().find_map(|(_, _, d)| d.as_deref()).unwrap_or("daily"));
        let days: std::collections::BTreeMap<uuid::Uuid, NaiveDate> = chunks.iter().map(|(u, _, _)| *u).zip(super::media::chunk_days(today, chunks.len(), &weekdays)).collect();
        let plan: Vec<(uuid::Uuid, NaiveDate)> = held
            .iter()
            .map(|(u, _, d)| (*u, days.get(u).copied().unwrap_or_else(|| super::media::chunk_days(today, 1, &super::media::days_from_text(d.as_deref().unwrap_or("daily")))[0])))
            .collect();
        let first = plan.iter().map(|(_, d)| *d).min();
        info!(title = %item.title, held = held.len(), chunks = chunks.len(), ?first, "resumed: held chunks rescheduled from today on their weekdays");
        self.patch(key, |i| i.planning.tend.stage = Some(Stage::Task));
        for (child, day) in &plan {
            if let Some(k) = self.state.rows.iter().find(|r| r.item.task_uuid() == Some(*child)).map(|r| r.item.key().to_string()) {
                self.patch(&k, |i| {
                    i.planning.tend.stage = None;
                    i.planning.scheduled = Some(*day);
                });
            }
        }
        let message = format!("Resumed {}{}", item.title, first.map(|d| format!(" – next on {}", d.format("%a %d"))).unwrap_or_default());
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.modify(uuid, &["tend_stage:task".to_string()]).await?;
            for (child, day) in plan {
                tw.modify(child, &["tend_stage:".to_string(), format!("scheduled:{day}")]).await?;
            }
            Ok(message)
        });
    }

    /// `-`: unmark an entry in progress. Back to the list when nothing was logged on it (its
    /// unstarted chunks deleted), else paused, since it was started. The action's state stays;
    /// `tend_acted` is set when there is one, so promoting again doesn't rerun it.
    #[instrument(skip(self))]
    pub fn unmark(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else { return };
        if item.planning.tend.phase(item.is_done()) != Some(Phase::InProgress) {
            return self.state.notify(format!("{} isn't in progress – - unmarks those", item.title), true);
        }
        if tend::lifecycle::unmark_to(self.state.entry_started(&item)) == Stage::Paused {
            return self.pause(key, Some("it was started, so paused rather than listed"));
        }
        let held: Vec<uuid::Uuid> = self.held(key).into_iter().map(|(u, _, _)| u).collect();
        let mut changes = vec!["tend_stage:list".to_string()];
        let mark_acted = item.planning.tend.state.is_some() && !item.planning.tend.acted;
        if mark_acted {
            changes.push("tend_acted:now".into());
        }
        info!(title = %item.title, deleted = held.len(), mark_acted, "unmark: nothing logged, so back to the list; unstarted chunks deleted");
        self.patch(key, |i| {
            i.planning.tend.stage = Some(Stage::List);
            i.planning.tend.acted |= mark_acted;
        });
        let message = format!("{} is back on the list", item.title);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.modify(uuid, &changes).await?;
            for child in held {
                tw.delete(child).await?;
            }
            Ok(message)
        });
    }

    /// `+` on a finished or dropped entry: a new entry in progress with the work's fields (not
    /// the last time's progress or feelings), linked back by `tend_previous`. The old one stays
    /// finished, so the Diary keeps it, and the action runs again for the new one.
    fn again(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else { return };
        let Some(old) = item.task_uuid() else { return };
        let trace = crate::trace::current().unwrap_or_else(crate::trace::new_id);
        info!(title = %item.title, %old, %trace, "again: a new entry in progress copies the work's fields and links back; the finished one stays as it is");
        let message = format!("{} again: a new entry, in progress", item.title);
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.again(old, &trace).await?;
            Ok(message)
        });
    }

    /// Clear the action's state, so the dispatcher runs it again.
    #[instrument(skip(self))]
    pub fn retry(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else {
            return self.state.notify(format!("{} isn't a task", item.reference), true);
        };
        if item.planning.tend.ty.is_none() || item.planning.tend.state.is_none() {
            return self.state.notify(format!("{} has no action to retry", item.title), true);
        }
        let was = item.planning.tend.state.map(State::as_str).unwrap_or("");
        info!(was, "retry: state cleared so the dispatcher runs the action again");
        let trace = crate::trace::current().unwrap_or_else(crate::trace::new_id);
        self.patch(key, |i| {
            i.planning.tend.state = None;
            i.planning.tend.status.clear();
        });
        self.write_tend(
            uuid,
            vec!["tend_state:".into(), "tend_status:".into(), format!("tend_trace:{trace}")],
            format!("Retrying {} (was {was})", item.title),
        );
    }

    fn write_tend(&mut self, uuid: uuid::Uuid, changes: Vec<String>, message: String) {
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.modify(uuid, &changes).await?;
            Ok::<_, anyhow::Error>(message)
        });
    }

    /// Add a list item of type `ty` straight onto the list (no inbox), with the fields typed in
    /// the list form. Counts must be whole numbers; nothing is written otherwise.
    #[instrument(skip(self, fields), fields(fields = fields.len()))]
    pub fn add_list_item(&mut self, ty: &str, title: &str, fields: &[(&'static str, String)]) -> Result<(), String> {
        if title.is_empty() {
            return Err("The title first".into());
        }
        let def = self.state.registry.types.get(ty).ok_or_else(|| format!("{ty} isn't in the registry"))?;
        let area = def.area.clone().unwrap_or_else(|| "lists".into());
        let (counts, text) = split_values(&area, fields)?;
        let project = tend::project_for(&area, title);
        info!(%ty, %area, %project, counts = counts.len(), text = text.len(), "list form: adding straight onto the list, list stage, so nothing runs until it's promoted");
        let entry = crate::tracker::taskwarrior::Logged {
            uuid: uuid::Uuid::new_v4(),
            description: title.to_string(),
            project: Some(project),
            ty: Some(ty.to_string()),
            stage: Some(Stage::List),
            parent: None,
            end: None,
            span: None,
            minutes: None,
            feelings: vec![],
            note: None,
            fields: counts,
            text,
        };
        let message = format!("Listed as {ty}: {title}");
        let tw = self.tw.clone();
        self.plan_write(async move {
            tw.create_logged(&entry).await?;
            Ok(message)
        });
        Ok(())
    }

    /// Save the list form's edit of `key`: its title, its type (which moves it to the new type's
    /// area, as triage does) and its area fields. Only what changed is written.
    #[instrument(skip(self, fields), fields(fields = fields.len()))]
    pub fn edit_list_item(&mut self, key: &str, ty: &str, title: &str, fields: &[(&'static str, String)]) -> Result<(), String> {
        if title.is_empty() {
            return Err("The title can't be empty".into());
        }
        let item = self.item(key).cloned().ok_or("That item isn't loaded")?;
        let uuid = item.task_uuid().ok_or_else(|| format!("{} isn't a task", item.reference))?;
        let def = self.state.registry.types.get(ty).ok_or_else(|| format!("{ty} isn't in the registry"))?;
        let area = def.area.clone().unwrap_or_else(|| "lists".into());
        // Times typed as `11h42m` are compared and written as stored: minutes.
        let fields = &normalised(&area, fields)?;
        let mut changes = vec![];
        if title != item.title {
            changes.push(format!("description:{title}"));
        }
        let old_ty = item.planning.tend.ty.clone().unwrap_or_default();
        let moved = old_ty != ty && item.area() != area;
        let project = moved.then(|| tend::project_for(&area, title));
        if old_ty != ty {
            changes.push(format!("tend_type:{ty}"));
        }
        if let Some(p) = &project {
            changes.push(format!("project:{p}"));
        }
        let field_changes: Vec<crate::fields::Change> = fields
            .iter()
            .filter(|(k, v)| item.planning.fields.get(k).unwrap_or_default() != *v)
            .map(|(k, v)| (*k, Some(v.clone()).filter(|v| !v.is_empty())))
            .collect();
        changes.extend(crate::fields::modify_args(&field_changes));
        if changes.is_empty() {
            self.state.notify("Nothing changed", false);
            return Ok(());
        }
        info!(task = %item.reference, %ty, moved, writes = changes.len(), "list form: writing only what changed; a new type's area moves the project too");
        let updated = crate::fields::apply(&area, &item.planning.fields, &field_changes);
        self.patch(key, |i| {
            i.title = title.to_string();
            i.planning.tend.ty = Some(ty.to_string());
            if let Some(p) = &project {
                i.project = p.clone();
            }
            i.planning.fields = updated.clone();
        });
        self.write_tend(uuid, changes, format!("Saved {title}"));
        Ok(())
    }

    /// Define a list type in tend's `types.toml` and load it: a name, an area, and how progress
    /// is counted, with no commands. The registry's own types can't be redefined here.
    #[instrument(skip(self, def), fields(area = %def.area, split = ?def.split))]
    pub fn add_list_type(&mut self, name: &str, def: tend::LocalType) -> Result<(), String> {
        if !tend::registry::valid_name(name) {
            return Err("A type's name is lowercase letters, digits, - and _, starting with a letter: boardgame".into());
        }
        if self.state.registry.types.contains_key(name) {
            return Err(format!("{name} is a type already"));
        }
        if !tend::registry::valid_name(&def.area) {
            return Err("An area is lowercase letters, digits, - and _, starting with a letter: playing".into());
        }
        if let Some(split) = def.split {
            crate::ui::form::split_fits(&def.area, split)?;
        }
        let path = tend::Registry::types_path();
        let mut local = tend::registry::read_local(&path).map_err(|e| e.to_string())?;
        local.types.insert(name.to_string(), def);
        let written = tend::registry::write_local(&path, &local).map_err(|e| e.to_string())?;
        let (registry, error) = crate::tendlink::load_registry();
        info!(%name, path = %path.display(), target = %written.display(), types = registry.types.len(), ?error, "list type saved to types.toml and the registry reloaded");
        self.state.registry = registry;
        self.state.registry_error = error;
        self.state.notify(format!("New list type {name}, saved to {} – commit it to share it with the other hosts", written.display()), false);
        Ok(())
    }

    /// Read every registered app's unit states, for the Directory.
    pub fn refresh_units(&mut self) {
        if self.state.registry.apps.is_empty() {
            return;
        }
        let registry = self.state.registry.clone();
        let here = self.state.host.clone();
        self.spawn(async move { Msg::Units(crate::tendlink::units(&registry, &here).await.map_err(|e| format!("{e:#}"))) });
    }
}


/// An open chunk or session: its uuid, span (none for a session) and weekdays.
type Held = (uuid::Uuid, Option<(u32, u32)>, Option<String>);

/// The list form's values, typed by the area's fields: (counts, text), empty values left out.
/// A count that isn't a whole number, or a time that doesn't read, refuses the whole save.
type Typed = (Vec<(&'static str, u32)>, Vec<(&'static str, String)>);

/// The form's values as stored: times (`11h42m`, `11:42`) as minutes, counts checked. Empty
/// values stay empty, meaning "clear it".
fn normalised(area: &str, fields: &[(&'static str, String)]) -> Result<Vec<(&'static str, String)>, String> {
    fields
        .iter()
        .map(|(k, v)| match crate::fields::keys(area).iter().find(|key| key.name == *k) {
            Some(key) if !v.is_empty() => key.normalise(v).map(|v| (*k, v)),
            _ => Ok((*k, v.clone())),
        })
        .collect()
}

fn split_values(area: &str, fields: &[(&'static str, String)]) -> Result<Typed, String> {
    let fields = normalised(area, fields)?;
    let mut counts = vec![];
    let mut text = vec![];
    for key in crate::fields::keys(area) {
        let Some((_, v)) = fields.iter().find(|(k, _)| *k == key.name).filter(|(_, v)| !v.is_empty()) else { continue };
        match key.kind {
            crate::fields::Kind::Count | crate::fields::Kind::Minutes => counts.push((key.name, v.parse::<u32>().map_err(|_| format!("{} needs a whole number, not {v:?}", key.label))?)),
            crate::fields::Kind::Text => text.push((key.name, v.clone())),
        }
    }
    Ok((counts, text))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use ratatui::crossterm::event::{KeyCode, KeyEvent};

    use super::App;
    use tend::Stage;
    use crate::ui::form::ListForm;

    fn settle(app: &mut App) {
        let start = Instant::now();
        loop {
            app.tick();
            if app.writes_pending == 0 && !app.state.loading() {
                return;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never settled");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn type_in(form: &mut ListForm, app: &App, text: &str) {
        for c in text.chars() {
            assert_eq!(form.handle(&KeyEvent::from(KeyCode::Char(c)), &app.state), None);
        }
    }

    fn fields(form: &ListForm) -> Vec<(&'static str, String)> {
        form.fields.iter().filter(|f| !matches!(f.key, "type" | "title")).map(|f| (f.key, f.value())).collect()
    }

    fn drawn(form: &ListForm) -> String {
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(100, 20)).unwrap();
        term.draw(|f| form.draw(f)).unwrap();
        let buf = term.backend().buffer();
        (0..buf.area.height).map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect()
    }

    /// A registry with a game and a book type, and an empty types.toml, set once for every
    /// live test here (they run on threads of one process, sharing the environment).
    fn registry() -> std::path::PathBuf {
        static DIR: std::sync::OnceLock<tempfile::TempDir> = std::sync::OnceLock::new();
        let dir = DIR.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let reg = dir.path().join("registry.toml");
            std::fs::write(
                &reg,
                "[apps.tend]\n[types.game]\napp = \"tend\"\ndescription = \"a game to play\"\narea = \"playing\"\naction = [\"tend\", \"act\", \"game\"]\nsplit = \"time\"\n\n[types.book]\napp = \"tend\"\narea = \"reading\"\naction = [\"tend\", \"act\", \"book\"]\nsplit = \"pages\"\n",
            )
            .unwrap();
            // SAFETY: set once, before any app here reads them; no other test reads these.
            unsafe {
                std::env::set_var("TEND_REGISTRY", &reg);
                std::env::set_var("TEND_TYPES", dir.path().join("types.toml"));
            }
            dir
        });
        dir.path().join("types.toml")
    }

    /// `cargo test -p forgelink-reference -- --ignored`
    #[test]
    #[ignore = "needs Taskwarrior installed"]
    fn the_list_form_adds_edits_and_defines_types() {
        crate::tracker::taskwarrior::sandbox();
        let types = registry();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let cfg: crate::config::Config = toml::from_str("").unwrap();
        let mut app = App::new(&cfg, rt.handle().clone()).unwrap();
        settle(&mut app);

        // Add: the type's area decides the fields; switching type swaps them.
        let mut form = ListForm::add(&app.state, Some("game"));
        assert_eq!(form.fields.iter().map(|f| f.key).collect::<Vec<_>>(), ["type", "title", "developer", "released", "genres", "platforms", "played", "length"]);
        type_in(&mut form, &app, "Hades");
        form.focus = 0;
        form.handle(&KeyEvent::from(KeyCode::Left), &app.state);
        assert_eq!(form.value("type"), "book");
        assert!(form.fields.iter().any(|f| f.key == "author"));
        form.handle(&KeyEvent::from(KeyCode::Right), &app.state);
        assert_eq!(form.value("type"), "game");
        assert_eq!(form.value("title"), "Hades", "the title survives a type change");
        form.focus = 2;
        type_in(&mut form, &app, "Supergiant Games");
        form.focus = 6;
        type_in(&mut form, &app, "90");
        let screen = drawn(&form);
        assert!(screen.contains("Add to a list") && screen.contains("‹ game – a game to play ›") && screen.contains("Supergiant Games"), "{screen}");
        app.add_list_item(&form.value("type"), &form.value("title"), &fields(&form)).unwrap();
        settle(&mut app);
        let item = app.state.rows.iter().find(|r| r.item.title == "Hades").map(|r| r.item.clone()).expect("listed");
        assert_eq!(item.planning.tend.ty.as_deref(), Some("game"));
        assert_eq!(item.planning.tend.stage, Some(tend::Stage::List));
        assert_eq!(item.project, "life.playing.hades");
        assert_eq!(item.planning.fields.get("developer").as_deref(), Some("Supergiant Games"));
        assert_eq!(item.planning.fields.progress().as_deref(), Some("1h30m played"));

        // Edit: filled in; only what changed is written.
        let mut form = ListForm::edit(&app.state, &item);
        assert_eq!(form.value("played"), "90");
        form.focus = 7;
        type_in(&mut form, &app, "1320");
        let bad = app.add_list_item("game", "Celeste", &[("played", "1h".into())]).unwrap_err();
        assert!(bad.contains("whole number"), "{bad}");
        app.edit_list_item(item.key(), &form.value("type"), "Hades (2020)", &fields(&form)).unwrap();
        settle(&mut app);
        let item = app.item(item.key()).cloned().unwrap();
        assert_eq!(item.title, "Hades (2020)");
        assert_eq!(item.planning.fields.progress().as_deref(), Some("1h30m/~22h"));

        // New type: saved to types.toml, loaded, and offered at once.
        let refused = app.add_list_type("boardgame", tend::LocalType { description: String::new(), area: "boardgames".into(), split: Some(tend::Split::Time) }).unwrap_err();
        assert!(refused.contains("use playing"), "{refused}");
        assert!(app.add_list_type("game", tend::LocalType { area: "playing".into(), ..Default::default() }).unwrap_err().contains("already"));
        app.add_list_type("boardgame", tend::LocalType { description: "a board game".into(), area: "playing".into(), split: Some(tend::Split::Time) }).unwrap();
        assert!(app.state.registry.types["boardgame"].local);
        assert!(std::fs::read_to_string(&types).unwrap().contains("[types.boardgame]"));
        let form = ListForm::add(&app.state, Some("boardgame"));
        assert_eq!(form.value("type"), "boardgame");
        assert!(form.fields.iter().any(|f| f.key == "played"));

        // The add form's last type turns it into the type form.
        let mut form = ListForm::add(&app.state, Some("game"));
        form.focus = 0;
        form.handle(&KeyEvent::from(KeyCode::Left), &app.state);
        assert_eq!(form.mode, crate::ui::form::Mode::Add, "book first");
        let mut form = ListForm::add(&app.state, Some("game"));
        form.focus = 0;
        form.handle(&KeyEvent::from(KeyCode::Right), &app.state);
        assert_eq!(form.mode, crate::ui::form::Mode::NewType);
        assert!(drawn(&form).contains("New list type"));
    }

    fn find<'a>(app: &'a App, title: &str) -> &'a crate::model::WorkItem {
        app.state.rows.iter().map(|r| &r.item).filter(|i| i.title == title && i.planning.parent.is_none()).max_by_key(|i| (!i.is_done(), i.reference.clone())).unwrap_or_else(|| panic!("{title} not loaded"))
    }

    fn children(app: &App, key: &str) -> Vec<crate::model::WorkItem> {
        app.state.rows.iter().map(|r| r.item.clone()).filter(|i| i.planning.parent.as_deref() == Some(key) && !i.is_done()).collect()
    }

    fn lists_text(app: &App) -> Vec<String> {
        crate::ui::panes::lists::listing(&app.state).lines.iter().map(|l| l.to_string()).collect()
    }

    /// `cargo test -p forgelink-reference -- --ignored`: a listed book is promoted, split,
    /// paused (its chunks held), resumed (back on the plan), dropped part-way, and started
    /// again; an unstarted one unmarks back to the list; the filter hides a type.
    #[test]
    #[ignore = "needs Taskwarrior installed"]
    fn entries_move_between_listed_in_progress_paused_and_dropped() {
        use tend::lifecycle::Phase;
        crate::tracker::taskwarrior::sandbox();
        registry();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let cfg: crate::config::Config = toml::from_str("").unwrap();
        let mut app = App::new(&cfg, rt.handle().clone()).unwrap();
        app.state.saved.lists = crate::store::ListFilter::default();
        settle(&mut app);
        app.add_list_item("book", "Middlemarch", &[("pages_total", "800".into())]).unwrap();
        app.add_list_item("book", "Vineland", &[("pages_total", "400".into())]).unwrap();
        settle(&mut app);
        assert!(lists_text(&app).iter().any(|l| l.contains("○ Middlemarch  p. 0/800")), "{:?}", lists_text(&app));

        // Promote: in progress, and the never-acted state is cleared.
        let key = find(&app, "Middlemarch").key().to_string();
        app.promote(&key);
        settle(&mut app);
        assert_eq!(find(&app, "Middlemarch").planning.tend.phase(false), Some(Phase::InProgress));
        assert!(lists_text(&app).iter().any(|l| l.contains("▹ Middlemarch")), "promoted, nothing logged: {:?}", lists_text(&app));

        // Split, then pause: the chunks are held, off the plan.
        app.split_entry(&key, "200");
        settle(&mut app);
        assert_eq!(children(&app, &key).len(), 4);
        app.toggle_pause(&key);
        settle(&mut app);
        assert_eq!(find(&app, "Middlemarch").planning.tend.stage, Some(Stage::Paused));
        assert_eq!(find(&app, "Middlemarch").planning.scheduled, None, "off the plan itself too");
        let held = children(&app, &key);
        assert!(held.iter().all(|c| c.planning.tend.stage == Some(Stage::Paused) && c.planning.scheduled.is_none()), "{held:?}");
        assert!(held.iter().all(|c| !c.planning.tend.on_plan(false)));
        assert!(lists_text(&app).iter().any(|l| l.contains("‖ Middlemarch  p. 0/800")), "{:?}", lists_text(&app));

        // Resume: back in progress, the chunks from today in span order.
        app.toggle_pause(&key);
        settle(&mut app);
        let mut back = children(&app, &key);
        back.sort_by_key(|c| c.planning.tend.span);
        assert!(back.iter().all(|c| c.planning.tend.stage.is_none()));
        assert_eq!(back[0].planning.scheduled, Some(chrono::Local::now().date_naive()));
        assert!(back.windows(2).all(|w| w[0].planning.scheduled < w[1].planning.scheduled));

        // Unmark with progress logged pauses it; Vineland, never started, goes back to the list.
        app.finish_chunk(back[0].key(), vec![], None, None);
        settle(&mut app);
        assert!(lists_text(&app).iter().any(|l| l.contains("▸ Middlemarch  p. 200/800")), "a chunk logged: {:?}", lists_text(&app));
        app.unmark(&key);
        settle(&mut app);
        assert_eq!(find(&app, "Middlemarch").planning.tend.stage, Some(Stage::Paused));
        let vineland = find(&app, "Vineland").key().to_string();
        app.promote(&vineland);
        settle(&mut app);
        app.unmark(&vineland);
        settle(&mut app);
        assert_eq!(find(&app, "Vineland").planning.tend.stage, Some(Stage::List));

        // Finishing a paused book at p. 200 of 800 drops it, and the Diary says so.
        let item = find(&app, "Middlemarch").clone();
        assert_eq!(crate::app::finishing(&app.state, &item), Some(crate::app::Finishing::Entry { dropped: true }));
        app.finish_entry(&key, vec!["bored".into()], None, true);
        settle(&mut app);
        let done = find(&app, "Middlemarch");
        assert!(done.is_done() && done.planning.tend.dropped);
        let events = crate::ui::panes::diary::events(&app.state);
        let e = events.iter().find(|e| e.row.item.key() == key).expect("in the Diary");
        assert!(e.dropped);
        assert_eq!(e.amount, 0, "its one chunk already counted the 200 pages");
        assert!(!lists_text(&app).iter().any(|l| l.contains("Middlemarch")), "finished entries hide by default");
        app.state.saved.lists.done = true;
        assert!(lists_text(&app).iter().any(|l| l.contains("✗ Middlemarch")), "{:?}", lists_text(&app));

        // Again: a new entry in progress, linked back, progress from nothing.
        app.promote(&key);
        settle(&mut app);
        let again = find(&app, "Middlemarch");
        assert!(!again.is_done());
        assert_eq!(again.planning.tend.previous.as_deref(), Some(key.as_str()));
        assert_eq!(again.planning.tend.stage, Some(Stage::Task));
        assert_eq!(again.planning.fields.progress().as_deref(), Some("p. 0/800"));

        // The filter hides a type.
        app.state.saved.lists.hidden_types.insert("book".into());
        assert!(!lists_text(&app).iter().any(|l| l.contains("Middlemarch")));
        app.state.saved.lists = crate::store::ListFilter::default();
    }

    #[test]
    fn form_values_are_typed_by_the_areas_fields() {
        let (counts, text) = super::split_values("playing", &[("played", "90".into()), ("developer", "Supergiant".into()), ("genres", String::new())]).unwrap();
        assert_eq!(counts, [("played", 90)]);
        assert_eq!(text, [("developer", "Supergiant".to_string())]);
        let (counts, _) = super::split_values("playing", &[("length", "22h".into())]).unwrap();
        assert_eq!(counts, [("length", 1320)], "a time is stored as minutes");
        assert!(super::split_values("playing", &[("length", "soon".into())]).unwrap_err().contains("needs a time"));
        assert!(super::split_values("reading", &[("pages_total", "4h".into())]).unwrap_err().contains("whole number"));
        let (counts, text) = super::split_values("reading", &[("length", "16:10".into()), ("narrator", "Ray Porter".into())]).unwrap();
        assert_eq!((counts, text), (vec![("length", 970)], vec![("narrator", "Ray Porter".to_string())]));
    }
}
