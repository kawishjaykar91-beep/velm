use std::fmt;

use crate::VelmError;

fn fmt_lower_hex(f: &mut fmt::Formatter<'_>, bytes: &[u8]) -> fmt::Result {
    for byte in bytes {
        write!(f, "{byte:02x}")?;
    }
    Ok(())
}

/// 16-byte replica identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ActorId([u8; 16]);

impl ActorId {
    pub const fn new(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

impl From<[u8; 16]> for ActorId {
    fn from(bytes: [u8; 16]) -> Self {
        Self::new(bytes)
    }
}

impl fmt::Display for ActorId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_lower_hex(f, &self.0)
    }
}

/// 32-byte content-addressed hash of a canonical `ChangeNode` body.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeHash([u8; 32]);

impl NodeHash {
    pub const fn new(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl From<[u8; 32]> for NodeHash {
    fn from(bytes: [u8; 32]) -> Self {
        Self::new(bytes)
    }
}

impl fmt::Display for NodeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_lower_hex(f, &self.0)
    }
}

/// Monotonic logical clock used for causal ordering.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct LamportClock(u64);

impl LamportClock {
    pub const fn new(initial: u64) -> Self {
        Self(initial)
    }

    pub const fn value(&self) -> u64 {
        self.0
    }

    pub fn tick(&mut self) -> Result<u64, VelmError> {
        let next = self.0.checked_add(1).ok_or(VelmError::ClockOverflow)?;
        self.0 = next;
        Ok(next)
    }

    pub fn observe(&mut self, remote: u64) {
        self.0 = self.0.max(remote);
    }

    pub fn next_after_parents(&mut self, parent_lamports: &[u64]) -> Result<u64, VelmError> {
        let mut max_seen = self.0;
        for &parent in parent_lamports {
            max_seen = max_seen.max(parent);
        }
        let next = max_seen.checked_add(1).ok_or(VelmError::ClockOverflow)?;
        self.0 = next;
        Ok(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actor_id_ordering_and_hex_display() {
        let a = ActorId::from([
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x0f,
        ]);
        let b = ActorId::new([
            0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d,
            0x0e, 0x10,
        ]);
        let c = ActorId::new([0xff; 16]);

        assert!(a < b);
        assert!(b < c);
        assert_eq!(a.as_bytes()[15], 0x0f);
        assert_eq!(a.to_string(), "000102030405060708090a0b0c0d0e0f");
        assert_eq!(c.to_string(), "ffffffffffffffffffffffffffffffff");
    }

    #[test]
    fn node_hash_ordering_and_hex_display() {
        let mut raw_a = [0x00; 32];
        raw_a[0] = 0x0a;
        raw_a[31] = 0xfe;
        let mut raw_b = raw_a;
        raw_b[31] = 0xff;
        let mut raw_c = [0x00; 32];
        raw_c[0] = 0x80;

        let a = NodeHash::from(raw_a);
        let b = NodeHash::new(raw_b);
        let c = NodeHash::new(raw_c);

        assert!(a < b);
        assert!(b < c);
        assert_eq!(a.as_bytes(), &raw_a);
        assert_eq!(
            a.to_string(),
            "0a000000000000000000000000000000000000000000000000000000000000fe"
        );
    }

    #[test]
    fn lamport_clock_tick_and_observe() {
        let mut clock = LamportClock::default();
        assert_eq!(clock.value(), 0);
        assert_eq!(clock.tick(), Ok(1));
        assert_eq!(clock.tick(), Ok(2));

        clock.observe(1);
        assert_eq!(clock.value(), 2);

        clock.observe(10);
        assert_eq!(clock.value(), 10);
        assert_eq!(clock.tick(), Ok(11));
    }

    #[test]
    fn lamport_clock_next_after_parents() {
        let mut clock = LamportClock::new(0);
        assert_eq!(clock.next_after_parents(&[]), Ok(1));
        assert_eq!(clock.value(), 1);

        assert_eq!(clock.next_after_parents(&[5, 2, 9]), Ok(10));
        assert_eq!(clock.value(), 10);

        assert_eq!(clock.next_after_parents(&[3, 4]), Ok(11));
        assert_eq!(clock.value(), 11);
    }

    #[test]
    fn lamport_clock_overflow_is_rejected_without_mutation() {
        let mut clock = LamportClock::new(u64::MAX);
        assert_eq!(clock.tick(), Err(VelmError::ClockOverflow));
        assert_eq!(clock.value(), u64::MAX);

        let mut low_clock = LamportClock::new(3);
        assert_eq!(
            low_clock.next_after_parents(&[1, u64::MAX]),
            Err(VelmError::ClockOverflow)
        );
        assert_eq!(low_clock.value(), 3);
    }
}
