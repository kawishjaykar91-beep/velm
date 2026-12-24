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
}
