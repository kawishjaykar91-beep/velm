use std::collections::{BTreeMap, BTreeSet};

use crate::{NodeHash, Value, VelmDoc, VelmError};

/// Canonical materialized state snapshot anchored to a minimal set of DAG `heads`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkpoint {
    pub heads: Vec<NodeHash>,
    pub node_count: u32,
    pub max_lamport: u64,
    pub registers: BTreeMap<String, Value>,
    pub sets: BTreeMap<String, BTreeSet<Value>>,
}

impl Checkpoint {
    /// Validates structural and canonical-encoding invariants local to this checkpoint.
    pub fn validate_structure(&self) -> Result<(), VelmError> {
        if u16::try_from(self.heads.len()).is_err() {
            return Err(VelmError::TooManyHeads);
        }
        for pair in self.heads.windows(2) {
            if pair[0] >= pair[1] {
                return Err(VelmError::UnsortedOrDuplicateCheckpointHeads);
            }
        }

        if self.heads.is_empty()
            && (self.node_count != 0
                || self.max_lamport != 0
                || !self.registers.is_empty()
                || !self.sets.is_empty())
        {
            return Err(VelmError::CheckpointEmptyHeadsNonZero);
        }

        if u32::try_from(self.registers.len()).is_err() {
            return Err(VelmError::TooManyEntries);
        }
        for (key, value) in &self.registers {
            validate_key(key)?;
            value.validate()?;
        }

        if u32::try_from(self.sets.len()).is_err() {
            return Err(VelmError::TooManyEntries);
        }
        for (key, elements) in &self.sets {
            validate_key(key)?;
            if elements.is_empty() {
                return Err(VelmError::EmptyCheckpointSet);
            }
            if u32::try_from(elements.len()).is_err() {
                return Err(VelmError::TooManyEntries);
            }
            for element in elements {
                element.validate()?;
            }
        }

        Ok(())
    }

    /// Semantically verifies this checkpoint against `doc`.
    pub fn verify_against_doc(&self, doc: &VelmDoc) -> Result<(), VelmError> {
        self.validate_structure()?;

        if self.heads.is_empty() {
            return Ok(());
        }

        for head in &self.heads {
            if !doc.contains(head) {
                return Err(VelmError::CheckpointMissingHead(*head));
            }
        }

        let subdoc = doc.subdoc_at(&self.heads)?;
        if subdoc.heads() != self.heads {
            return Err(VelmError::CheckpointNonMinimalHeads);
        }

        let subdoc_node_count =
            u32::try_from(subdoc.len()).map_err(|_| VelmError::CheckpointMismatch("node_count"))?;
        if subdoc_node_count != self.node_count {
            return Err(VelmError::CheckpointMismatch("node_count"));
        }

        let subdoc_max_lamport = subdoc.topo_nodes().last().map_or(0, |(_, n)| n.lamport);
        if subdoc_max_lamport != self.max_lamport {
            return Err(VelmError::CheckpointMismatch("max_lamport"));
        }

        if subdoc.materialize() != self.registers {
            return Err(VelmError::CheckpointMismatch("registers"));
        }

        if subdoc.materialize_sets() != self.sets {
            return Err(VelmError::CheckpointMismatch("sets"));
        }

        Ok(())
    }
}

fn validate_key(key: &str) -> Result<(), VelmError> {
    if key.is_empty() {
        return Err(VelmError::EmptyKey);
    }
    if u16::try_from(key.len()).is_err() {
        return Err(VelmError::KeyTooLong);
    }
    Ok(())
}
