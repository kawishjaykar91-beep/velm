use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ActorId, ChangeNode, Checkpoint, DEFAULT_MAX_CHUNK_BYTES, DiffEntry, LamportClock, NodeHash,
    Op, SetDiff, Value, VelmError, decode_and_verify_with_limit, diff_sets, diff_states,
    encode_velm_file, encode_velm_file_with_checkpoints,
};

/// In-memory Merkle DAG document container with deterministic LWW-Register state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VelmDoc {
    nodes: BTreeMap<NodeHash, ChangeNode>,
}

impl VelmDoc {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn get(&self, id: &NodeHash) -> Option<&ChangeNode> {
        self.nodes.get(id)
    }

    pub fn contains(&self, id: &NodeHash) -> bool {
        self.nodes.contains_key(id)
    }

    /// Validates and inserts a `ChangeNode` into the DAG.
    ///
    /// Returns `Ok(id)` idempotently if the exact node hash is already present.
    pub fn insert_node(&mut self, node: ChangeNode) -> Result<NodeHash, VelmError> {
        let id = node.node_id()?;
        if self.nodes.contains_key(&id) {
            return Ok(id);
        }

        for parent in &node.parents {
            let parent_node = self
                .nodes
                .get(parent)
                .ok_or(VelmError::MissingParent(*parent))?;
            if node.lamport <= parent_node.lamport {
                return Err(VelmError::LamportOrderViolation {
                    node_lamport: node.lamport,
                    parent_lamport: parent_node.lamport,
                });
            }
        }

        self.nodes.insert(id, node);
        Ok(id)
    }

    /// Returns all head node IDs (nodes not referenced as a parent), sorted ascending.
    pub fn heads(&self) -> Vec<NodeHash> {
        let mut referenced = BTreeSet::new();
        for node in self.nodes.values() {
            for parent in &node.parents {
                referenced.insert(*parent);
            }
        }

        self.nodes
            .keys()
            .filter(|id| !referenced.contains(*id))
            .copied()
            .collect()
    }

    /// Returns all genesis node IDs (`parents.is_empty()`), sorted ascending.
    pub fn roots(&self) -> Vec<NodeHash> {
        self.nodes
            .iter()
            .filter(|(_, node)| node.parents.is_empty())
            .map(|(id, _)| *id)
            .collect()
    }

    /// Returns all nodes in deterministic topological order `(lamport, node_id)` ascending.
    pub fn topo_nodes(&self) -> Vec<(NodeHash, &ChangeNode)> {
        let mut ordered: Vec<(NodeHash, &ChangeNode)> =
            self.nodes.iter().map(|(id, node)| (*id, node)).collect();
        ordered.sort_by_key(|(id, node)| (node.lamport, *id));
        ordered
    }

    /// Creates and inserts a new node referencing the current `heads()` as parents.
    pub fn commit_ops(&mut self, actor_id: ActorId, ops: Vec<Op>) -> Result<NodeHash, VelmError> {
        let parents = self.heads();
        let parent_lamports: Vec<u64> = parents
            .iter()
            .filter_map(|id| self.nodes.get(id).map(|node| node.lamport))
            .collect();
        let lamport = LamportClock::new(0).next_after_parents(&parent_lamports)?;

        let node = ChangeNode {
            actor_id,
            lamport,
            parents,
            ops,
        };
        self.insert_node(node)
    }

    /// Computes the validated set union of two `VelmDoc` DAGs.
    pub fn merge(&self, other: &Self) -> Result<Self, VelmError> {
        let mut combined: BTreeMap<NodeHash, ChangeNode> = self.nodes.clone();
        for (id, node) in &other.nodes {
            combined.entry(*id).or_insert_with(|| node.clone());
        }

        let mut ordered: Vec<(NodeHash, ChangeNode)> = combined.into_iter().collect();
        ordered.sort_by_key(|(id, node)| (node.lamport, *id));

        let mut merged = Self::new();
        for (_, node) in ordered {
            merged.insert_node(node)?;
        }
        Ok(merged)
    }

    /// Evaluates LWW-Register state across the DAG using `(lamport, actor_id, node_id, op_index)`.
    ///
    /// Deleted keys whose winning operation is a `DeleteRegister` tombstone are omitted.
    pub fn materialize(&self) -> BTreeMap<String, Value> {
        type OrderKey = (u64, ActorId, NodeHash, u32);
        let mut winners: BTreeMap<&str, (OrderKey, Option<&Value>)> = BTreeMap::new();

        for (node_id, node) in &self.nodes {
            for (idx, op) in node.ops.iter().enumerate() {
                let op_index = u32::try_from(idx).expect("validated node has <= u32::MAX ops");
                let order: OrderKey = (node.lamport, node.actor_id, *node_id, op_index);
                let candidate = match op {
                    Op::SetRegister { value, .. } => Some(value),
                    Op::DeleteRegister { .. } => None,
                    Op::OrSetAdd { .. } | Op::OrSetRemove { .. } => continue,
                };
                let key = op.key();

                match winners.get_mut(key) {
                    Some((best_order, best_value)) if order > *best_order => {
                        *best_order = order;
                        *best_value = candidate;
                    }
                    None => {
                        winners.insert(key, (order, candidate));
                    }
                    Some(_) => {}
                }
            }
        }

        winners
            .into_iter()
            .filter_map(|(key, (_, value))| value.map(|v| (key.to_owned(), v.clone())))
            .collect()
    }

    /// Evaluates Causal Add-Wins Observed-Remove Set (OR-Set) state across the DAG.
    ///
    /// Uses dense topological indexing and a single reusable epoch array (`O(N)` memory)
    /// instead of caching full ancestor sets per node. Register and OR-Set namespaces are
    /// independent, and keys with no surviving elements are omitted from the returned map.
    pub fn materialize_sets(&self) -> BTreeMap<String, BTreeSet<Value>> {
        let topo = self.topo_nodes();
        if topo.is_empty() {
            return BTreeMap::new();
        }

        let n = topo.len();
        let mut index_by_id: BTreeMap<NodeHash, usize> = BTreeMap::new();
        let mut lamports: Vec<u64> = Vec::with_capacity(n);
        for (idx, (id, node)) in topo.iter().enumerate() {
            index_by_id.insert(*id, idx);
            lamports.push(node.lamport);
        }

        let mut parent_indices: Vec<Vec<usize>> = Vec::with_capacity(n);
        let mut adds: BTreeMap<(&str, &Value), Vec<(usize, usize)>> = BTreeMap::new();
        let mut removes: BTreeMap<(&str, &Value), BTreeMap<usize, usize>> = BTreeMap::new();

        for (node_idx, (_, node)) in topo.iter().enumerate() {
            let parents: Vec<usize> = node
                .parents
                .iter()
                .filter_map(|p| index_by_id.get(p).copied())
                .collect();
            parent_indices.push(parents);

            for (op_idx, op) in node.ops.iter().enumerate() {
                match op {
                    Op::OrSetAdd { key, element } => {
                        adds.entry((key.as_str(), element))
                            .or_default()
                            .push((node_idx, op_idx));
                    }
                    Op::OrSetRemove { key, element } => {
                        let by_node = removes.entry((key.as_str(), element)).or_default();
                        by_node
                            .entry(node_idx)
                            .and_modify(|max_idx| *max_idx = (*max_idx).max(op_idx))
                            .or_insert(op_idx);
                    }
                    Op::SetRegister { .. } | Op::DeleteRegister { .. } => {}
                }
            }
        }

        let mut seen_epoch = vec![0u64; n];
        let mut epoch = 0u64;
        let mut stack: Vec<usize> = Vec::new();
        let mut result: BTreeMap<String, BTreeSet<Value>> = BTreeMap::new();

        for ((key, element), add_tags) in adds {
            let Some(rem_by_node) = removes.get(&(key, element)) else {
                result
                    .entry(key.to_owned())
                    .or_default()
                    .insert(element.clone());
                continue;
            };

            let mut candidate_add_nodes: Vec<usize> = Vec::new();
            for (add_node, add_idx) in add_tags {
                let canceled_intra_node = rem_by_node
                    .get(&add_node)
                    .is_some_and(|&max_rem_idx| add_idx < max_rem_idx);
                if !canceled_intra_node {
                    candidate_add_nodes.push(add_node);
                }
            }
            if candidate_add_nodes.is_empty() {
                continue;
            }

            let max_rem_lamport = rem_by_node
                .keys()
                .map(|&rem_node| lamports[rem_node])
                .max()
                .unwrap_or(0);
            if candidate_add_nodes
                .iter()
                .any(|&add_node| lamports[add_node] >= max_rem_lamport)
            {
                result
                    .entry(key.to_owned())
                    .or_default()
                    .insert(element.clone());
                continue;
            }

            let min_add_lamport = candidate_add_nodes
                .iter()
                .map(|&add_node| lamports[add_node])
                .min()
                .unwrap_or(0);

            if epoch == u64::MAX {
                seen_epoch.fill(0);
                epoch = 1;
            } else {
                epoch += 1;
            }

            stack.clear();
            for &rem_node in rem_by_node.keys() {
                if lamports[rem_node] <= min_add_lamport {
                    continue;
                }
                for &p in &parent_indices[rem_node] {
                    if lamports[p] >= min_add_lamport && seen_epoch[p] != epoch {
                        seen_epoch[p] = epoch;
                        stack.push(p);
                    }
                }
            }

            while let Some(cur) = stack.pop() {
                for &p in &parent_indices[cur] {
                    if lamports[p] >= min_add_lamport && seen_epoch[p] != epoch {
                        seen_epoch[p] = epoch;
                        stack.push(p);
                    }
                }
            }

            if candidate_add_nodes
                .iter()
                .any(|&add_node| seen_epoch[add_node] != epoch)
            {
                result
                    .entry(key.to_owned())
                    .or_default()
                    .insert(element.clone());
            }
        }

        result
    }

    /// Serializes the document in deterministic topological order as a `.velm` byte stream.
    pub fn to_bytes(&self) -> Result<Vec<u8>, VelmError> {
        let ordered: Vec<ChangeNode> = self
            .topo_nodes()
            .into_iter()
            .map(|(_, node)| node.clone())
            .collect();
        encode_velm_file(&ordered)
    }

    /// Decodes and validates a `.velm` byte stream into a `VelmDoc`, accepting chunks in any order.
    ///
    /// Deduplicates `CHANGE_NODE` chunks while streaming, checks parent existence and strict
    /// Lamport order across the full unique set before inserting, and verifies all embedded
    /// `CHECKPOINT` chunks against the reconstructed DAG.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VelmError> {
        let (doc, _report, _checkpoints) =
            decode_and_verify_with_limit(bytes, DEFAULT_MAX_CHUNK_BYTES)?;
        Ok(doc)
    }

    /// Builds a canonical `Checkpoint` snapshot covering this document's current `heads()`.
    pub fn checkpoint(&self) -> Result<Checkpoint, VelmError> {
        let heads = self.heads();
        let node_count = u32::try_from(self.len()).map_err(|_| VelmError::TooManyEntries)?;
        let max_lamport = self.nodes.values().map(|n| n.lamport).max().unwrap_or(0);
        let registers = self.materialize();
        let sets = self.materialize_sets();

        let cp = Checkpoint {
            heads,
            node_count,
            max_lamport,
            registers,
            sets,
        };
        cp.validate_structure()?;
        Ok(cp)
    }

    /// Builds a canonical `Checkpoint` snapshot covering the sub-document at `targets`.
    pub fn checkpoint_at(&self, targets: &[NodeHash]) -> Result<Checkpoint, VelmError> {
        self.subdoc_at(targets)?.checkpoint()
    }

    /// Serializes the document in deterministic topological order with a fresh `CHECKPOINT` chunk.
    pub fn to_bytes_with_checkpoint(&self) -> Result<Vec<u8>, VelmError> {
        let ordered: Vec<ChangeNode> = self
            .topo_nodes()
            .into_iter()
            .map(|(_, node)| node.clone())
            .collect();
        let cp = self.checkpoint()?;
        encode_velm_file_with_checkpoints(&ordered, &[cp])
    }

    /// Returns the transitive ancestor closure (including `targets`) of all target nodes.
    ///
    /// Uses an explicit stack to avoid recursion overflow on deep DAGs.
    pub fn ancestors(&self, targets: &[NodeHash]) -> Result<BTreeSet<NodeHash>, VelmError> {
        let mut visited = BTreeSet::new();
        let mut stack = Vec::new();

        for target in targets {
            if !self.nodes.contains_key(target) {
                return Err(VelmError::NodeNotFound(*target));
            }
            if visited.insert(*target) {
                stack.push(*target);
            }
        }

        while let Some(id) = stack.pop() {
            if let Some(node) = self.nodes.get(&id) {
                for parent in &node.parents {
                    if visited.insert(*parent) {
                        stack.push(*parent);
                    }
                }
            }
        }

        Ok(visited)
    }

    /// Returns a validated sub-document containing only nodes in `self.ancestors(targets)?`.
    pub fn subdoc_at(&self, targets: &[NodeHash]) -> Result<Self, VelmError> {
        let ids = self.ancestors(targets)?;
        let nodes = ids
            .into_iter()
            .filter_map(|id| self.nodes.get(&id).map(|node| (id, node.clone())))
            .collect();
        Ok(Self { nodes })
    }

    /// Materializes the exact LWW-Register state visible at `target`.
    pub fn materialize_at(&self, target: NodeHash) -> Result<BTreeMap<String, Value>, VelmError> {
        Ok(self.subdoc_at(&[target])?.materialize())
    }

    /// Computes the state diff between `from` and `to` within this DAG.
    pub fn diff_nodes(
        &self,
        from: NodeHash,
        to: NodeHash,
    ) -> Result<BTreeMap<String, DiffEntry>, VelmError> {
        Ok(diff_states(
            &self.materialize_at(from)?,
            &self.materialize_at(to)?,
        ))
    }

    /// Computes the materialized state diff from `self` to `other`.
    pub fn diff_with(&self, other: &Self) -> BTreeMap<String, DiffEntry> {
        diff_states(&self.materialize(), &other.materialize())
    }

    /// Materializes Causal OR-Set state visible at `target`.
    pub fn materialize_sets_at(
        &self,
        target: NodeHash,
    ) -> Result<BTreeMap<String, BTreeSet<Value>>, VelmError> {
        Ok(self.subdoc_at(&[target])?.materialize_sets())
    }

    /// Computes the OR-Set diff between `from` and `to` within this DAG.
    pub fn diff_sets_nodes(
        &self,
        from: NodeHash,
        to: NodeHash,
    ) -> Result<BTreeMap<String, SetDiff>, VelmError> {
        Ok(diff_sets(
            &self.materialize_sets_at(from)?,
            &self.materialize_sets_at(to)?,
        ))
    }

    /// Computes the materialized OR-Set diff from `self` to `other`.
    pub fn diff_sets_with(&self, other: &Self) -> BTreeMap<String, SetDiff> {
        diff_sets(&self.materialize_sets(), &other.materialize_sets())
    }

    /// Resolves a case-insensitive hex prefix (1..=64 ASCII hex chars) to a unique `NodeHash`.
    pub fn resolve_prefix(&self, hex_prefix: &str) -> Result<NodeHash, VelmError> {
        let trimmed = hex_prefix.trim();
        if trimmed.is_empty()
            || trimmed.len() > 64
            || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(VelmError::InvalidNodePrefix(trimmed.to_owned()));
        }

        let needle = trimmed.to_ascii_lowercase();
        let mut matched: Option<NodeHash> = None;

        for id in self.nodes.keys() {
            if id.to_string().starts_with(&needle) {
                if matched.is_some() {
                    return Err(VelmError::AmbiguousNodePrefix(needle));
                }
                matched = Some(*id);
            }
        }

        matched.ok_or(VelmError::NodePrefixNotFound(needle))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encode_velm_file;

    fn actor(byte: u8) -> ActorId {
        ActorId::new([byte; 16])
    }

    fn set_op(key: &str, value: Value) -> Op {
        Op::SetRegister {
            key: key.to_owned(),
            value,
        }
    }

    fn del_op(key: &str) -> Op {
        Op::DeleteRegister {
            key: key.to_owned(),
        }
    }

    struct XorShift64 {
        state: u64,
    }

    impl XorShift64 {
        const fn new(seed: u64) -> Self {
            Self { state: seed }
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.state;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.state = x;
            x
        }

        fn next_usize(&mut self, bound: usize) -> usize {
            (self.next_u64() as usize) % bound
        }
    }

    #[test]
    fn linear_chain_metadata_and_byte_round_trip() {
        let mut doc = VelmDoc::new();
        assert!(doc.is_empty());
        assert_eq!(doc.len(), 0);
        assert_eq!(doc.roots(), vec![]);
        assert_eq!(doc.heads(), vec![]);

        let a = actor(0x01);
        let h1 = doc
            .commit_ops(a, vec![set_op("title", Value::Utf8String("v1".to_owned()))])
            .unwrap();
        let h2 = doc
            .commit_ops(a, vec![set_op("count", Value::I64(1))])
            .unwrap();
        let h3 = doc
            .commit_ops(a, vec![set_op("count", Value::I64(2))])
            .unwrap();

        assert_eq!(doc.len(), 3);
        assert!(!doc.is_empty());
        assert!(doc.contains(&h2));
        assert_eq!(doc.get(&h1).unwrap().lamport, 1);
        assert_eq!(doc.get(&h2).unwrap().lamport, 2);
        assert_eq!(doc.get(&h3).unwrap().lamport, 3);
        assert_eq!(doc.roots(), vec![h1]);
        assert_eq!(doc.heads(), vec![h3]);

        let topo_ids: Vec<NodeHash> = doc.topo_nodes().into_iter().map(|(id, _)| id).collect();
        assert_eq!(topo_ids, vec![h1, h2, h3]);

        let bytes = doc.to_bytes().unwrap();
        let decoded = VelmDoc::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, doc);
        assert_eq!(decoded.to_bytes().unwrap(), bytes);

        // Out-of-order chunk stream must still decode cleanly into the identical DAG.
        let reversed_nodes = vec![
            doc.get(&h3).unwrap().clone(),
            doc.get(&h1).unwrap().clone(),
            doc.get(&h2).unwrap().clone(),
        ];
        let reversed_bytes = encode_velm_file(&reversed_nodes).unwrap();
        assert_eq!(VelmDoc::from_bytes(&reversed_bytes).unwrap(), doc);
    }

    #[test]
    fn fork_offline_merge_and_two_parent_commit() {
        let mut base = VelmDoc::new();
        let g = base
            .commit_ops(
                actor(0x01),
                vec![set_op("shared", Value::Utf8String("init".to_owned()))],
            )
            .unwrap();

        let mut replica_a = base.clone();
        let mut replica_b = base;

        let ha = replica_a
            .commit_ops(actor(0x0A), vec![set_op("a_key", Value::I64(10))])
            .unwrap();
        let hb = replica_b
            .commit_ops(actor(0x0B), vec![set_op("b_key", Value::I64(20))])
            .unwrap();

        let mut merged = replica_a.merge(&replica_b).unwrap();
        assert_eq!(merged.len(), 3);
        assert_eq!(merged.roots(), vec![g]);
        let mut expected_heads = vec![ha, hb];
        expected_heads.sort();
        assert_eq!(merged.heads(), expected_heads);

        let state = merged.materialize();
        assert_eq!(
            state.get("shared"),
            Some(&Value::Utf8String("init".to_owned()))
        );
        assert_eq!(state.get("a_key"), Some(&Value::I64(10)));
        assert_eq!(state.get("b_key"), Some(&Value::I64(20)));

        let hm = merged.commit_ops(actor(0x0A), vec![]).unwrap();
        assert_eq!(merged.heads(), vec![hm]);
        assert_eq!(merged.get(&hm).unwrap().parents, expected_heads);
        assert_eq!(merged.get(&hm).unwrap().lamport, 3);
    }

    #[test]
    fn lww_tie_breaking_follows_exact_spec_tuple() {
        // 1. Higher lamport wins (even with lower actor_id).
        let mut d1 = VelmDoc::new();
        d1.insert_node(ChangeNode {
            actor_id: actor(0xFF),
            lamport: 1,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(1))],
        })
        .unwrap();
        d1.insert_node(ChangeNode {
            actor_id: actor(0x01),
            lamport: 2,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(2))],
        })
        .unwrap();
        assert_eq!(d1.materialize().get("k"), Some(&Value::I64(2)));

        // 2. Same lamport: higher actor_id wins.
        let mut d2 = VelmDoc::new();
        d2.insert_node(ChangeNode {
            actor_id: actor(0x10),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(10))],
        })
        .unwrap();
        d2.insert_node(ChangeNode {
            actor_id: actor(0x20),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(20))],
        })
        .unwrap();
        assert_eq!(d2.materialize().get("k"), Some(&Value::I64(20)));

        // 3. Same lamport and actor_id: higher node_id wins.
        let n_low = ChangeNode {
            actor_id: actor(0x10),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(100))],
        };
        let n_high = ChangeNode {
            actor_id: actor(0x10),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("k", Value::I64(200))],
        };
        let id_low = n_low.node_id().unwrap();
        let id_high = n_high.node_id().unwrap();
        assert_ne!(id_low, id_high);
        let expected_winner = if id_high > id_low {
            Value::I64(200)
        } else {
            Value::I64(100)
        };

        let mut d3 = VelmDoc::new();
        d3.insert_node(n_low).unwrap();
        d3.insert_node(n_high).unwrap();
        assert_eq!(d3.materialize().get("k"), Some(&expected_winner));

        // 4. Same node: higher op_index wins (overwrite and set-then-delete).
        let mut d4 = VelmDoc::new();
        d4.commit_ops(
            actor(0x01),
            vec![
                set_op("overwrite", Value::I64(1)),
                set_op("overwrite", Value::I64(2)),
                set_op("ephemeral", Value::Bool(true)),
                del_op("ephemeral"),
            ],
        )
        .unwrap();
        let state = d4.materialize();
        assert_eq!(state.get("overwrite"), Some(&Value::I64(2)));
        assert!(!state.contains_key("ephemeral"));
    }

    #[test]
    fn tombstones_prevent_resurrection_and_resolve_concurrently() {
        let mut base = VelmDoc::new();
        base.commit_ops(actor(0x01), vec![set_op("item", Value::I64(1))])
            .unwrap();

        let mut deleted = base.clone();
        deleted
            .commit_ops(actor(0x01), vec![del_op("item")])
            .unwrap();
        assert!(!deleted.materialize().contains_key("item"));

        // Merging older write back with newer delete must keep key deleted.
        let merged = base.merge(&deleted).unwrap();
        assert!(!merged.materialize().contains_key("item"));

        // Newer write after delete resurrects the key.
        let mut resurrected = deleted.clone();
        resurrected
            .commit_ops(actor(0x01), vec![set_op("item", Value::I64(99))])
            .unwrap();
        assert_eq!(resurrected.materialize().get("item"), Some(&Value::I64(99)));

        // Concurrent set vs delete at same lamport: higher actor_id wins.
        let mut branch_set = base.clone();
        let mut branch_del = base;
        branch_set
            .commit_ops(actor(0x02), vec![set_op("item", Value::I64(2))])
            .unwrap();
        branch_del
            .commit_ops(actor(0x03), vec![del_op("item")])
            .unwrap();
        assert!(
            !branch_set
                .merge(&branch_del)
                .unwrap()
                .materialize()
                .contains_key("item")
        );
    }

    #[test]
    fn validation_rejects_missing_parents_and_lamport_violations_and_dedups() {
        let mut doc = VelmDoc::new();
        let missing = NodeHash::new([0xEE; 32]);
        let orphan = ChangeNode {
            actor_id: actor(0x01),
            lamport: 2,
            parents: vec![missing],
            ops: vec![],
        };
        assert_eq!(
            doc.insert_node(orphan),
            Err(VelmError::MissingParent(missing))
        );

        let root = ChangeNode {
            actor_id: actor(0x01),
            lamport: 5,
            parents: vec![],
            ops: vec![set_op("x", Value::I64(1))],
        };
        let root_id = doc.insert_node(root.clone()).unwrap();
        // Idempotent duplicate insert.
        assert_eq!(doc.insert_node(root), Ok(root_id));
        assert_eq!(doc.len(), 1);

        let equal_lamport = ChangeNode {
            actor_id: actor(0x02),
            lamport: 5,
            parents: vec![root_id],
            ops: vec![],
        };
        assert_eq!(
            doc.insert_node(equal_lamport),
            Err(VelmError::LamportOrderViolation {
                node_lamport: 5,
                parent_lamport: 5,
            })
        );

        let lower_lamport = ChangeNode {
            actor_id: actor(0x02),
            lamport: 4,
            parents: vec![root_id],
            ops: vec![],
        };
        assert_eq!(
            doc.insert_node(lower_lamport),
            Err(VelmError::LamportOrderViolation {
                node_lamport: 4,
                parent_lamport: 5,
            })
        );
    }

    #[test]
    fn randomized_property_tests_verify_commutativity_associativity_and_idempotency() {
        let mut rng = XorShift64::new(0x5645_4C4D_2026_0101);
        let keys = ["alpha", "beta", "gamma", "delta"];
        let actors = [actor(0x01), actor(0x02), actor(0x03)];

        for trial in 0..64u64 {
            let mut base = VelmDoc::new();
            let genesis_actor = actors[rng.next_usize(actors.len())];
            base.commit_ops(
                genesis_actor,
                vec![set_op("alpha", Value::I64(trial as i64))],
            )
            .unwrap();

            let mut replicas = [base.clone(), base.clone(), base];
            let steps = 4 + rng.next_usize(10);

            for _ in 0..steps {
                let r = rng.next_usize(3);
                let act = actors[rng.next_usize(actors.len())];
                let op_count = rng.next_usize(4);
                let mut ops = Vec::with_capacity(op_count);
                for _ in 0..op_count {
                    let key = keys[rng.next_usize(keys.len())];
                    match rng.next_usize(5) {
                        0 => ops.push(del_op(key)),
                        1 => ops.push(set_op(key, Value::Null)),
                        2 => ops.push(set_op(key, Value::Bool(rng.next_u64() & 1 == 1))),
                        3 => ops.push(set_op(key, Value::I64((rng.next_u64() % 1000) as i64))),
                        _ => ops.push(set_op(
                            key,
                            Value::Utf8String(format!("v{}", rng.next_u64() % 100)),
                        )),
                    }
                }
                replicas[r].commit_ops(act, ops).unwrap();

                // Occasionally sync one replica into another to build multi-parent merge graphs.
                if rng.next_usize(4) == 0 {
                    let src = rng.next_usize(3);
                    let dst = rng.next_usize(3);
                    if src != dst {
                        let merged = replicas[dst].merge(&replicas[src]).unwrap();
                        replicas[dst] = merged;
                    }
                }
            }

            let [a, b, c] = &replicas;

            // Commutativity (DAG, materialized state, and serialized bytes).
            let ab = a.merge(b).unwrap();
            let ba = b.merge(a).unwrap();
            assert_eq!(ab, ba, "trial {trial}: merge not commutative");
            assert_eq!(ab.materialize(), ba.materialize());
            assert_eq!(ab.to_bytes().unwrap(), ba.to_bytes().unwrap());

            // Associativity.
            let ab_c = ab.merge(c).unwrap();
            let bc = b.merge(c).unwrap();
            let a_bc = a.merge(&bc).unwrap();
            assert_eq!(ab_c, a_bc, "trial {trial}: merge not associative");
            assert_eq!(ab_c.materialize(), a_bc.materialize());
            assert_eq!(ab_c.to_bytes().unwrap(), a_bc.to_bytes().unwrap());

            // Idempotency.
            assert_eq!(
                &a.merge(a).unwrap(),
                a,
                "trial {trial}: merge not idempotent"
            );
            assert_eq!(
                &ab_c.merge(&ab_c).unwrap(),
                &ab_c,
                "trial {trial}: merged doc not idempotent"
            );
        }
    }

    #[test]
    fn ancestors_and_subdoc_at_handle_linear_fork_and_merge() {
        let mut base = VelmDoc::new();
        let g = base
            .commit_ops(actor(0x01), vec![set_op("base", Value::I64(1))])
            .unwrap();

        let mut branch_a = base.clone();
        let mut branch_b = base;
        let a1 = branch_a
            .commit_ops(actor(0x0A), vec![set_op("a", Value::I64(10))])
            .unwrap();
        let a2 = branch_a
            .commit_ops(actor(0x0A), vec![set_op("a", Value::I64(11))])
            .unwrap();
        let b1 = branch_b
            .commit_ops(actor(0x0B), vec![set_op("b", Value::I64(20))])
            .unwrap();

        let mut merged = branch_a.merge(&branch_b).unwrap();
        let m = merged.commit_ops(actor(0x0A), vec![]).unwrap();

        assert_eq!(merged.ancestors(&[g]).unwrap(), BTreeSet::from([g]));
        assert_eq!(
            merged.ancestors(&[a2]).unwrap(),
            BTreeSet::from([g, a1, a2])
        );
        assert_eq!(merged.ancestors(&[b1]).unwrap(), BTreeSet::from([g, b1]));
        assert_eq!(
            merged.ancestors(&[a2, b1]).unwrap(),
            BTreeSet::from([g, a1, a2, b1])
        );
        assert_eq!(
            merged.ancestors(&[m]).unwrap(),
            BTreeSet::from([g, a1, a2, b1, m])
        );

        let sub_a = merged.subdoc_at(&[a2]).unwrap();
        assert_eq!(sub_a.len(), 3);
        assert!(sub_a.contains(&a2));
        assert!(!sub_a.contains(&b1));
        assert!(!sub_a.contains(&m));

        let sub_m = merged.subdoc_at(&[m]).unwrap();
        assert_eq!(sub_m, merged);

        let missing = NodeHash::new([0xCC; 32]);
        assert_eq!(
            merged.ancestors(&[missing]),
            Err(VelmError::NodeNotFound(missing))
        );
        assert_eq!(
            merged.subdoc_at(&[g, missing]),
            Err(VelmError::NodeNotFound(missing))
        );
        assert_eq!(
            merged.materialize_at(missing),
            Err(VelmError::NodeNotFound(missing))
        );
    }

    #[test]
    fn materialize_at_and_diff_cover_time_travel_and_branches() {
        let mut base = VelmDoc::new();
        let n1 = base
            .commit_ops(
                actor(0x01),
                vec![
                    set_op("keep", Value::Bool(true)),
                    set_op("status", Value::Utf8String("draft".to_owned())),
                    set_op("temp", Value::I64(1)),
                ],
            )
            .unwrap();
        let n2 = base
            .commit_ops(
                actor(0x01),
                vec![
                    set_op("status", Value::Utf8String("review".to_owned())),
                    del_op("temp"),
                    set_op("added", Value::Null),
                ],
            )
            .unwrap();

        let s1 = base.materialize_at(n1).unwrap();
        assert_eq!(
            s1.get("status"),
            Some(&Value::Utf8String("draft".to_owned()))
        );
        assert_eq!(s1.get("temp"), Some(&Value::I64(1)));
        assert!(!s1.contains_key("added"));

        let s2 = base.materialize_at(n2).unwrap();
        assert_eq!(
            s2.get("status"),
            Some(&Value::Utf8String("review".to_owned()))
        );
        assert!(!s2.contains_key("temp"));
        assert_eq!(s2.get("added"), Some(&Value::Null));

        // diff_states & diff_nodes: Added, Removed, Changed, unchanged omitted.
        let diff = base.diff_nodes(n1, n2).unwrap();
        assert_eq!(diff.len(), 3);
        assert!(!diff.contains_key("keep"));
        assert_eq!(diff.get("added"), Some(&DiffEntry::Added(Value::Null)));
        assert_eq!(diff.get("temp"), Some(&DiffEntry::Removed(Value::I64(1))));
        assert_eq!(
            diff.get("status"),
            Some(&DiffEntry::Changed {
                before: Value::Utf8String("draft".to_owned()),
                after: Value::Utf8String("review".to_owned()),
            })
        );
        assert!(base.diff_nodes(n2, n2).unwrap().is_empty());

        // Separate concurrent branches before merge.
        let mut branch_a = base.clone();
        let mut branch_b = base;
        let ha = branch_a
            .commit_ops(
                actor(0x0A),
                vec![set_op("owner", Value::Utf8String("alice".to_owned()))],
            )
            .unwrap();
        let hb = branch_b
            .commit_ops(
                actor(0x0B),
                vec![set_op("owner", Value::Utf8String("bob".to_owned()))],
            )
            .unwrap();

        let cross_doc = branch_a.diff_with(&branch_b);
        assert_eq!(
            cross_doc.get("owner"),
            Some(&DiffEntry::Changed {
                before: Value::Utf8String("alice".to_owned()),
                after: Value::Utf8String("bob".to_owned()),
            })
        );

        let merged = branch_a.merge(&branch_b).unwrap();
        assert_eq!(
            merged.materialize_at(ha).unwrap().get("owner"),
            Some(&Value::Utf8String("alice".to_owned()))
        );
        assert_eq!(
            merged.materialize_at(hb).unwrap().get("owner"),
            Some(&Value::Utf8String("bob".to_owned()))
        );
        assert_eq!(merged.diff_nodes(ha, hb).unwrap(), cross_doc);
    }

    #[test]
    fn resolve_prefix_handles_exact_short_case_and_errors() {
        let mut doc = VelmDoc::new();
        let a = actor(0x01);

        // Build enough nodes that at least two share their first hex character (pigeonhole: 17 > 16).
        let mut ids = Vec::new();
        for i in 0..18i64 {
            let id = doc.commit_ops(a, vec![set_op("i", Value::I64(i))]).unwrap();
            ids.push(id);
        }

        let target = ids[0];
        let full = target.to_string();
        let upper_short = full[..8].to_ascii_uppercase();

        assert_eq!(doc.resolve_prefix(&full), Ok(target));
        assert_eq!(
            doc.resolve_prefix(&format!("  {upper_short}  ")),
            Ok(target)
        );

        // Find a guaranteed 1-char shared prefix across two distinct nodes.
        let mut shared_prefix = None;
        for (i, id_a) in ids.iter().enumerate() {
            let hex_a = id_a.to_string();
            for id_b in &ids[i + 1..] {
                let hex_b = id_b.to_string();
                if hex_a.as_bytes()[0] == hex_b.as_bytes()[0] {
                    shared_prefix = Some(hex_a[..1].to_owned());
                    break;
                }
            }
            if shared_prefix.is_some() {
                break;
            }
        }
        let ambig = shared_prefix.expect("18 hashes must share a 1-char hex prefix");
        assert_eq!(
            doc.resolve_prefix(&ambig),
            Err(VelmError::AmbiguousNodePrefix(ambig))
        );

        let missing = "f".repeat(64);
        assert_eq!(
            doc.resolve_prefix(&missing),
            Err(VelmError::NodePrefixNotFound(missing))
        );

        assert_eq!(
            doc.resolve_prefix(""),
            Err(VelmError::InvalidNodePrefix(String::new()))
        );
        assert_eq!(
            doc.resolve_prefix("   "),
            Err(VelmError::InvalidNodePrefix(String::new()))
        );
        assert_eq!(
            doc.resolve_prefix("zzzz"),
            Err(VelmError::InvalidNodePrefix("zzzz".to_owned()))
        );
        let too_long = "a".repeat(65);
        assert_eq!(
            doc.resolve_prefix(&too_long),
            Err(VelmError::InvalidNodePrefix(too_long))
        );
    }

    fn sadd(key: &str, element: Value) -> Op {
        Op::OrSetAdd {
            key: key.to_owned(),
            element,
        }
    }

    fn srem(key: &str, element: Value) -> Op {
        Op::OrSetRemove {
            key: key.to_owned(),
            element,
        }
    }

    #[test]
    fn or_set_basic_namespace_independence_and_empty_omission() {
        let mut doc = VelmDoc::new();
        let a = actor(0x01);

        doc.commit_ops(
            a,
            vec![
                set_op("tags", Value::Utf8String("register-value".to_owned())),
                sadd("tags", Value::Utf8String("alpha".to_owned())),
                sadd("tags", Value::I64(7)),
                sadd("temp", Value::Bool(true)),
            ],
        )
        .unwrap();

        assert_eq!(
            doc.materialize().get("tags"),
            Some(&Value::Utf8String("register-value".to_owned()))
        );
        let sets = doc.materialize_sets();
        assert_eq!(
            sets.get("tags"),
            Some(&BTreeSet::from([
                Value::I64(7),
                Value::Utf8String("alpha".to_owned()),
            ]))
        );
        assert_eq!(sets.get("temp"), Some(&BTreeSet::from([Value::Bool(true)])));

        // Removing the sole element omits the empty set while leaving the register intact.
        doc.commit_ops(a, vec![srem("temp", Value::Bool(true))])
            .unwrap();
        let sets_after = doc.materialize_sets();
        assert!(!sets_after.contains_key("temp"));
        assert!(sets_after.contains_key("tags"));
        assert_eq!(
            doc.materialize().get("tags"),
            Some(&Value::Utf8String("register-value".to_owned()))
        );
    }

    #[test]
    fn or_set_add_wins_concurrency_and_subsequent_remove() {
        let mut base = VelmDoc::new();
        base.commit_ops(
            actor(0x01),
            vec![sadd("tags", Value::Utf8String("x".to_owned()))],
        )
        .unwrap();

        let mut replica_a = base.clone();
        let mut replica_b = base;

        // Actor A removes observed "x"; Actor B concurrently adds "x".
        replica_a
            .commit_ops(
                actor(0x0A),
                vec![srem("tags", Value::Utf8String("x".to_owned()))],
            )
            .unwrap();
        replica_b
            .commit_ops(
                actor(0x0B),
                vec![sadd("tags", Value::Utf8String("x".to_owned()))],
            )
            .unwrap();

        let mut merged = replica_a.merge(&replica_b).unwrap();
        assert_eq!(
            merged.materialize_sets().get("tags"),
            Some(&BTreeSet::from([Value::Utf8String("x".to_owned())]))
        );

        // Removing after merging observes both branches' adds, so "x" is now removed.
        merged
            .commit_ops(
                actor(0x0A),
                vec![srem("tags", Value::Utf8String("x".to_owned()))],
            )
            .unwrap();
        assert!(!merged.materialize_sets().contains_key("tags"));
    }

    #[test]
    fn or_set_concurrent_removes_of_observed_adds_both_take_effect() {
        let mut base = VelmDoc::new();
        base.commit_ops(
            actor(0x01),
            vec![
                sadd("items", Value::Utf8String("a".to_owned())),
                sadd("items", Value::Utf8String("b".to_owned())),
            ],
        )
        .unwrap();

        let mut replica_a = base.clone();
        let mut replica_b = base;

        replica_a
            .commit_ops(
                actor(0x0A),
                vec![srem("items", Value::Utf8String("a".to_owned()))],
            )
            .unwrap();
        replica_b
            .commit_ops(
                actor(0x0B),
                vec![srem("items", Value::Utf8String("b".to_owned()))],
            )
            .unwrap();

        let merged = replica_a.merge(&replica_b).unwrap();
        assert!(merged.materialize_sets().is_empty());
    }

    #[test]
    fn or_set_readd_causal_and_intra_node_ordering() {
        let a = actor(0x01);

        // Causal: add -> remove -> add.
        let mut causal = VelmDoc::new();
        let h1 = causal
            .commit_ops(a, vec![sadd("s", Value::I64(1))])
            .unwrap();
        let h2 = causal
            .commit_ops(a, vec![srem("s", Value::I64(1))])
            .unwrap();
        let h3 = causal
            .commit_ops(a, vec![sadd("s", Value::I64(1))])
            .unwrap();
        assert_eq!(
            causal.materialize_sets_at(h1).unwrap().get("s"),
            Some(&BTreeSet::from([Value::I64(1)]))
        );
        assert!(causal.materialize_sets_at(h2).unwrap().is_empty());
        assert_eq!(
            causal.materialize_sets_at(h3).unwrap().get("s"),
            Some(&BTreeSet::from([Value::I64(1)]))
        );

        // Intra-node: [add, remove] -> absent.
        let mut add_rem = VelmDoc::new();
        add_rem
            .commit_ops(a, vec![sadd("s", Value::I64(1)), srem("s", Value::I64(1))])
            .unwrap();
        assert!(add_rem.materialize_sets().is_empty());

        // Intra-node: [remove, add] -> present (remove does not observe later index).
        let mut rem_add = VelmDoc::new();
        rem_add
            .commit_ops(a, vec![srem("s", Value::I64(1)), sadd("s", Value::I64(1))])
            .unwrap();
        assert_eq!(
            rem_add.materialize_sets().get("s"),
            Some(&BTreeSet::from([Value::I64(1)]))
        );

        // Intra-node: [add, remove, add] -> present (second add survives).
        let mut add_rem_add = VelmDoc::new();
        add_rem_add
            .commit_ops(
                a,
                vec![
                    sadd("s", Value::I64(1)),
                    srem("s", Value::I64(1)),
                    sadd("s", Value::I64(1)),
                ],
            )
            .unwrap();
        assert_eq!(
            add_rem_add.materialize_sets().get("s"),
            Some(&BTreeSet::from([Value::I64(1)]))
        );
    }

    #[test]
    fn or_set_time_travel_and_diffing() {
        let mut base = VelmDoc::new();
        let h1 = base
            .commit_ops(
                actor(0x01),
                vec![
                    sadd("tags", Value::Utf8String("alpha".to_owned())),
                    sadd("tags", Value::Utf8String("beta".to_owned())),
                    sadd("keep", Value::I64(1)),
                ],
            )
            .unwrap();
        let h2 = base
            .commit_ops(
                actor(0x01),
                vec![
                    srem("tags", Value::Utf8String("beta".to_owned())),
                    sadd("tags", Value::Utf8String("gamma".to_owned())),
                ],
            )
            .unwrap();

        let diff = base.diff_sets_nodes(h1, h2).unwrap();
        assert_eq!(diff.len(), 1);
        assert!(!diff.contains_key("keep"));
        assert_eq!(
            diff.get("tags"),
            Some(&SetDiff {
                added: BTreeSet::from([Value::Utf8String("gamma".to_owned())]),
                removed: BTreeSet::from([Value::Utf8String("beta".to_owned())]),
            })
        );
        assert!(base.diff_sets_nodes(h2, h2).unwrap().is_empty());

        let mut branch_a = base.clone();
        let mut branch_b = base;
        branch_a
            .commit_ops(actor(0x0A), vec![sadd("tags", Value::I64(10))])
            .unwrap();
        branch_b
            .commit_ops(actor(0x0B), vec![sadd("tags", Value::I64(20))])
            .unwrap();

        let cross = branch_a.diff_sets_with(&branch_b);
        assert_eq!(
            cross.get("tags"),
            Some(&SetDiff {
                added: BTreeSet::from([Value::I64(20)]),
                removed: BTreeSet::from([Value::I64(10)]),
            })
        );
    }

    #[test]
    fn randomized_property_tests_cover_registers_and_or_sets() {
        let mut rng = XorShift64::new(0x0A5E_7500_2026_024B);
        let keys = ["alpha", "beta", "gamma"];
        let elems = [
            Value::Null,
            Value::Bool(false),
            Value::Bool(true),
            Value::I64(-5),
            Value::I64(7),
            Value::Utf8String("tag-a".to_owned()),
            Value::Utf8String("tag-b".to_owned()),
        ];
        let actors = [actor(0x01), actor(0x02), actor(0x03)];

        for trial in 0..64u64 {
            let mut base = VelmDoc::new();
            let g_actor = actors[rng.next_usize(actors.len())];
            base.commit_ops(
                g_actor,
                vec![
                    set_op("alpha", Value::I64(trial as i64)),
                    sadd("alpha", Value::Utf8String("tag-a".to_owned())),
                ],
            )
            .unwrap();

            let mut replicas = [base.clone(), base.clone(), base];
            let steps = 5 + rng.next_usize(10);

            for _ in 0..steps {
                let r = rng.next_usize(3);
                let act = actors[rng.next_usize(actors.len())];
                let op_count = rng.next_usize(4);
                let mut ops = Vec::with_capacity(op_count);
                for _ in 0..op_count {
                    let key = keys[rng.next_usize(keys.len())];
                    let elem = elems[rng.next_usize(elems.len())].clone();
                    match rng.next_usize(4) {
                        0 => ops.push(set_op(key, elem)),
                        1 => ops.push(del_op(key)),
                        2 => ops.push(sadd(key, elem)),
                        _ => ops.push(srem(key, elem)),
                    }
                }
                replicas[r].commit_ops(act, ops).unwrap();

                if rng.next_usize(4) == 0 {
                    let src = rng.next_usize(3);
                    let dst = rng.next_usize(3);
                    if src != dst {
                        let merged = replicas[dst].merge(&replicas[src]).unwrap();
                        replicas[dst] = merged;
                    }
                }
            }

            let [a, b, c] = &replicas;

            let ab = a.merge(b).unwrap();
            let ba = b.merge(a).unwrap();
            assert_eq!(ab, ba, "trial {trial}: not commutative");
            assert_eq!(ab.materialize(), ba.materialize());
            assert_eq!(ab.materialize_sets(), ba.materialize_sets());
            assert_eq!(ab.to_bytes().unwrap(), ba.to_bytes().unwrap());

            let ab_c = ab.merge(c).unwrap();
            let bc = b.merge(c).unwrap();
            let a_bc = a.merge(&bc).unwrap();
            assert_eq!(ab_c, a_bc, "trial {trial}: not associative");
            assert_eq!(ab_c.materialize(), a_bc.materialize());
            assert_eq!(ab_c.materialize_sets(), a_bc.materialize_sets());
            assert_eq!(ab_c.to_bytes().unwrap(), a_bc.to_bytes().unwrap());

            assert_eq!(&a.merge(a).unwrap(), a, "trial {trial}: not idempotent");
            assert_eq!(a.merge(a).unwrap().materialize_sets(), a.materialize_sets());
            assert_eq!(
                ab_c.merge(&ab_c).unwrap().materialize_sets(),
                ab_c.materialize_sets()
            );
        }
    }

    #[test]
    fn checkpoint_apis_round_trip_and_from_bytes_rejects_tampered_checkpoint() {
        let empty = VelmDoc::new();
        let empty_cp = empty.checkpoint().unwrap();
        assert_eq!(empty_cp.heads, vec![]);
        assert_eq!(empty_cp.node_count, 0);
        assert_eq!(empty_cp.max_lamport, 0);
        assert!(empty_cp.registers.is_empty());
        assert!(empty_cp.sets.is_empty());
        let empty_bytes = empty.to_bytes_with_checkpoint().unwrap();
        assert_eq!(VelmDoc::from_bytes(&empty_bytes).unwrap(), empty);

        let mut base = VelmDoc::new();
        let root = base
            .commit_ops(
                actor(0x01),
                vec![
                    set_op("title", Value::Utf8String("v1".to_owned())),
                    sadd("tags", Value::Utf8String("rust".to_owned())),
                ],
            )
            .unwrap();
        let mut a = base.clone();
        let mut b = base;
        let ha = a
            .commit_ops(
                actor(0x0A),
                vec![set_op("title", Value::Utf8String("alice".to_owned()))],
            )
            .unwrap();
        let hb = b
            .commit_ops(
                actor(0x0B),
                vec![sadd("tags", Value::Utf8String("crdt".to_owned()))],
            )
            .unwrap();

        let merged = a.merge(&b).unwrap();
        let cp = merged.checkpoint().unwrap();
        assert_eq!(cp.heads, merged.heads());
        assert_eq!(cp.node_count, 3);
        assert_eq!(cp.max_lamport, 2);
        assert_eq!(
            cp.registers.get("title"),
            Some(&Value::Utf8String("alice".to_owned()))
        );
        assert_eq!(
            cp.sets.get("tags"),
            Some(&BTreeSet::from([
                Value::Utf8String("crdt".to_owned()),
                Value::Utf8String("rust".to_owned()),
            ]))
        );
        cp.verify_against_doc(&merged).unwrap();

        // checkpoint_at normalizes non-minimal targets [root, ha] to minimal head [ha].
        let cp_at_a = merged.checkpoint_at(&[root, ha]).unwrap();
        assert_eq!(cp_at_a.heads, vec![ha]);
        assert_eq!(cp_at_a.node_count, 2);
        assert_eq!(cp_at_a.sets.get("tags").map(BTreeSet::len), Some(1));
        cp_at_a.verify_against_doc(&merged).unwrap();

        let bytes = merged.to_bytes_with_checkpoint().unwrap();
        assert_eq!(VelmDoc::from_bytes(&bytes).unwrap(), merged);

        // Tampered checkpoint with valid CRC must be rejected by VelmDoc::from_bytes.
        let mut tampered_cp = cp;
        tampered_cp
            .registers
            .insert("evil".to_owned(), Value::Bool(true));
        let nodes: Vec<ChangeNode> = merged
            .topo_nodes()
            .into_iter()
            .map(|(_, n)| n.clone())
            .collect();
        let tampered_bytes = encode_velm_file_with_checkpoints(&nodes, &[tampered_cp]).unwrap();
        assert_eq!(
            VelmDoc::from_bytes(&tampered_bytes),
            Err(VelmError::CheckpointMismatch("registers"))
        );

        let _ = hb;
    }

    fn naive_materialize_sets(doc: &VelmDoc) -> BTreeMap<String, BTreeSet<Value>> {
        let mut adds: BTreeMap<(&str, &Value), Vec<(NodeHash, usize)>> = BTreeMap::new();
        let mut removes: BTreeMap<(&str, &Value), Vec<(NodeHash, usize)>> = BTreeMap::new();

        for (node_id, node) in &doc.nodes {
            for (idx, op) in node.ops.iter().enumerate() {
                match op {
                    Op::OrSetAdd { key, element } => {
                        adds.entry((key.as_str(), element))
                            .or_default()
                            .push((*node_id, idx));
                    }
                    Op::OrSetRemove { key, element } => {
                        removes
                            .entry((key.as_str(), element))
                            .or_default()
                            .push((*node_id, idx));
                    }
                    Op::SetRegister { .. } | Op::DeleteRegister { .. } => {}
                }
            }
        }

        let strict_ancestors = |target: NodeHash| -> BTreeSet<NodeHash> {
            let mut visited = BTreeSet::new();
            let mut stack = Vec::new();
            if let Some(node) = doc.nodes.get(&target) {
                for p in &node.parents {
                    if visited.insert(*p) {
                        stack.push(*p);
                    }
                }
            }
            while let Some(cur) = stack.pop() {
                if let Some(node) = doc.nodes.get(&cur) {
                    for p in &node.parents {
                        if visited.insert(*p) {
                            stack.push(*p);
                        }
                    }
                }
            }
            visited
        };

        let mut out: BTreeMap<String, BTreeSet<Value>> = BTreeMap::new();
        for ((key, elem), add_tags) in adds {
            let survives = match removes.get(&(key, elem)) {
                None => true,
                Some(rem_tags) => add_tags.iter().any(|&(add_node, add_idx)| {
                    !rem_tags.iter().any(|&(rem_node, rem_idx)| {
                        (add_node == rem_node && add_idx < rem_idx)
                            || strict_ancestors(rem_node).contains(&add_node)
                    })
                }),
            };
            if survives {
                out.entry(key.to_owned()).or_default().insert(elem.clone());
            }
        }
        out
    }

    #[test]
    fn materialize_sets_matches_naive_reference_oracle() {
        let mut rng = XorShift64::new(0x0E7A_C1E5_2026_026A);
        let keys = ["k1", "k2"];
        let elems = [
            Value::Null,
            Value::Bool(true),
            Value::I64(1),
            Value::Utf8String("x".to_owned()),
            Value::Utf8String("y".to_owned()),
        ];
        let actors = [actor(0x01), actor(0x02), actor(0x03)];

        for trial in 0..80u64 {
            let mut replicas = [VelmDoc::new(), VelmDoc::new(), VelmDoc::new()];
            let steps = 6 + rng.next_usize(12);

            for _ in 0..steps {
                let r = rng.next_usize(3);
                let act = actors[rng.next_usize(actors.len())];
                let op_count = 1 + rng.next_usize(4);
                let mut ops = Vec::with_capacity(op_count);
                for _ in 0..op_count {
                    let key = keys[rng.next_usize(keys.len())];
                    let elem = elems[rng.next_usize(elems.len())].clone();
                    if rng.next_u64() & 1 == 0 {
                        ops.push(sadd(key, elem));
                    } else {
                        ops.push(srem(key, elem));
                    }
                }
                replicas[r].commit_ops(act, ops).unwrap();

                if rng.next_usize(3) == 0 {
                    let src = rng.next_usize(3);
                    let dst = rng.next_usize(3);
                    if src != dst {
                        replicas[dst] = replicas[dst].merge(&replicas[src]).unwrap();
                    }
                }

                assert_eq!(
                    replicas[r].materialize_sets(),
                    naive_materialize_sets(&replicas[r]),
                    "trial {trial}: mismatch during edits"
                );
            }

            let merged = replicas[0]
                .merge(&replicas[1])
                .unwrap()
                .merge(&replicas[2])
                .unwrap();
            assert_eq!(
                merged.materialize_sets(),
                naive_materialize_sets(&merged),
                "trial {trial}: mismatch after full merge"
            );
        }
    }

    #[test]
    fn materialize_sets_handles_1000_node_linear_chain() {
        let mut doc = VelmDoc::new();
        let a = actor(0x01);

        // Build a 1,000-node chain with repeated removes of the same element plus distinct keys.
        let mut prev_heads = Vec::new();
        for step in 0..1000u64 {
            let ops = if step == 0 {
                vec![
                    sadd("shared", Value::I64(0)),
                    sadd("kept", Value::I64(1)),
                    sadd("churn", Value::Utf8String("v".to_owned())),
                ]
            } else if step == 999 {
                vec![
                    srem("shared", Value::I64(0)),
                    sadd("churn", Value::Utf8String("v".to_owned())),
                    sadd("final", Value::Bool(true)),
                ]
            } else {
                let mut ops = vec![
                    srem("shared", Value::I64(0)),
                    srem("churn", Value::Utf8String("v".to_owned())),
                    sadd(&format!("k{}", step % 20), Value::I64(step as i64)),
                ];
                if step % 2 == 0 {
                    ops.push(srem(
                        &format!("k{}", step % 20),
                        Value::I64((step - 1) as i64),
                    ));
                }
                ops
            };

            let id = doc
                .insert_node(ChangeNode {
                    actor_id: a,
                    lamport: step + 1,
                    parents: prev_heads,
                    ops,
                })
                .unwrap();
            prev_heads = vec![id];
        }

        let sets = doc.materialize_sets();
        assert!(!sets.contains_key("shared"));
        assert_eq!(sets.get("kept"), Some(&BTreeSet::from([Value::I64(1)])));
        assert_eq!(
            sets.get("churn"),
            Some(&BTreeSet::from([Value::Utf8String("v".to_owned())]))
        );
        assert_eq!(
            sets.get("final"),
            Some(&BTreeSet::from([Value::Bool(true)]))
        );
        assert_eq!(sets.get("k1").map(BTreeSet::len), Some(50));
    }
}
