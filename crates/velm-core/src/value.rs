use std::cmp::Ordering;

use crate::VelmError;

/// Scalar register value types defined in Section 6 of `spec/v0.1-format.md`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Null,
    Bool(bool),
    I64(i64),
    Bytes(Vec<u8>),
    Utf8String(String),
}

impl Value {
    pub const fn tag(&self) -> u8 {
        match self {
            Self::Null => 0x00,
            Self::Bool(_) => 0x01,
            Self::I64(_) => 0x02,
            Self::Bytes(_) => 0x03,
            Self::Utf8String(_) => 0x04,
        }
    }

    pub fn validate(&self) -> Result<(), VelmError> {
        match self {
            Self::Null | Self::Bool(_) | Self::I64(_) => Ok(()),
            Self::Bytes(bytes) => {
                if u32::try_from(bytes.len()).is_err() {
                    return Err(VelmError::ValueTooLarge);
                }
                Ok(())
            }
            Self::Utf8String(s) => {
                if u32::try_from(s.len()).is_err() {
                    return Err(VelmError::ValueTooLarge);
                }
                Ok(())
            }
        }
    }
}

impl Ord for Value {
    fn cmp(&self, other: &Self) -> Ordering {
        let tag_ord = self.tag().cmp(&other.tag());
        if tag_ord != Ordering::Equal {
            return tag_ord;
        }
        match (self, other) {
            (Self::Null, Self::Null) => Ordering::Equal,
            (Self::Bool(a), Self::Bool(b)) => a.cmp(b),
            (Self::I64(a), Self::I64(b)) => a.cmp(b),
            (Self::Bytes(a), Self::Bytes(b)) => a.cmp(b),
            (Self::Utf8String(a), Self::Utf8String(b)) => a.as_bytes().cmp(b.as_bytes()),
            _ => tag_ord,
        }
    }
}

impl PartialOrd for Value {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_tags_match_spec() {
        assert_eq!(Value::Null.tag(), 0x00);
        assert_eq!(Value::Bool(true).tag(), 0x01);
        assert_eq!(Value::I64(-42).tag(), 0x02);
        assert_eq!(Value::Bytes(vec![1, 2, 3]).tag(), 0x03);
        assert_eq!(Value::Utf8String("velm".to_string()).tag(), 0x04);
    }

    #[test]
    fn value_validate_accepts_valid_variants() {
        assert_eq!(Value::Null.validate(), Ok(()));
        assert_eq!(Value::Bool(false).validate(), Ok(()));
        assert_eq!(Value::I64(i64::MIN).validate(), Ok(()));
        assert_eq!(Value::Bytes(vec![]).validate(), Ok(()));
        assert_eq!(Value::Utf8String(String::new()).validate(), Ok(()));
    }

    #[test]
    fn value_total_ordering_matches_spec() {
        let ordered = vec![
            Value::Null,
            Value::Bool(false),
            Value::Bool(true),
            Value::I64(i64::MIN),
            Value::I64(-1),
            Value::I64(0),
            Value::I64(1),
            Value::I64(i64::MAX),
            Value::Bytes(vec![]),
            Value::Bytes(vec![0x00]),
            Value::Bytes(vec![0x00, 0x01]),
            Value::Bytes(vec![0xff]),
            Value::Utf8String(String::new()),
            Value::Utf8String("a".to_owned()),
            Value::Utf8String("b".to_owned()),
            Value::Utf8String("é".to_owned()),
        ];

        for (i, left) in ordered.iter().enumerate() {
            assert_eq!(left.cmp(left), Ordering::Equal);
            for (j, right) in ordered.iter().enumerate() {
                assert_eq!(
                    left.cmp(right),
                    i.cmp(&j),
                    "failed for {left:?} vs {right:?}"
                );
                assert_eq!(left.partial_cmp(right), Some(i.cmp(&j)));
            }
        }
    }
}
