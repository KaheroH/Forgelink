//! The list form (`y` and `Y` in Lists): one popup that adds a list item (its type, title and
//! that type's fields, straight onto the list), edits the selected one, or defines a new list
//! type in tend's `types.toml`.
//!
//! Tab and Shift-Tab (or the arrows) move between fields, Left and Right change a choice, Enter
//! saves and Esc closes without saving. Picking "new list type…" as the type turns the form
//! into the type form. A refused save reopens the form as it was, with the reason under it.

use ratatui::{
    Frame,
    crossterm::event::{KeyCode, KeyEvent, KeyModifiers},
    layout::Rect,
    style::Style,
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph},
};
use tend::Split;

use super::textbox::TextBox;
use super::theme;
use crate::app::AppState;
use crate::model::WorkItem;

/// The type choice that turns an add form into the type form.
pub const NEW_TYPE: &str = "\u{0}new";

/// What the form does on save.
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    Add,
    /// Edit the item with this key.
    Edit(String),
    NewType,
}

#[derive(Debug, Clone)]
pub enum Kind {
    Text,
    /// (value, label) pairs; the field's `choice` indexes them.
    Choice(Vec<(String, String)>),
}

#[derive(Debug, Clone)]
pub struct Field {
    /// `type`, `title`, `name`, `description`, `area`, `split`, or an area field's UDA name.
    pub key: &'static str,
    pub label: String,
    pub kind: Kind,
    pub text: TextBox,
    pub choice: usize,
}

impl Field {
    fn text(key: &'static str, label: impl Into<String>, value: impl Into<String>) -> Field {
        Field { key, label: label.into(), kind: Kind::Text, text: TextBox::new(value), choice: 0 }
    }

    fn choice(key: &'static str, label: impl Into<String>, options: Vec<(String, String)>, selected: &str) -> Field {
        let choice = options.iter().position(|(v, _)| v == selected).unwrap_or(0);
        Field { key, label: label.into(), kind: Kind::Choice(options), text: TextBox::new(""), choice }
    }

    /// The text typed, or the choice's value.
    pub fn value(&self) -> String {
        match &self.kind {
            Kind::Text => self.text.text().trim().to_string(),
            Kind::Choice(options) => options.get(self.choice).map(|(v, _)| v.clone()).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ListForm {
    pub mode: Mode,
    pub fields: Vec<Field>,
    pub focus: usize,
    /// Why the last save was refused.
    pub error: Option<String>,
}

/// Listable types as (name, `name – description`), in name order.
fn type_options(state: &AppState) -> Vec<(String, String)> {
    state
        .registry
        .listable()
        .map(|(n, t)| {
            let local = if t.local { " (yours)" } else { "" };
            let label = if t.description.is_empty() { format!("{n}{local}") } else { format!("{n} – {}{local}", t.description) };
            (n.clone(), label)
        })
        .collect()
}

/// The area a type lists under (`lists` when it has none, as triage does).
pub fn area_of(state: &AppState, ty: &str) -> String {
    state.registry.types.get(ty).and_then(|t| t.area.clone()).unwrap_or_else(|| "lists".into())
}

impl ListForm {
    /// A blank form for a new item, of the selected row's type when it has one.
    pub fn add(state: &AppState, ty: Option<&str>) -> ListForm {
        let mut options = type_options(state);
        options.push((NEW_TYPE.into(), "new list type…".into()));
        let first = ty.filter(|t| state.registry.types.get(*t).is_some_and(|d| d.is_listable())).map(str::to_string);
        let selected = first.unwrap_or_else(|| options[0].0.clone());
        let mut form = ListForm {
            mode: Mode::Add,
            fields: vec![Field::choice("type", "type", options, &selected), Field::text("title", "title", "")],
            focus: 1,
            error: None,
        };
        form.area_fields(state, None);
        form
    }

    /// The selected item, filled in.
    pub fn edit(state: &AppState, item: &WorkItem) -> ListForm {
        let ty = item.planning.tend.ty.clone().unwrap_or_default();
        let mut form = ListForm {
            mode: Mode::Edit(item.key().to_string()),
            fields: vec![Field::choice("type", "type", type_options(state), &ty), Field::text("title", "title", item.title.clone())],
            focus: 1,
            error: None,
        };
        form.area_fields(state, Some(item));
        form
    }

    /// The form for a new list type. Its progress kind needs an area that carries the fields
    /// it's counted in, which the save checks.
    pub fn new_type(state: &AppState) -> ListForm {
        let progress = [("", "none"), ("pages", "pages (reading's page and pages_total)"), ("episodes", "episodes (watching's episode and episodes_total)"), ("time", "time (playing's played and length, in minutes)"), ("listen", "listen (reading's listened and length: an audiobook's position)")]
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .to_vec();
        let mut areas: Vec<String> = state.registry.listable().filter_map(|(_, t)| t.area.clone()).collect();
        areas.sort();
        areas.dedup();
        ListForm {
            mode: Mode::NewType,
            fields: vec![
                Field::text("name", "name", ""),
                Field::text("description", "description", ""),
                Field::text("area", format!("area ({})", areas.join(", ")), ""),
                Field::choice("split", "progress", progress, ""),
            ],
            focus: 0,
            error: None,
        }
    }

    /// Replace the area fields with the chosen type's, keeping values typed under the same key.
    /// `item` fills them in when editing.
    fn area_fields(&mut self, state: &AppState, item: Option<&WorkItem>) {
        let ty = self.value("type");
        let typed: Vec<(&'static str, String)> = self.fields.iter().skip(2).map(|f| (f.key, f.value())).collect();
        self.fields.truncate(2);
        let split = state.registry.types.get(&ty).and_then(|t| t.split);
        for key in crate::fields::keys_for(&area_of(state, &ty), split) {
            let value = typed
                .iter()
                .find(|(k, _)| *k == key.name)
                .map(|(_, v)| v.clone())
                .or_else(|| item.and_then(|i| i.planning.fields.get(key.name)).map(|v| key.display(&v)))
                .unwrap_or_default();
            self.fields.push(Field::text(key.name, key.label, value));
        }
    }

    pub fn value(&self, key: &str) -> String {
        self.fields.iter().find(|f| f.key == key).map(Field::value).unwrap_or_default()
    }

    /// Handle a key. `Some(true)` saves, `Some(false)` closes, `None` keeps the form open.
    pub fn handle(&mut self, key: &KeyEvent, state: &AppState) -> Option<bool> {
        let n = self.fields.len();
        let back = key.code == KeyCode::BackTab || (key.code == KeyCode::Tab && key.modifiers.contains(KeyModifiers::SHIFT));
        match key.code {
            KeyCode::Esc => return Some(false),
            KeyCode::Enter => return Some(true),
            _ if back || key.code == KeyCode::Up => self.focus = (self.focus + n - 1) % n,
            KeyCode::Tab | KeyCode::Down => self.focus = (self.focus + 1) % n,
            KeyCode::Left | KeyCode::Right if matches!(self.fields[self.focus].kind, Kind::Choice(_)) => {
                let f = &mut self.fields[self.focus];
                let Kind::Choice(options) = &f.kind else { unreachable!("matched above") };
                let len = options.len();
                f.choice = if key.code == KeyCode::Right { (f.choice + 1) % len } else { (f.choice + len - 1) % len };
                if f.key == "type" {
                    if self.value("type") == NEW_TYPE {
                        tracing::info!("list form: new list type picked, so the form becomes the type form");
                        *self = ListForm::new_type(state);
                    } else {
                        self.area_fields(state, None);
                    }
                }
            }
            _ => {
                let f = &mut self.fields[self.focus];
                if matches!(f.kind, Kind::Text) {
                    let inner = f.text.drawn();
                    f.text.handle(key, inner);
                }
            }
        }
        self.error = None;
        None
    }

    pub fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        let title = match &self.mode {
            Mode::Add => " Add to a list ",
            Mode::Edit(_) => " Edit list item ",
            Mode::NewType => " New list type (saved to tend's types.toml) ",
        };
        let width = (area.width * 70 / 100).max(40).min(area.width);
        let label_w = self.fields.iter().map(|f| f.label.chars().count()).max().unwrap_or(0).min(usize::from(width / 3));
        let value_w = width.saturating_sub(u16::try_from(label_w).unwrap_or(0) + 5).max(1);
        let mut lines: Vec<Line> = vec![];
        for (i, f) in self.fields.iter().enumerate() {
            let focused = i == self.focus;
            let label = Span::styled(format!("{:<label_w$}  ", truncate(&f.label, label_w)), if focused { theme::key() } else { theme::dim() });
            let value: Vec<Span> = match &f.kind {
                Kind::Choice(options) => {
                    let text = options.get(f.choice).map(|(_, l)| l.as_str()).unwrap_or_default();
                    let style = if focused { theme::selected() } else { Style::new() };
                    vec![Span::styled(format!("‹ {} ›", truncate(text, usize::from(value_w).saturating_sub(4))), style)]
                }
                Kind::Text if focused => f.text.lines(value_w).into_iter().next().map(|l| l.spans).unwrap_or_default(),
                Kind::Text => vec![Span::raw(truncate(f.text.text(), usize::from(value_w)))],
            };
            lines.push(Line::from([vec![label], value].concat()));
        }
        lines.push(Line::raw(""));
        lines.push(Line::styled("Tab next · ←→ change a choice · Enter saves · Esc closes", theme::dim()));
        if let Some(e) = &self.error {
            lines.push(Line::styled(e.clone(), theme::warn()));
        }
        let height = (u16::try_from(lines.len()).unwrap_or(u16::MAX) + 2).min(area.height);
        let rect = Rect::new(area.x + (area.width - width) / 2, area.y + (area.height - height) / 3, width, height);
        frame.render_widget(Clear, rect);
        frame.render_widget(Paragraph::new(lines).block(Block::bordered().title(title).border_style(theme::focus())), rect);
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Whether `area` carries the fields `split` counts progress in, and if not, the area that does.
pub fn split_fits(area: &str, split: Split) -> Result<(), String> {
    let (done, total) = split.fields();
    let has = |area: &str| {
        // Listening is an audiobook's position, so it goes with reading's other fields.
        if split == Split::Listen && area != "reading" {
            return false;
        }
        let keys = crate::fields::keys_for(area, Some(split));
        keys.iter().any(|k| k.name == done) && keys.iter().any(|k| k.name == total)
    };
    if has(area) {
        return Ok(());
    }
    // Reading carries played and length for audiobooks only, so time finds playing.
    let home = ["reading", "watching", "playing"].into_iter().find(|a| has(a));
    Err(format!(
        "{} progress is counted in {done} and {total}, which the {area} area doesn't have: use {}, or no progress",
        split.as_str(),
        home.unwrap_or("an area that has them")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_needs_an_area_with_its_fields() {
        assert!(split_fits("playing", Split::Time).is_ok());
        assert!(split_fits("reading", Split::Pages).is_ok());
        let e = split_fits("boardgames", Split::Time).unwrap_err();
        assert!(e.contains("use playing"), "{e}");
        assert!(split_fits("watching", Split::Pages).unwrap_err().contains("use reading"));
        assert!(split_fits("reading", Split::Listen).is_ok());
        assert!(split_fits("reading", Split::Time).unwrap_err().contains("use playing"), "reading's times are an audiobook's");
        assert!(split_fits("playing", Split::Listen).unwrap_err().contains("use reading"));
    }
}
