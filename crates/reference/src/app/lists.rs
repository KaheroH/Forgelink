//! tend's writes: jot a note into the inbox, triage it into a typed list item, promote a list
//! item to a task (which the dispatcher on htpc then acts on), and retry a failed action. Each
//! goes through the plan write queue like any other Taskwarrior change, after patching the row
//! on screen.

use tend::{Stage, State};
use tracing::{info, instrument};

use super::{App, Msg};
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

    /// A list item becomes a task. The trace ID of this keypress goes on the task, so the
    /// dispatcher's run and the app it calls continue this trace.
    #[instrument(skip(self))]
    pub fn promote(&mut self, key: &str) {
        let Some(item) = self.item(key).cloned() else {
            return self.state.notify("Nothing selected", true);
        };
        let Some(uuid) = item.task_uuid() else {
            return self.state.notify(format!("{} isn't a task", item.reference), true);
        };
        let logged = item.planning.tend.stage == Some(Stage::Logged);
        if item.planning.tend.stage != Some(Stage::List) && !logged {
            return self.state.notify(format!("{} isn't a list item – + promotes those", item.title), true);
        }
        let ty = item.planning.tend.ty.clone().unwrap_or_default();
        let acts = self.state.registry.types.get(&ty).is_some_and(|t| t.on == tend::Trigger::Promote);
        let trace = crate::trace::current().unwrap_or_else(crate::trace::new_id);
        info!(%ty, acts, %trace, "promoted: the dispatcher acts on it if its type runs on promote");
        self.patch(key, |i| {
            i.planning.tend.stage = Some(Stage::Task);
            if logged {
                i.planning.tend.state = None;
            }
        });
        let message = if acts { format!("Promoted {} – the dispatcher will act on it", item.title) } else { format!("Promoted {}", item.title) };
        let mut changes = vec!["tend_stage:task".into(), format!("tend_trace:{trace}")];
        // A logged entry's state is its lookup's: cleared, so the action runs.
        if logged {
            info!("promoting an entry logged ad hoc: its lookup's state is cleared so the action runs");
            changes.extend(["tend_state:".to_string(), "tend_status:".to_string()]);
        }
        self.write_tend(uuid, changes, message);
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
        split_values(&area, fields)?;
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


/// The list form's values, typed by the area's fields: (counts, text), empty values left out.
/// A count that isn't a whole number refuses the whole save.
type Typed = (Vec<(&'static str, u32)>, Vec<(&'static str, String)>);

fn split_values(area: &str, fields: &[(&'static str, String)]) -> Result<Typed, String> {
    let mut counts = vec![];
    let mut text = vec![];
    for key in crate::fields::keys(area) {
        let Some((_, v)) = fields.iter().find(|(k, _)| *k == key.name).filter(|(_, v)| !v.is_empty()) else { continue };
        match key.kind {
            crate::fields::Kind::Count => counts.push((key.name, v.parse::<u32>().map_err(|_| format!("{} needs a whole number, not {v:?}", key.label))?)),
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

    /// `cargo test -p forgelink-reference -- --ignored`
    #[test]
    #[ignore = "needs Taskwarrior installed"]
    fn the_list_form_adds_edits_and_defines_types() {
        crate::tracker::taskwarrior::sandbox();
        let dir = tempfile::tempdir().unwrap();
        let reg = dir.path().join("registry.toml");
        std::fs::write(
            &reg,
            "[apps.tend]\n[types.game]\napp = \"tend\"\ndescription = \"a game to play\"\narea = \"playing\"\naction = [\"tend\", \"act\", \"game\"]\nsplit = \"time\"\n\n[types.book]\napp = \"tend\"\narea = \"reading\"\naction = [\"tend\", \"act\", \"book\"]\nsplit = \"pages\"\n",
        )
        .unwrap();
        let types = dir.path().join("types.toml");
        // SAFETY: set before the app reads them; no other test reads these.
        unsafe {
            std::env::set_var("TEND_REGISTRY", &reg);
            std::env::set_var("TEND_TYPES", &types);
        }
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

    #[test]
    fn form_values_are_typed_by_the_areas_fields() {
        let (counts, text) = super::split_values("playing", &[("played", "90".into()), ("developer", "Supergiant".into()), ("genres", String::new())]).unwrap();
        assert_eq!(counts, [("played", 90)]);
        assert_eq!(text, [("developer", "Supergiant".to_string())]);
        assert!(super::split_values("playing", &[("length", "22h".into())]).unwrap_err().contains("whole number"));
    }
}
