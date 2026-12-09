//! A one-line summary of a [`CheckTrace`], for showing an end user why a check was allowed
//! or denied without the whole tree (`docs/06-api.md` §3.2).
//!
//! It follows the same granting path as [`render`](super::render): an allowed answer names
//! the stored relationships along that path; a denied one names what removed a grant (the
//! subtracted side of an exclusion) and the relations on the path that held no matching
//! relationship. Provisional and skipped nodes say nothing about the answer and are left
//! out.

use std::collections::HashSet;
use std::fmt::Write as _;

use super::render::decisive;
use super::{CheckTrace, TraceKind, TraceNode, TraceSource};

/// At most this many items per list; the rest are counted.
const MAX_ITEMS: usize = 5;

pub(super) fn reason(trace: &CheckTrace) -> String {
    let nodes = trace.nodes();
    let mut out = String::new();
    let who = &trace.subject;
    let what = trace.permission.as_str();
    let on = &trace.resource;
    if trace.allowed {
        let mut w = Walk::new(&nodes);
        w.grants(&trace.root);
        let _ = write!(out, "{who} has {what} on {on}");
        if w.grants.is_empty() {
            if w.is_self {
                out.push_str(": the subject itself");
            }
        } else {
            let _ = write!(out, ": granted by {}", list(&w.grants));
        }
    } else {
        let mut w = Walk::new(&nodes);
        w.denials(&trace.root);
        let _ = write!(out, "{who} does not have {what} on {on}");
        let mut parts = Vec::new();
        if !w.removed.is_empty() {
            parts.push(format!("removed by {}", list(&w.removed)));
        }
        if !w.missing.is_empty() {
            parts.push(format!("no relationship found for {}", list(&w.missing)));
        }
        if parts.is_empty() {
            parts.push("no relationship grants it".to_owned());
        }
        let _ = write!(out, ": {}", parts.join("; "));
    }
    if trace.truncated {
        out.push_str(" (trace incomplete: node limit reached)");
    }
    out
}

/// `a, b, c and 2 more`.
fn list(items: &[String]) -> String {
    let shown = items.iter().take(MAX_ITEMS).cloned().collect::<Vec<_>>();
    let mut s = shown.join(", ");
    if items.len() > MAX_ITEMS {
        let _ = write!(s, " and {} more", items.len() - MAX_ITEMS);
    }
    s
}

struct Walk<'a> {
    nodes: &'a [&'a TraceNode],
    /// Node ids already visited, so references and cycles are followed once.
    seen: HashSet<u32>,
    grants: Vec<String>,
    is_self: bool,
    removed: Vec<String>,
    missing: Vec<String>,
}

impl<'a> Walk<'a> {
    fn new(nodes: &'a [&'a TraceNode]) -> Self {
        Self {
            nodes,
            seen: HashSet::new(),
            grants: Vec::new(),
            is_self: false,
            removed: Vec::new(),
            missing: Vec::new(),
        }
    }

    /// The node a memo or cycle reference stands for, else `n` itself; `None` once seen.
    fn resolve(&mut self, n: &'a TraceNode) -> Option<&'a TraceNode> {
        let target = match n.source {
            TraceSource::MemoHit { of: Some(of) } | TraceSource::CycleHit { of: Some(of) } => {
                self.nodes.get(of as usize).copied()?
            }
            TraceSource::MemoHit { of: None } | TraceSource::CycleHit { of: None } => return None,
            _ => n,
        };
        if !self.seen.insert(n.id) || (target.id != n.id && !self.seen.insert(target.id)) {
            return None;
        }
        Some(target)
    }

    fn push(list: &mut Vec<String>, item: String) {
        if !list.contains(&item) {
            list.push(item);
        }
    }

    /// The stored relationships on the path that made `n` true.
    fn grants(&mut self, n: &'a TraceNode) {
        let Some(n) = self.resolve(n) else { return };
        if n.result != Some(true) || n.provisional {
            return;
        }
        match n.kind {
            TraceKind::Direct | TraceKind::Wildcard | TraceKind::SubjectSet => {
                if let Some(t) = &n.tuple {
                    Self::push(&mut self.grants, t.clone());
                }
            }
            TraceKind::SelfMembership => self.is_self = true,
            _ => {}
        }
        for id in decisive(n) {
            if let Some(c) = n.children.iter().find(|c| c.id == id) {
                self.grants(c);
            }
        }
    }

    /// What made `n` false: grants an exclusion subtracted, and relations with no match.
    fn denials(&mut self, n: &'a TraceNode) {
        let Some(n) = self.resolve(n) else { return };
        if n.result != Some(false) || n.provisional {
            return;
        }
        match n.kind {
            TraceKind::Exclusion => {
                let evaluated: Vec<&TraceNode> = n
                    .children
                    .iter()
                    .filter(|c| c.source != TraceSource::Skipped)
                    .collect();
                match evaluated.as_slice() {
                    // The base granted and the subtracted side took it away.
                    [base, sub] if base.result == Some(true) => {
                        let (grants, is_self) = (std::mem::take(&mut self.grants), self.is_self);
                        self.is_self = false;
                        self.grants(sub);
                        for g in std::mem::replace(&mut self.grants, grants) {
                            Self::push(&mut self.removed, g);
                        }
                        if std::mem::replace(&mut self.is_self, is_self) {
                            Self::push(&mut self.removed, sub.node.clone());
                        }
                    }
                    [base, ..] => self.denials(base),
                    [] => {}
                }
                return;
            }
            // No stored relationship names the subject here; any subject sets it followed
            // are listed after it, so a membership chain reads outward.
            TraceKind::Relation => Self::push(&mut self.missing, n.node.clone()),
            TraceKind::ArrowAny | TraceKind::ArrowAll if n.children.is_empty() => {
                // The arrow's tupleset relation is what held nothing.
                Self::push(&mut self.missing, arrow_tupleset(n));
                return;
            }
            // A point query's miss is reported by its relation.
            TraceKind::Direct | TraceKind::Wildcard | TraceKind::Undefined => return,
            _ => {}
        }
        for id in decisive(n) {
            if let Some(c) = n.children.iter().find(|c| c.id == id) {
                self.denials(c);
            }
        }
    }
}

/// `document:readme#parent` for an arrow `parent->view` evaluated on `document:readme`.
fn arrow_tupleset(n: &TraceNode) -> String {
    let object = n.node.split('#').next().unwrap_or(&n.node);
    match n.expr.as_deref().and_then(|e| e.split("->").next()) {
        Some(rel) => {
            // `parent.any(view)` and `parent.all(view)` are written without an arrow.
            let rel = rel.split('.').next().unwrap_or(rel).trim();
            format!("{object}#{rel}")
        }
        None => n.node.clone(),
    }
}
