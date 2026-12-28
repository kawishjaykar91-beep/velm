use std::collections::{BTreeMap, BTreeSet};

use crate::Value;

/// Describes the difference for a single register key between two materialized states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffEntry {
    Added(Value),
    Removed(Value),
    Changed { before: Value, after: Value },
}

/// Describes added and removed elements for a single OR-Set key between two states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SetDiff {
    pub added: BTreeSet<Value>,
    pub removed: BTreeSet<Value>,
}

/// Computes the per-key diff from `before` to `after`.
///
/// Keys present with equal values in both maps are omitted.
pub fn diff_states(
    before: &BTreeMap<String, Value>,
    after: &BTreeMap<String, Value>,
) -> BTreeMap<String, DiffEntry> {
    let mut diff = BTreeMap::new();

    for (key, before_val) in before {
        match after.get(key) {
            None => {
                diff.insert(key.clone(), DiffEntry::Removed(before_val.clone()));
            }
            Some(after_val) if after_val != before_val => {
                diff.insert(
                    key.clone(),
                    DiffEntry::Changed {
                        before: before_val.clone(),
                        after: after_val.clone(),
                    },
                );
            }
            Some(_) => {}
        }
    }

    for (key, after_val) in after {
        if !before.contains_key(key) {
            diff.insert(key.clone(), DiffEntry::Added(after_val.clone()));
        }
    }

    diff
}

/// Computes the per-key OR-Set diff (`added = after - before`, `removed = before - after`).
///
/// Keys where both `added` and `removed` are empty are omitted.
pub fn diff_sets(
    before: &BTreeMap<String, BTreeSet<Value>>,
    after: &BTreeMap<String, BTreeSet<Value>>,
) -> BTreeMap<String, SetDiff> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    keys.extend(before.keys().map(String::as_str));
    keys.extend(after.keys().map(String::as_str));

    let mut diff = BTreeMap::new();
    for key in keys {
        let before_set = before.get(key);
        let after_set = after.get(key);

        let added: BTreeSet<Value> = match after_set {
            Some(a) => a
                .iter()
                .filter(|v| before_set.is_none_or(|b| !b.contains(*v)))
                .cloned()
                .collect(),
            None => BTreeSet::new(),
        };
        let removed: BTreeSet<Value> = match before_set {
            Some(b) => b
                .iter()
                .filter(|v| after_set.is_none_or(|a| !a.contains(*v)))
                .cloned()
                .collect(),
            None => BTreeSet::new(),
        };

        if !added.is_empty() || !removed.is_empty() {
            diff.insert(key.to_owned(), SetDiff { added, removed });
        }
    }

    diff
}
