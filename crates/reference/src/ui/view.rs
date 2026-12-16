//! A view is a tab: a layout tree plus the panes its leaves point at, and which one has focus.

use std::collections::HashMap;

use anyhow::{Context, Result, anyhow};

use super::layout::{LayoutSpec, Node, PaneId, SplitDir};
use super::panes::{self, Pane};
use crate::config::ViewSpec;

pub struct View {
    pub name: String,
    pub root: Node,
    pub panes: HashMap<PaneId, Box<dyn Pane>>,
    pub focus: PaneId,
    next_id: PaneId,
}

impl View {
    pub fn from_spec(spec: &ViewSpec) -> Result<View> {
        let mut panes = HashMap::new();
        let mut next_id = 0;
        let root = spec
            .layout
            .build(&mut |name| {
                let pane = panes::create(name)
                    .ok_or_else(|| anyhow!("view '{}': unknown pane '{name}'", spec.name))?;
                panes.insert(next_id, pane);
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
            focus,
            next_id,
        })
    }

    pub fn single(name: &str, pane: &str) -> Result<View> {
        View::from_spec(&ViewSpec {
            name: name.into(),
            layout: LayoutSpec::pane(pane),
        })
    }

    pub fn split_focused(&mut self, dir: SplitDir, kind: &str) -> Result<()> {
        let pane = panes::create(kind).ok_or_else(|| anyhow!("unknown pane '{kind}'"))?;
        let id = self.next_id;
        self.next_id += 1;
        self.root.split(self.focus, dir, id);
        self.panes.insert(id, pane);
        self.focus = id;
        Ok(())
    }

    /// Returns false when the focused pane is the last one; the caller decides what that means.
    pub fn close_focused(&mut self) -> bool {
        let order = self.root.leaves();
        if !self.root.remove(self.focus) {
            return false;
        }
        self.panes.remove(&self.focus);
        // Focus whatever now sits where the closed pane was.
        let at = order.iter().position(|id| *id == self.focus).unwrap_or(0);
        let remaining = self.root.leaves();
        self.focus = remaining[at.min(remaining.len() - 1)];
        true
    }

    pub fn cycle_focus(&mut self, delta: isize) {
        let order = self.root.leaves();
        let at = order.iter().position(|id| *id == self.focus).unwrap_or(0);
        self.focus = order[(at as isize + delta).rem_euclid(order.len() as isize) as usize];
    }

    pub fn focused(&mut self) -> &mut Box<dyn Pane> {
        self.panes
            .get_mut(&self.focus)
            .expect("focus always points at a live pane")
    }
}
