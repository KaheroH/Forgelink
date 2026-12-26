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

