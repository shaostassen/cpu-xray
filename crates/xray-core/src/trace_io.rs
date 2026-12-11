use alloc::vec::Vec;

use crate::{EventKind, RefusalReason, TraceEvent};

pub const TRACE_MAGIC: &[u8; 8] = b"XRAYTR01";
pub const TRACE_HEADER_BYTES: usize = 16;
pub const TRACE_RECORD_BYTES: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceDecodeError {
    TruncatedHeader,
    BadMagic,
    UnsupportedVersion(u32),
    UnalignedPayload,
    InvalidTag(u8),
}

impl From<TraceDecodeError> for RefusalReason {
    fn from(_: TraceDecodeError) -> Self {
        Self::InvalidProfile
    }
}

/// Encodes `events` into the fixed 24-byte-per-record `XRAYTR01` little-endian binary format.
#[must_use]
pub fn encode_trace(events: &[TraceEvent]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(TRACE_HEADER_BYTES + events.len() * TRACE_RECORD_BYTES);
    buf.extend_from_slice(TRACE_MAGIC);
    buf.extend_from_slice(&1u32.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());

    for &ev in events {
        let (tag, aux_u8, compute_cycles, addr_or_target) = match ev.kind {
            EventKind::Load { addr, size } => (0u8, size, 0u16, addr),
            EventKind::DependentLoad { addr, size } => (1u8, size, 0u16, addr),
            EventKind::Store { addr, size } => (2u8, size, 0u16, addr),
            EventKind::Branch { target, taken, .. } => (3u8, u8::from(taken), 0u16, target),
            EventKind::Compute { cycles } => (4u8, 0u8, cycles, 0u64),
        };
        buf.push(ev.core_id);
        buf.push(tag);
        buf.push(aux_u8);
        buf.push(0u8);
        buf.extend_from_slice(&compute_cycles.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&ev.pc.to_le_bytes());
        buf.extend_from_slice(&addr_or_target.to_le_bytes());
    }
    buf
}

/// Decodes a `XRAYTR01` binary trace buffer into `TraceEvent`s without OS I/O.
pub fn decode_trace(bytes: &[u8]) -> Result<Vec<TraceEvent>, TraceDecodeError> {
    if bytes.len() < TRACE_HEADER_BYTES {
        return Err(TraceDecodeError::TruncatedHeader);
    }
    if &bytes[0..8] != TRACE_MAGIC {
        return Err(TraceDecodeError::BadMagic);
    }
    let version = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
    if version != 1 {
        return Err(TraceDecodeError::UnsupportedVersion(version));
    }

    let payload = &bytes[TRACE_HEADER_BYTES..];
    if !payload.len().is_multiple_of(TRACE_RECORD_BYTES) {
        return Err(TraceDecodeError::UnalignedPayload);
    }

    let mut events = Vec::with_capacity(payload.len() / TRACE_RECORD_BYTES);
    for rec in payload.chunks_exact(TRACE_RECORD_BYTES) {
        let core_id = rec[0];
        let tag = rec[1];
        let aux_u8 = rec[2];
        let compute_cycles = u16::from_le_bytes([rec[4], rec[5]]);
        let pc = u64::from_le_bytes(rec[8..16].try_into().expect("8 bytes"));
        let addr_or_target = u64::from_le_bytes(rec[16..24].try_into().expect("8 bytes"));

        let kind = match tag {
            0 => EventKind::Load {
                addr: addr_or_target,
                size: aux_u8,
            },
            1 => EventKind::DependentLoad {
                addr: addr_or_target,
                size: aux_u8,
            },
            2 => EventKind::Store {
                addr: addr_or_target,
                size: aux_u8,
            },
            3 => EventKind::Branch {
                pc,
                target: addr_or_target,
                taken: aux_u8 != 0,
            },
            4 => EventKind::Compute {
                cycles: compute_cycles,
            },
            other => return Err(TraceDecodeError::InvalidTag(other)),
        };

        events.push(TraceEvent { core_id, pc, kind });
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn binary_trace_round_trips_all_event_variants() {
        let input = vec![
            TraceEvent {
                core_id: 0,
                pc: 0x10_0010,
                kind: EventKind::Load { addr: 0xdead_beef, size: 8 },
            },
            TraceEvent {
                core_id: 1,
                pc: 0x10_0020,
                kind: EventKind::DependentLoad { addr: 0xcafe_babe, size: 8 },
            },
            TraceEvent {
                core_id: 2,
                pc: 0x10_0030,
                kind: EventKind::Store { addr: 0x40_0040, size: 4 },
            },
            TraceEvent {
                core_id: 0,
                pc: 0x10_0040,
                kind: EventKind::Branch { pc: 0x10_0040, target: 0x10_0080, taken: true },
            },
            TraceEvent {
                core_id: 3,
                pc: 0x10_0050,
                kind: EventKind::Compute { cycles: 17 },
            },
        ];

        let encoded = encode_trace(&input);
        assert_eq!(encoded.len(), TRACE_HEADER_BYTES + input.len() * TRACE_RECORD_BYTES);
        let decoded = decode_trace(&encoded).expect("valid trace");
        assert_eq!(decoded, input);
    }

    #[test]
    fn corrupt_magic_and_bad_tag_are_rejected() {
        assert_eq!(decode_trace(b"short"), Err(TraceDecodeError::TruncatedHeader));
        let mut bad = encode_trace(&[TraceEvent {
            core_id: 0,
            pc: 0,
            kind: EventKind::Compute { cycles: 1 },
        }]);
        bad[0] = b'Z';
        assert_eq!(decode_trace(&bad), Err(TraceDecodeError::BadMagic));
        bad[0] = b'X';
        bad[TRACE_HEADER_BYTES + 1] = 99;
        assert_eq!(decode_trace(&bad), Err(TraceDecodeError::InvalidTag(99)));
    }
}
