//! A view is a tab: a layout tree plus the panes its leaves point at, and which one has focus.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow};

use ratatui::layout::Rect;
use tracing::debug;

use super::layout::{self, LayoutSpec, Node, PaneId, SplitDir, Toward};
use super::panes::{self, Pane};
use crate::config::ViewSpec;

pub struct View {
    pub name: String,
    pub root: Node,
    pub panes: HashMap<PaneId, Box<dyn Pane>>,
    /// Each pane's kind (`lists`, `day`), as the registry names it.
    kinds: HashMap<PaneId, String>,
    pub focus: PaneId,
    next_id: PaneId,
    /// When each pane last had focus, as a running count, so moving by direction can prefer the
    /// pane you came from (see `layout::neighbour`).
    focused_at: HashMap<PaneId, usize>,
    moves: usize,
}

impl View {
    pub fn from_spec(spec: &ViewSpec) -> Result<View> {
        let mut panes = HashMap::new();
        let mut kinds = HashMap::new();
        let mut next_id = 0;
        let root = spec
            .layout
            .build(&mut |name| {
                let pane = panes::create(name)
                    .ok_or_else(|| anyhow!("view '{}': unknown pane '{name}'", spec.name))?;
                panes.insert(next_id, pane);
                kinds.insert(next_id, name.to_string());
                next_id += 1;
                Ok(next_id - 1)
            })
            .with_context(|| format!("view '{}'", spec.name))?;
        tracing::debug!(view = %spec.name, layout = ?root, "built view");
        let focus = root.leaves()[0];
        Ok(View {
            name: spec.name.clone(),
            root,
            panes,
            kinds,
            focus,
            next_id,
            focused_at: HashMap::new(),
            moves: 0,
        })
    }

    pub fn single(name: &str, pane: &str) -> Result<View> {
        View::from_spec(&ViewSpec {
            name: name.into(),
            layout: LayoutSpec::pane(pane),
        })
    }

    /// The kinds of the panes on screen, in layout order.
    pub fn pane_names(&self) -> Vec<String> {
        self.root.leaves().iter().filter_map(|id| self.kinds.get(id).cloned()).collect()
    }

    pub fn split_focused(&mut self, dir: SplitDir, kind: &str) -> Result<()> {
        let pane = panes::create(kind).ok_or_else(|| anyhow!("unknown pane '{kind}'"))?;
        let id = self.next_id;
        self.next_id += 1;
        self.root.split(self.focus, dir, id);
        self.panes.insert(id, pane);
        self.kinds.insert(id, kind.to_string());
        self.set_focus(id);
        Ok(())
    }

    /// Returns false when the focused pane is the last one; the caller decides what that means.
    pub fn close_focused(&mut self) -> bool {
        let order = self.root.leaves();
        if !self.root.remove(self.focus) {
            return false;
        }
        self.panes.remove(&self.focus);
        self.kinds.remove(&self.focus);
        self.focused_at.remove(&self.focus);
        // Focus whatever now sits where the closed pane was.
        let at = order.iter().position(|id| *id == self.focus).unwrap_or(0);
        let remaining = self.root.leaves();
        self.focus = remaining[at.min(remaining.len() - 1)];
        true
    }

    pub fn cycle_focus(&mut self, delta: isize) {
        let order = self.root.leaves();
        let at = order.iter().position(|id| *id == self.focus).unwrap_or(0);
        self.set_focus(order[(at as isize + delta).rem_euclid(order.len() as isize) as usize]);
    }

    fn set_focus(&mut self, id: PaneId) {
        self.moves += 1;
        self.focused_at.insert(self.focus, self.moves);
        self.focus = id;
    }

    fn recency(&self) -> impl Fn(PaneId) -> usize + '_ {
        |id| self.focused_at.get(&id).copied().unwrap_or(0)
    }

    /// Focus the pane next to the focused one, as laid out in `area`. False at an edge, where
    /// nothing moves.
    pub fn focus_toward(&mut self, toward: Toward, area: Rect) -> bool {
        let areas = self.root.areas(area);
        match layout::neighbour(&areas, self.focus, toward, self.recency()) {
            Some(id) => {
                debug!(?toward, from = self.focus, to = id, "moved focus");
                self.set_focus(id);
                true
            }
            None => {
                debug!(?toward, focus = self.focus, "no pane that way in this view");
                false
            }
        }
    }

    /// Focus the pane at the far side, the way tmux wraps. False when there's no other pane on
    /// that line.
    pub fn focus_wrap(&mut self, toward: Toward, area: Rect) -> bool {
        let areas = self.root.areas(area);
        match layout::wrap(&areas, self.focus, toward, self.recency()) {
            Some(id) => {
                debug!(
                    ?toward,
                    from = self.focus,
                    to = id,
                    "wrapped focus to the far side"
                );
                self.set_focus(id);
                true
            }
            None => false,
        }
    }

    /// The focused pane's rows, top to bottom (see `Pane::order`).
    pub fn focused_order(&mut self, state: &crate::app::AppState) -> Vec<String> {
        self.focused().order(state)
    }

    pub fn focused(&mut self) -> &mut Box<dyn Pane> {
        self.panes
            .get_mut(&self.focus)
            .expect("focus always points at a live pane")
    }
}
