use crate::{Value, VelmError};

/// Active CRDT operations defined in Section 6 of `spec/v0.1-format.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Op {
    SetRegister { key: String, value: Value },
    DeleteRegister { key: String },
    OrSetAdd { key: String, element: Value },
    OrSetRemove { key: String, element: Value },
}

impl Op {
    pub const fn opcode(&self) -> u8 {
        match self {
            Self::SetRegister { .. } => 0x01,
            Self::DeleteRegister { .. } => 0x02,
            Self::OrSetAdd { .. } => 0x03,
            Self::OrSetRemove { .. } => 0x04,
        }
    }

    pub fn key(&self) -> &str {
        match self {
            Self::SetRegister { key, .. }
            | Self::DeleteRegister { key }
            | Self::OrSetAdd { key, .. }
            | Self::OrSetRemove { key, .. } => key,
        }
    }

    pub fn validate(&self) -> Result<(), VelmError> {
        let key = self.key();
        if key.is_empty() {
            return Err(VelmError::EmptyKey);
        }
        if u16::try_from(key.len()).is_err() {
            return Err(VelmError::KeyTooLong);
        }
        match self {
            Self::SetRegister { value, .. } => value.validate()?,
            Self::OrSetAdd { element, .. } | Self::OrSetRemove { element, .. } => {
                element.validate()?;
            }
            Self::DeleteRegister { .. } => {}
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn op_opcodes_and_keys_match_spec() {
        let set_op = Op::SetRegister {
            key: "title".to_string(),
            value: Value::Utf8String("VELM".to_string()),
        };
        let del_op = Op::DeleteRegister {
            key: "title".to_string(),
        };

        assert_eq!(set_op.opcode(), 0x01);
        assert_eq!(set_op.key(), "title");
        assert_eq!(set_op.validate(), Ok(()));

        assert_eq!(del_op.opcode(), 0x02);
        assert_eq!(del_op.key(), "title");
        assert_eq!(del_op.validate(), Ok(()));

        let add_op = Op::OrSetAdd {
            key: "tags".to_string(),
            element: Value::Utf8String("rust".to_string()),
        };
        let rem_op = Op::OrSetRemove {
            key: "tags".to_string(),
            element: Value::Utf8String("rust".to_string()),
        };
        assert_eq!(add_op.opcode(), 0x03);
        assert_eq!(add_op.key(), "tags");
        assert_eq!(add_op.validate(), Ok(()));
        assert_eq!(rem_op.opcode(), 0x04);
        assert_eq!(rem_op.key(), "tags");
        assert_eq!(rem_op.validate(), Ok(()));
    }

    #[test]
    fn op_rejects_empty_and_oversized_keys() {
        let empty_set = Op::SetRegister {
            key: String::new(),
            value: Value::Null,
        };
        assert_eq!(empty_set.validate(), Err(VelmError::EmptyKey));

        let empty_del = Op::DeleteRegister { key: String::new() };
        assert_eq!(empty_del.validate(), Err(VelmError::EmptyKey));

        let max_ok = Op::DeleteRegister {
            key: "k".repeat(u16::MAX as usize),
        };
        assert_eq!(max_ok.validate(), Ok(()));

        let too_long = Op::SetRegister {
            key: "k".repeat(u16::MAX as usize + 1),
            value: Value::Bool(true),
        };
        assert_eq!(too_long.validate(), Err(VelmError::KeyTooLong));

        let multibyte_too_long = Op::DeleteRegister {
            key: "é".repeat(u16::MAX as usize / 2 + 1),
        };
        assert_eq!(multibyte_too_long.validate(), Err(VelmError::KeyTooLong));

        let empty_add = Op::OrSetAdd {
            key: String::new(),
            element: Value::I64(1),
        };
        assert_eq!(empty_add.validate(), Err(VelmError::EmptyKey));

        let empty_rem = Op::OrSetRemove {
            key: String::new(),
            element: Value::Null,
        };
        assert_eq!(empty_rem.validate(), Err(VelmError::EmptyKey));

        let long_add = Op::OrSetAdd {
            key: "k".repeat(u16::MAX as usize + 1),
            element: Value::Bool(false),
        };
        assert_eq!(long_add.validate(), Err(VelmError::KeyTooLong));

        let long_rem = Op::OrSetRemove {
            key: "k".repeat(u16::MAX as usize + 1),
            element: Value::Bytes(vec![1]),
        };
        assert_eq!(long_rem.validate(), Err(VelmError::KeyTooLong));
    }
}
