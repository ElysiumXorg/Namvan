// Copyright © 2026-2027 Debi Kurnia (Namvan contributions)
// SPDX-License-Identifier: GPL-3.0-only
// Additional terms under GPL section 7 apply: see NOTICE.md.

//! Tab and split-pane layout stored by the daemon for the life of the process.

use crate::json::{self, Value};

pub const MAX_TABS: usize = 8;
pub const MAX_PANES: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Leaf {
        session: String,
    },
    Split {
        dir: SplitDir,
        ratio: u16,
        a: Box<Node>,
        b: Box<Node>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SplitDir {
    Row,
    Col,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tab {
    pub title: String,
    pub focus: usize,
    pub root: Node,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub active: usize,
    pub sidebar: u16,
    pub collapsed: bool,
    pub tabs: Vec<Tab>,
}

impl Layout {
    pub fn single(session: &str) -> Self {
        Self {
            active: 0,
            sidebar: 30,
            collapsed: false,
            tabs: vec![Tab {
                title: session.to_string(),
                focus: 0,
                root: Node::Leaf {
                    session: session.to_string(),
                },
            }],
        }
    }

    pub fn to_value(&self) -> Value {
        let mut v = Value::obj();
        v.set("active", json::n(self.active as i64));
        v.set("sidebar", json::n(self.sidebar as i64));
        v.set("collapsed", json::b(self.collapsed));
        v.set(
            "tabs",
            Value::Array(self.tabs.iter().map(tab_value).collect()),
        );
        v
    }

    pub fn from_value(value: &Value) -> Option<Self> {
        let tabs = value.get("tabs")?.as_array()?;
        let mut out = Vec::new();
        for tab in tabs.iter().take(MAX_TABS) {
            out.push(tab_from(tab)?);
        }
        if out.is_empty() {
            return None;
        }
        let active = value
            .get("active")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0) as usize;
        Some(Self {
            active: active.min(out.len() - 1),
            sidebar: value
                .get("sidebar")
                .and_then(Value::as_i64)
                .unwrap_or(30)
                .clamp(18, 42) as u16,
            collapsed: value
                .get("collapsed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            tabs: out,
        })
    }
}

impl Node {
    pub fn leaves(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.collect(&mut out);
        out
    }

    fn collect(&self, out: &mut Vec<String>) {
        match self {
            Node::Leaf { session } => out.push(session.clone()),
            Node::Split { a, b, .. } => {
                a.collect(out);
                b.collect(out);
            }
        }
    }

    pub fn rename(&mut self, old: &str, new: &str) {
        match self {
            Node::Leaf { session } if session == old => *session = new.to_string(),
            Node::Leaf { .. } => {}
            Node::Split { a, b, .. } => {
                a.rename(old, new);
                b.rename(old, new);
            }
        }
    }

    pub fn prune(&mut self, gone: &str) -> bool {
        match self {
            Node::Leaf { session } => session != gone,
            Node::Split { a, b, .. } => {
                let keep_a = a.prune(gone);
                let keep_b = b.prune(gone);
                match (keep_a, keep_b) {
                    (true, true) => true,
                    (true, false) => {
                        *self = (**a).clone();
                        true
                    }
                    (false, true) => {
                        *self = (**b).clone();
                        true
                    }
                    (false, false) => false,
                }
            }
        }
    }
}

fn tab_value(tab: &Tab) -> Value {
    let mut v = Value::obj();
    v.set("title", json::s(&tab.title));
    v.set("focus", json::n(tab.focus as i64));
    v.set("root", node_value(&tab.root));
    v
}

fn node_value(node: &Node) -> Value {
    let mut v = Value::obj();
    match node {
        Node::Leaf { session } => {
            v.set("kind", json::s("leaf"));
            v.set("session", json::s(session));
        }
        Node::Split { dir, ratio, a, b } => {
            v.set("kind", json::s("split"));
            v.set(
                "dir",
                json::s(match dir {
                    SplitDir::Row => "row",
                    SplitDir::Col => "col",
                }),
            );
            v.set("ratio", json::n(*ratio as i64));
            v.set("a", node_value(a));
            v.set("b", node_value(b));
        }
    }
    v
}

fn tab_from(value: &Value) -> Option<Tab> {
    let root = node_from(value.get("root")?)?;
    let leaves = root.leaves();
    if leaves.is_empty() || leaves.len() > MAX_PANES {
        return None;
    }
    let focus = value
        .get("focus")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0) as usize;
    Some(Tab {
        title: value
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("tab")
            .to_string(),
        focus: focus.min(leaves.len() - 1),
        root,
    })
}

fn node_from(value: &Value) -> Option<Node> {
    match value.get("kind").and_then(Value::as_str)? {
        "leaf" => Some(Node::Leaf {
            session: value.get("session")?.as_str()?.to_string(),
        }),
        "split" => {
            let dir = match value.get("dir").and_then(Value::as_str).unwrap_or("row") {
                "col" => SplitDir::Col,
                _ => SplitDir::Row,
            };
            let ratio = value
                .get("ratio")
                .and_then(Value::as_i64)
                .unwrap_or(50)
                .clamp(20, 80) as u16;
            Some(Node::Split {
                dir,
                ratio,
                a: Box::new(node_from(value.get("a")?)?),
                b: Box::new(node_from(value.get("b")?)?),
            })
        }
        _ => None,
    }
}

pub fn rename_layout(layout: &mut Value, old: &str, new: &str) {
    if let Some(mut parsed) = Layout::from_value(layout) {
        for tab in &mut parsed.tabs {
            tab.root.rename(old, new);
            if tab.title == old {
                tab.title = new.to_string();
            }
        }
        *layout = parsed.to_value();
    }
}

/// Persist only panes belonging to restorable sessions. A tab title can still
/// name a private pane after that pane has been moved or closed.
pub fn saved_layout(layout: &Value, keep: impl Fn(&str) -> bool) -> Value {
    let Some(mut saved) = Layout::from_value(layout) else {
        return Value::Null;
    };
    let active = saved.active;
    let mut index = 0;
    let mut removed_before_active = 0;
    saved.tabs.retain_mut(|tab| {
        let before_active = index < active;
        index += 1;
        let leaves = tab.root.leaves();
        let focused = leaves.get(tab.focus);
        for name in leaves.iter().filter(|name| !keep(name)) {
            if !tab.root.prune(name) {
                removed_before_active += usize::from(before_active);
                return false;
            }
        }
        let remaining = tab.root.leaves();
        tab.focus = remaining
            .iter()
            .position(|name| Some(name) == focused)
            .unwrap_or(0);
        if !keep(&tab.title) {
            tab.title = remaining[tab.focus].clone();
        }
        true
    });
    if saved.tabs.is_empty() {
        return Value::Null;
    }
    saved.active = (active - removed_before_active).min(saved.tabs.len() - 1);
    saved.to_value()
}

pub fn prune_layout(layout: &mut Value, gone: &str) {
    let Some(mut parsed) = Layout::from_value(layout) else {
        return;
    };
    parsed.tabs.retain_mut(|tab| {
        if !tab.root.prune(gone) {
            return false;
        }
        let n = tab.root.leaves().len();
        if tab.focus >= n {
            tab.focus = n.saturating_sub(1);
        }
        true
    });
    if parsed.tabs.is_empty() {
        *layout = Value::Null;
        return;
    }
    if parsed.active >= parsed.tabs.len() {
        parsed.active = parsed.tabs.len() - 1;
    }
    *layout = parsed.to_value();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_leaf_and_title_stay_out_of_saved_layout() {
        let mut layout = Layout::single("private-name");
        layout.tabs[0].root = Node::Split {
            dir: SplitDir::Row,
            ratio: 50,
            a: Box::new(Node::Leaf {
                session: "private-name".into(),
            }),
            b: Box::new(Node::Leaf {
                session: "visible".into(),
            }),
        };
        let saved = saved_layout(&layout.to_value(), |name| name == "visible");
        assert_eq!(saved, Layout::single("visible").to_value());
        assert!(saved_layout(&layout.to_value(), |_| false).is_null());
    }

    #[test]
    fn removing_a_private_tab_keeps_the_selected_public_tab() {
        let mut layout = Layout::single("private");
        layout.tabs.extend(Layout::single("chosen").tabs);
        layout.tabs.extend(Layout::single("other").tabs);
        layout.active = 1;
        let saved = saved_layout(&layout.to_value(), |name| name != "private");
        let saved = Layout::from_value(&saved).unwrap();
        assert_eq!(saved.tabs[saved.active].title, "chosen");
    }

    #[test]
    fn split_round_trip_and_prune() {
        let mut layout = Layout::single("review");
        layout.tabs[0].root = Node::Split {
            dir: SplitDir::Row,
            ratio: 55,
            a: Box::new(Node::Leaf {
                session: "review".into(),
            }),
            b: Box::new(Node::Leaf {
                session: "dev".into(),
            }),
        };
        let value = layout.to_value();
        let parsed = Layout::from_value(&value).unwrap();
        assert_eq!(parsed.tabs[0].root.leaves(), vec!["review", "dev"]);
        let mut pruned = value;
        prune_layout(&mut pruned, "dev");
        let parsed = Layout::from_value(&pruned).unwrap();
        assert_eq!(parsed.tabs[0].root.leaves(), vec!["review"]);
    }
}
