use std::collections::{BTreeMap, BTreeSet};

use crate::{
    ActorId, ChangeNode, DiffEntry, LamportClock, NodeHash, Op, Value, VelmError, decode_velm_file,
    diff_states, encode_velm_file,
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

    /// Serializes the document in deterministic topological order as a `.velm` byte stream.
    pub fn to_bytes(&self) -> Result<Vec<u8>, VelmError> {
        let ordered: Vec<ChangeNode> = self
            .topo_nodes()
            .into_iter()
            .map(|(_, node)| node.clone())
            .collect();
        encode_velm_file(&ordered)
    }

    /// Decodes a `.velm` byte stream into a validated `VelmDoc`, accepting chunks in any order.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VelmError> {
        let nodes = decode_velm_file(bytes)?;
        let mut hashed = Vec::with_capacity(nodes.len());
        for node in nodes {
            let id = node.node_id()?;
            hashed.push((id, node));
        }
        hashed.sort_by_key(|(id, node)| (node.lamport, *id));

        let mut doc = Self::new();
        for (_, node) in hashed {
            doc.insert_node(node)?;
        }
        Ok(doc)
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
        deleted.commit_ops(actor(0x01), vec![del_op("item")]).unwrap();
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
        assert_eq!(doc.insert_node(orphan), Err(VelmError::MissingParent(missing)));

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
            base.commit_ops(genesis_actor, vec![set_op("alpha", Value::I64(trial as i64))])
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
            assert_eq!(&a.merge(a).unwrap(), a, "trial {trial}: merge not idempotent");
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
        assert_eq!(s1.get("status"), Some(&Value::Utf8String("draft".to_owned())));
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
            let id = doc
                .commit_ops(a, vec![set_op("i", Value::I64(i))])
                .unwrap();
            ids.push(id);
        }

        let target = ids[0];
        let full = target.to_string();
        let upper_short = full[..8].to_ascii_uppercase();

        assert_eq!(doc.resolve_prefix(&full), Ok(target));
        assert_eq!(doc.resolve_prefix(&format!("  {upper_short}  ")), Ok(target));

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
}
