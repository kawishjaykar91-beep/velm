use std::collections::BTreeMap;

use crate::Value;

/// Describes the difference for a single register key between two materialized states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiffEntry {
    Added(Value),
    Removed(Value),
    Changed { before: Value, after: Value },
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
