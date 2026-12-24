use crate::{ActorId, NodeHash, Op, VelmError};

/// A canonical Merkle DAG change node matching Section 5 of `spec/v0.1-format.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeNode {
    pub actor_id: ActorId,
    pub lamport: u64,
    pub parents: Vec<NodeHash>,
    pub ops: Vec<Op>,
}

impl ChangeNode {
    /// Validates structural invariants local to this node.
    ///
    /// Parent existence and `lamport > parent.lamport` checks require the
    /// surrounding DAG context and belong to later layers.
    pub fn validate_structure(&self) -> Result<(), VelmError> {
        if self.lamport == 0 {
            return Err(VelmError::InvalidLamport);
        }
        if u16::try_from(self.parents.len()).is_err() {
            return Err(VelmError::TooManyParents);
        }
        for pair in self.parents.windows(2) {
            if pair[0] >= pair[1] {
                return Err(VelmError::UnsortedOrDuplicateParents);
            }
        }
        if u32::try_from(self.ops.len()).is_err() {
            return Err(VelmError::TooManyOps);
        }
        for op in &self.ops {
            op.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;

    fn hash(byte: u8) -> NodeHash {
        NodeHash::new([byte; 32])
    }

    fn actor(byte: u8) -> ActorId {
        ActorId::new([byte; 16])
    }

    fn sample_op() -> Op {
        Op::SetRegister {
            key: "k".to_string(),
            value: Value::I64(7),
        }
    }

    #[test]
    fn accepts_genesis_linear_merge_and_empty_op_nodes() {
        let genesis = ChangeNode {
            actor_id: actor(1),
            lamport: 1,
            parents: vec![],
            ops: vec![sample_op()],
        };
        assert_eq!(genesis.validate_structure(), Ok(()));

        let linear = ChangeNode {
            actor_id: actor(1),
            lamport: 2,
            parents: vec![hash(0x01)],
            ops: vec![sample_op()],
        };
        assert_eq!(linear.validate_structure(), Ok(()));

        let merge_empty = ChangeNode {
            actor_id: actor(2),
            lamport: 5,
            parents: vec![hash(0x01), hash(0x02), hash(0xfe)],
            ops: vec![],
        };
        assert_eq!(merge_empty.validate_structure(), Ok(()));
    }

    #[test]
    fn rejects_invalid_lamport_parents_and_ops() {
        let zero_lamport = ChangeNode {
            actor_id: actor(1),
            lamport: 0,
            parents: vec![],
            ops: vec![],
        };
        assert_eq!(
            zero_lamport.validate_structure(),
            Err(VelmError::InvalidLamport)
        );

        let unsorted = ChangeNode {
            actor_id: actor(1),
            lamport: 2,
            parents: vec![hash(0x02), hash(0x01)],
            ops: vec![],
        };
        assert_eq!(
            unsorted.validate_structure(),
            Err(VelmError::UnsortedOrDuplicateParents)
        );

        let duplicate = ChangeNode {
            actor_id: actor(1),
            lamport: 2,
            parents: vec![hash(0x01), hash(0x01)],
            ops: vec![],
        };
        assert_eq!(
            duplicate.validate_structure(),
            Err(VelmError::UnsortedOrDuplicateParents)
        );

        let invalid_op = ChangeNode {
            actor_id: actor(1),
            lamport: 1,
            parents: vec![],
            ops: vec![Op::DeleteRegister { key: String::new() }],
        };
        assert_eq!(invalid_op.validate_structure(), Err(VelmError::EmptyKey));
    }

    #[test]
    fn rejects_too_many_parents() {
        let parents = (0..=(u16::MAX as usize))
            .map(|_| hash(0x01))
            .collect::<Vec<_>>();
        let node = ChangeNode {
            actor_id: actor(1),
            lamport: 2,
            parents,
            ops: vec![],
        };
        assert_eq!(node.validate_structure(), Err(VelmError::TooManyParents));
    }
}
