use std::error::Error;
use std::fmt;

/// Errors returned by `velm-core` structural and logical validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VelmError {
    ClockOverflow,
    InvalidLamport,
    EmptyKey,
    KeyTooLong,
    TooManyParents,
    UnsortedOrDuplicateParents,
    TooManyOps,
    ValueTooLarge,
}

impl fmt::Display for VelmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ClockOverflow => f.write_str("lamport clock overflow"),
            Self::InvalidLamport => f.write_str("lamport timestamp must be >= 1"),
            Self::EmptyKey => f.write_str("register key must not be empty"),
            Self::KeyTooLong => f.write_str("register key exceeds maximum length of u16::MAX bytes"),
            Self::TooManyParents => {
                f.write_str("parent count exceeds maximum length of u16::MAX entries")
            }
            Self::UnsortedOrDuplicateParents => {
                f.write_str("parent hashes must be strictly sorted ascending with no duplicates")
            }
            Self::TooManyOps => {
                f.write_str("operation count exceeds maximum length of u32::MAX entries")
            }
            Self::ValueTooLarge => {
                f.write_str("value byte length exceeds maximum length of u32::MAX bytes")
            }
        }
    }
}

impl Error for VelmError {}
