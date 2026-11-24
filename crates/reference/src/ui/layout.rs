//! A view's layout is a tree: leaves are panes, inner nodes split their area between children.
//!
//! This is the same model as tmux or vim windows. Splitting a pane replaces its leaf with a split
//! holding the old pane and the new one, and closing a pane removes its leaf and collapses any
//! split left with a single child. The tree only stores `PaneId`s; the panes live in the `View`.

use anyhow::Result;
use ratatui::layout::{Constraint, Direction, Layout, Rect};
use serde::Deserialize;

pub type PaneId = usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SplitDir {
    /// Children side by side, left to right (vim's `:vsplit`).
    Row,
    /// Children stacked, top to bottom (vim's `:split`).
    Column,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Leaf(PaneId),
    /// Each child carries its relative weight.
    Split {
        dir: SplitDir,
        children: Vec<(u16, Node)>,
    },
}

/// The config-file form of a layout. Same shape as `Node`, with pane names instead of ids.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum LayoutSpec {
    Pane {
        pane: String,
        #[serde(default = "one")]
        weight: u16,
    },
    Split {
        split: SplitDir,
        #[serde(default = "one")]
        weight: u16,
        children: Vec<LayoutSpec>,
    },
}

fn one() -> u16 {
    1
}

impl LayoutSpec {
    pub fn pane(name: &str) -> Self {
        LayoutSpec::Pane {
            pane: name.into(),
            weight: 1,
        }
    }

    fn weight(&self) -> u16 {
        match self {
            LayoutSpec::Pane { weight, .. } | LayoutSpec::Split { weight, .. } => (*weight).max(1),
        }
    }

    /// Build the tree, asking `make` to create each named pane and hand back its id.
    pub fn build(&self, make: &mut impl FnMut(&str) -> Result<PaneId>) -> Result<Node> {
        Ok(match self {
            LayoutSpec::Pane { pane, .. } => Node::Leaf(make(pane)?),
            LayoutSpec::Split {
                split, children, ..
            } => Node::Split {
                dir: *split,
                children: children
                    .iter()
                    .map(|c| Ok((c.weight(), c.build(make)?)))
                    .collect::<Result<_>>()?,
            },
        })
    }
}

impl Node {
    /// Pane ids in reading order, which is also focus-cycling order.
    pub fn leaves(&self) -> Vec<PaneId> {
        match self {
            Node::Leaf(id) => vec![*id],
            Node::Split { children, .. } => children.iter().flat_map(|(_, c)| c.leaves()).collect(),
        }
    }

    pub fn areas(&self, area: Rect) -> Vec<(PaneId, Rect)> {
        match self {
            Node::Leaf(id) => vec![(*id, area)],
            Node::Split { dir, children } => {
                let direction = match dir {
                    SplitDir::Row => Direction::Horizontal,
                    SplitDir::Column => Direction::Vertical,
                };
                let rects = Layout::default()
                    .direction(direction)
                    .constraints(children.iter().map(|(w, _)| Constraint::Fill(*w)))
                    .split(area);
                children
                    .iter()
                    .zip(rects.iter())
                    .flat_map(|((_, child), rect)| child.areas(*rect))
                    .collect()
            }
        }
    }

    /// Put `new` next to `target`. Returns false if `target` isn't in this tree.
    pub fn split(&mut self, target: PaneId, dir: SplitDir, new: PaneId) -> bool {
        match self {
            Node::Leaf(id) if *id == target => {
                *self = Node::Split {
                    dir,
                    children: vec![(1, Node::Leaf(target)), (1, Node::Leaf(new))],
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { dir: d, children } => {
                // Splitting in the parent's own direction adds a sibling instead of nesting,
                // so three side-by-side panes are one row, not a row inside a row.
                if *d == dir
                    && let Some(i) = children.iter().position(|(_, c)| *c == Node::Leaf(target))
                {
                    let weight = children[i].0;
                    children.insert(i + 1, (weight, Node::Leaf(new)));
                    return true;
                }
                children.iter_mut().any(|(_, c)| c.split(target, dir, new))
            }
        }
    }

    /// Remove `target`. The root leaf can't be removed – a view always has a pane.
    pub fn remove(&mut self, target: PaneId) -> bool {
        let Node::Split { children, .. } = self else {
            return false;
        };
        let removed = match children.iter().position(|(_, c)| *c == Node::Leaf(target)) {
            Some(i) => {
                children.remove(i);
                true
            }
            None => children.iter_mut().any(|(_, c)| c.remove(target)),
        };
        if children.len() == 1 {
            *self = children.remove(0).1;
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(id: PaneId) -> (u16, Node) {
        (1, Node::Leaf(id))
    }

    #[test]
    fn splitting_a_leaf_nests_and_same_direction_appends() {
        let mut root = Node::Leaf(0);
        assert!(root.split(0, SplitDir::Row, 1));
        assert!(root.split(1, SplitDir::Row, 2));
        assert_eq!(
            root,
            Node::Split {
                dir: SplitDir::Row,
                children: vec![leaf(0), leaf(1), leaf(2)]
            }
        );

        assert!(root.split(1, SplitDir::Column, 3));
        assert_eq!(root.leaves(), vec![0, 1, 3, 2]);
        assert!(!root.split(99, SplitDir::Row, 4));
    }

    #[test]
    fn removing_collapses_single_child_splits() {
        let mut root = Node::Leaf(0);
        root.split(0, SplitDir::Row, 1);
        root.split(1, SplitDir::Column, 2);
        assert!(root.remove(2));
        assert_eq!(
            root,
            Node::Split {
                dir: SplitDir::Row,
                children: vec![leaf(0), leaf(1)]
            }
        );
        assert!(root.remove(0));
        assert_eq!(root, Node::Leaf(1));
        assert!(!root.remove(1), "the last pane stays");
    }

    #[test]
    fn areas_cover_the_whole_rect_by_weight() {
        let root = Node::Split {
            dir: SplitDir::Row,
            children: vec![(3, Node::Leaf(0)), (1, Node::Leaf(1))],
        };
        let areas = root.areas(Rect::new(0, 0, 100, 10));
        assert_eq!(areas[0].1.width, 75);
        assert_eq!(areas[1].1, Rect::new(75, 0, 25, 10));
    }

    #[test]
    fn spec_from_toml_builds_a_tree() {
        #[derive(Deserialize)]
        struct W {
            layout: LayoutSpec,
        }
        let w: W = toml::from_str(
            r#"layout = { split = "row", children = [{ pane = "items", weight = 2 }, { pane = "detail" }] }"#,
        )
        .unwrap();
        let mut names = vec![];
        let node = w
            .layout
            .build(&mut |name| {
                names.push(name.to_string());
                Ok(names.len() - 1)
            })
            .unwrap();
        assert_eq!(names, ["items", "detail"]);
        assert_eq!(
            node,
            Node::Split {
                dir: SplitDir::Row,
                children: vec![(2, Node::Leaf(0)), leaf(1)]
            }
        );
    }
}
