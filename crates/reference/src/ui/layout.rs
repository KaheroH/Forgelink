//! A view's layout is a tree: leaves are panes, inner nodes split their area between children.
//!
//! This is the same model as tmux or vim windows. Splitting a pane replaces its leaf with a split
//! holding the old pane and the new one, and closing a pane removes its leaf and collapses any
//! split left with a single child. The tree only stores `PaneId`s; the panes live in the `View`.

use anyhow::{Result, bail};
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

/// How much of its parent's split a child takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Size {
    /// A share of whatever the fixed children leave, relative to the other weights.
    Weight(u16),
    /// Exactly this many rows (in a column) or columns (in a row), borders included.
    Fixed(u16),
}

impl Size {
    fn constraint(self) -> Constraint {
        match self {
            Size::Weight(w) => Constraint::Fill(w),
            Size::Fixed(n) => Constraint::Length(n),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Leaf(PaneId),
    Split {
        dir: SplitDir,
        children: Vec<(Size, Node)>,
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
        /// A fixed size, which wins over `weight`.
        #[serde(default)]
        size: Option<u16>,
    },
    Split {
        split: SplitDir,
        #[serde(default = "one")]
        weight: u16,
        #[serde(default)]
        size: Option<u16>,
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
            size: None,
        }
    }

    fn size(&self) -> Result<Size> {
        let (LayoutSpec::Pane { weight, size, .. } | LayoutSpec::Split { weight, size, .. }) = self;
        Ok(match size {
            // Below 3 a bordered pane has no room for content, so it would silently vanish.
            Some(n) if *n < 3 => bail!(
                "layout size {n} is too small – a pane needs at least 3 for its border and one line"
            ),
            Some(n) => Size::Fixed(*n),
            None => Size::Weight((*weight).max(1)),
        })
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
                    .map(|c| Ok((c.size()?, c.build(make)?)))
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
                    .constraints(children.iter().map(|(size, _)| size.constraint()))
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
                    children: vec![
                        (Size::Weight(1), Node::Leaf(target)),
                        (Size::Weight(1), Node::Leaf(new)),
                    ],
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
                    // A new pane beside a fixed one gets the leftover space rather than a
                    // copy of the fixed size, which is sized for that pane's content.
                    let size = match children[i].0 {
                        Size::Fixed(_) => Size::Weight(1),
                        weight => weight,
                    };
                    children.insert(i + 1, (size, Node::Leaf(new)));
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

/// A direction to move focus in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Toward {
    Left,
    Down,
    Up,
    Right,
}

/// How much of `c`'s height (moving left or right) or width (moving up or down) `r` shares.
fn shared(c: Rect, r: Rect, toward: Toward) -> u16 {
    let overlap = |a0: u16, a1: u16, b0: u16, b1: u16| a1.min(b1).saturating_sub(a0.max(b0));
    match toward {
        Toward::Left | Toward::Right => overlap(c.y, c.bottom(), r.y, r.bottom()),
        Toward::Up | Toward::Down => overlap(c.x, c.right(), r.x, r.right()),
    }
}

/// How far toward the side you arrive at when moving `toward` `r` lies: moving up you arrive at
/// the bottom, so the lowest bottom edge scores highest.
fn arrival_side(r: Rect, toward: Toward) -> i32 {
    match toward {
        Toward::Up => i32::from(r.bottom()),
        Toward::Down => -i32::from(r.y),
        Toward::Left => i32::from(r.right()),
        Toward::Right => -i32::from(r.x),
    }
}

/// The pane next to `from` in direction `toward`, as laid out in `areas`, like vim's `^w h/j/k/l`.
/// That's the nearest pane lying wholly past `from`'s edge that shares some of its height (for
/// left and right) or width (for up and down). Ties go to the pane focused most recently
/// (`recent` ranks it, higher is later), as in tmux, so going left and back right returns to
/// the same pane; then to the one sharing the most.
pub fn neighbour(
    areas: &[(PaneId, Rect)],
    from: PaneId,
    toward: Toward,
    recent: impl Fn(PaneId) -> usize,
) -> Option<PaneId> {
    let (_, c) = *areas.iter().find(|(id, _)| *id == from)?;
    areas
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, r)| {
            let gap = match toward {
                Toward::Left => c.x.checked_sub(r.right())?,
                Toward::Right => r.x.checked_sub(c.right())?,
                Toward::Up => c.y.checked_sub(r.bottom())?,
                Toward::Down => r.y.checked_sub(c.bottom())?,
            };
            let shared = shared(c, *r, toward);
            (shared > 0).then_some((
                std::cmp::Reverse(gap),
                recent(*id),
                shared,
                std::cmp::Reverse(*id),
            ))
        })
        .max()
        .map(|(_, _, _, std::cmp::Reverse(id))| id)
}

/// Where focus wraps to when there's no pane `toward` `from`, the way tmux does: the pane at the
/// far opposite side that shares some of `from`'s height (or width), ties broken like
/// `neighbour`. `None` when that's `from` itself.
pub fn wrap(
    areas: &[(PaneId, Rect)],
    from: PaneId,
    toward: Toward,
    recent: impl Fn(PaneId) -> usize,
) -> Option<PaneId> {
    let (_, c) = *areas.iter().find(|(id, _)| *id == from)?;
    let id = far_side(areas, c, toward, recent)?;
    (id != from).then_some(id)
}

fn far_side(
    areas: &[(PaneId, Rect)],
    c: Rect,
    toward: Toward,
    recent: impl Fn(PaneId) -> usize,
) -> Option<PaneId> {
    areas
        .iter()
        .filter_map(|(id, r)| {
            let shared = shared(c, *r, toward);
            let key = (
                arrival_side(*r, toward),
                recent(*id),
                shared,
                std::cmp::Reverse(*id),
            );
            (shared > 0).then_some(key)
        })
        .max()
        .map(|(_, _, _, std::cmp::Reverse(id))| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leaf(id: PaneId) -> (Size, Node) {
        (Size::Weight(1), Node::Leaf(id))
    }

    fn build(toml: &str) -> Result<(Vec<String>, Node)> {
        #[derive(Deserialize)]
        struct W {
            layout: LayoutSpec,
        }
        let w: W = toml::from_str(toml).unwrap();
        let mut names = vec![];
        let node = w.layout.build(&mut |name| {
            names.push(name.to_string());
            Ok(names.len() - 1)
        })?;
        Ok((names, node))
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
            children: vec![(Size::Weight(3), Node::Leaf(0)), leaf(1)],
        };
        let areas = root.areas(Rect::new(0, 0, 100, 10));
        assert_eq!(areas[0].1.width, 75);
        assert_eq!(areas[1].1, Rect::new(75, 0, 25, 10));
    }

    #[test]
    fn spec_from_toml_builds_a_tree() {
        let (names, node) = build(
            r#"layout = { split = "row", children = [{ pane = "items", weight = 2 }, { pane = "detail" }] }"#,
        )
        .unwrap();
        assert_eq!(names, ["items", "detail"]);
        assert_eq!(
            node,
            Node::Split {
                dir: SplitDir::Row,
                children: vec![(Size::Weight(2), Node::Leaf(0)), leaf(1)]
            }
        );
    }

    #[test]
    fn a_fixed_size_takes_exactly_that_and_weights_share_the_rest() {
        let (_, node) = build(
            r#"layout = { split = "column", children = [
                { pane = "week", size = 6, weight = 9 },
                { pane = "day", weight = 3 },
                { pane = "agenda" },
            ] }"#,
        )
        .unwrap();
        let areas = node.areas(Rect::new(0, 0, 80, 46));
        assert_eq!(areas[0].1, Rect::new(0, 0, 80, 6), "size wins over weight");
        assert_eq!(areas[1].1.height, 30);
        assert_eq!(areas[2].1, Rect::new(0, 36, 80, 10));
    }

    #[test]
    fn a_split_can_be_fixed_too() {
        let (_, node) = build(
            r#"layout = { split = "row", children = [
                { split = "column", size = 30, children = [{ pane = "a" }, { pane = "b" }] },
                { pane = "c" },
            ] }"#,
        )
        .unwrap();
        let areas = node.areas(Rect::new(0, 0, 100, 10));
        assert_eq!(areas[0].1.width, 30);
        assert_eq!(areas[1].1.width, 30);
        assert_eq!(areas[2].1, Rect::new(30, 0, 70, 10));
    }

    #[test]
    fn a_size_too_small_for_a_border_is_an_error() {
        let err = build(
            r#"layout = { split = "row", children = [{ pane = "a", size = 2 }, { pane = "b" }] }"#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("size 2 is too small"), "{err}");
        assert!(build(r#"layout = { pane = "a", size = 3 }"#).is_ok());
    }

    #[test]
    fn splitting_beside_a_fixed_pane_gives_the_new_one_a_weight() {
        let mut root = Node::Split {
            dir: SplitDir::Column,
            children: vec![(Size::Fixed(6), Node::Leaf(0)), leaf(1)],
        };
        assert!(root.split(0, SplitDir::Column, 2));
        assert_eq!(
            root,
            Node::Split {
                dir: SplitDir::Column,
                children: vec![(Size::Fixed(6), Node::Leaf(0)), leaf(2), leaf(1)]
            }
        );
        // Nesting keeps the slot fixed, so the strip's height survives a vsplit.
        assert!(root.split(0, SplitDir::Row, 3));
        let Node::Split { children, .. } = &root else {
            panic!()
        };
        assert_eq!(children[0].0, Size::Fixed(6));
    }

    /// Nothing focused before.
    fn none(_: PaneId) -> usize {
        0
    }

    /// The default Plan view: week over day on the left, agenda over backlog on the right.
    fn plan_view() -> Vec<(PaneId, Rect)> {
        vec![
            (0, Rect::new(0, 0, 60, 6)),
            (1, Rect::new(0, 6, 60, 34)),
            (2, Rect::new(60, 0, 40, 20)),
            (3, Rect::new(60, 20, 40, 20)),
        ]
    }

    #[test]
    fn focus_moves_to_the_pane_that_way() {
        let areas = plan_view();
        assert_eq!(neighbour(&areas, 0, Toward::Down, none), Some(1));
        assert_eq!(neighbour(&areas, 1, Toward::Up, none), Some(0));
        assert_eq!(neighbour(&areas, 3, Toward::Up, none), Some(2));
        assert_eq!(
            neighbour(&areas, 0, Toward::Right, none),
            Some(2),
            "the week only touches agenda"
        );
        assert_eq!(
            neighbour(&areas, 2, Toward::Left, none),
            Some(1),
            "day shares more of its height"
        );
        assert_eq!(neighbour(&areas, 3, Toward::Left, none), Some(1));
    }

    #[test]
    fn focus_stays_put_at_an_edge() {
        let areas = plan_view();
        assert_eq!(neighbour(&areas, 0, Toward::Up, none), None);
        assert_eq!(neighbour(&areas, 1, Toward::Left, none), None);
        assert_eq!(neighbour(&areas, 2, Toward::Right, none), None);
        assert_eq!(neighbour(&areas, 9, Toward::Up, none), None, "unknown pane");
    }

    #[test]
    fn the_nearest_pane_wins_over_a_further_one() {
        let areas = vec![
            (0, Rect::new(0, 0, 10, 10)),
            (1, Rect::new(10, 0, 10, 10)),
            (2, Rect::new(20, 0, 10, 10)),
        ];
        assert_eq!(neighbour(&areas, 0, Toward::Right, none), Some(1));
        assert_eq!(neighbour(&areas, 2, Toward::Left, none), Some(1));
    }

    #[test]
    fn focus_wraps_to_the_far_side_like_tmux() {
        let areas = plan_view();
        assert_eq!(
            wrap(&areas, 0, Toward::Up, none),
            Some(1),
            "week wraps to the day below it"
        );
        assert_eq!(wrap(&areas, 1, Toward::Down, none), Some(0));
        assert_eq!(wrap(&areas, 2, Toward::Up, none), Some(3));
        assert_eq!(
            wrap(&areas, 1, Toward::Left, none),
            Some(3),
            "day shares more height with backlog"
        );
        assert_eq!(
            wrap(&areas, 2, Toward::Right, none),
            Some(1),
            "day shares more of its height"
        );
    }

    #[test]
    fn a_pane_alone_on_its_line_does_not_wrap() {
        let stacked = vec![
            (0, Rect::new(0, 0, 100, 20)),
            (1, Rect::new(0, 20, 100, 20)),
        ];
        assert_eq!(wrap(&stacked, 0, Toward::Left, none), None);
        assert_eq!(wrap(&stacked, 0, Toward::Up, none), Some(1));
        assert_eq!(wrap(&stacked, 9, Toward::Up, none), None, "unknown pane");
    }

    #[test]
    fn ties_go_to_the_pane_focused_last() {
        let areas = plan_view();
        // Agenda's left: week and day both touch it. Coming from the week, go back there.
        let came_from_week = |id: PaneId| usize::from(id == 0);
        assert_eq!(neighbour(&areas, 2, Toward::Left, came_from_week), Some(0));
        assert_eq!(neighbour(&areas, 2, Toward::Left, none), Some(1));
        // Wrapping left from the day: agenda was last, so not the backlog.
        let came_from_agenda = |id: PaneId| usize::from(id == 2);
        assert_eq!(wrap(&areas, 1, Toward::Left, came_from_agenda), Some(2));
    }
}
