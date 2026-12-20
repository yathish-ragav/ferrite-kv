use std::io::{Cursor, Write};

use super::{CodecError, Format, MAX_PAYLOAD_BYTES};

pub(crate) const MAX_BULK: usize = 1024 * 1024;
const MAX_KEYS: usize = 63;
const MAX_VICTIMS: usize = 16;

/// Canonical effects, with keys and values borrowed from the caller or
/// record buffer. DEL retains first-occurrence order.
#[derive(PartialEq, Eq)]
pub enum Effect<'a> {
    Set { key: &'a [u8], value: &'a [u8] },
    Del(Vec<&'a [u8]>),
    PexpireAt { key: &'a [u8], deadline: i64 },
}

impl Effect<'_> {
    pub(crate) fn validate(&self, time: u64) -> Result<(), CodecError> {
        encoding(self, time).map(|_| ())
    }
}

impl std::fmt::Debug for Effect<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Set { .. } => "SET",
            Self::Del(_) => "DEL",
            Self::PexpireAt { .. } => "PEXPIREAT",
        })
    }
}

/// Structural effects accepted by an explicitly selected AOF format.
#[derive(PartialEq, Eq)]
pub enum VersionedEffect<'a> {
    Legacy(Effect<'a>),
    EvictSet {
        victims: Vec<&'a [u8]>,
        key: &'a [u8],
        value: &'a [u8],
    },
}

impl std::fmt::Debug for VersionedEffect<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Legacy(effect) => effect.fmt(f),
            Self::EvictSet { .. } => f.write_str("EVICTSET"),
        }
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Set,
    Del(usize),
    Expire,
    EvictSet(usize),
}

impl Shape {
    fn opcode(self) -> &'static [u8] {
        match self {
            Self::Set => b"SET",
            Self::Del(_) => b"DEL",
            Self::Expire => b"PEXPIREAT",
            Self::EvictSet(_) => b"EVICTSET",
        }
    }

    fn args(self) -> usize {
        match self {
            Self::Set | Self::Expire => 2,
            Self::Del(count) => count,
            Self::EvictSet(victims) => victims + 2,
        }
    }

    fn prefix(self, buffer: &mut [u8; 32]) -> &[u8] {
        let mut cursor = Cursor::new(&mut buffer[..]);
        write!(
            cursor,
            "*{}\r\n${}\r\n",
            self.args() + 1,
            self.opcode().len()
        )
        .expect("bounded opcode header");
        cursor.write_all(self.opcode()).expect("bounded opcode");
        cursor
            .write_all(b"\r\n")
            .expect("bounded opcode terminator");
        let len = cursor.position() as usize;
        &buffer[..len]
    }
}

fn digits(n: usize) -> usize {
    if n == 0 { 1 } else { n.ilog10() as usize + 1 }
}

fn bulk_size(n: usize) -> usize {
    n + digits(n) + 5
}

fn validate_deadline(deadline: i64, time: u64) -> Result<(), CodecError> {
    let duration = u64::try_from(deadline)
        .ok()
        .and_then(|d| d.checked_sub(time));
    if duration.is_some_and(|d| d > 0 && d.is_multiple_of(1000)) {
        Ok(())
    } else {
        Err(CodecError::Timestamp)
    }
}

enum EncodingEffect<'e, 'a> {
    Legacy(&'e Effect<'a>),
    EvictSet {
        victims: &'e [&'a [u8]],
        key: &'a [u8],
        value: &'a [u8],
    },
}

pub(super) struct Encoding<'e, 'a> {
    effect: EncodingEffect<'e, 'a>,
    shape: Shape,
    len: usize,
}

impl Encoding<'_, '_> {
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// The caller has already reserved exactly the validated encoded length.
    pub(super) fn append_to(&self, bytes: &mut Vec<u8>) {
        bytes.extend_from_slice(self.shape.prefix(&mut [0; 32]));
        let mut bulk = |value: &[u8]| {
            write!(bytes, "${}\r\n", value.len()).expect("reserved buffer");
            bytes.extend_from_slice(value);
            bytes.extend_from_slice(b"\r\n");
        };
        match &self.effect {
            EncodingEffect::Legacy(Effect::Set { key, value }) => {
                bulk(key);
                bulk(value);
            }
            EncodingEffect::Legacy(Effect::Del(keys)) => {
                for key in keys {
                    bulk(key);
                }
            }
            EncodingEffect::Legacy(Effect::PexpireAt { key, deadline }) => {
                bulk(key);
                // Write the decimal directly into bounded stack storage.
                let mut number = [0; 19];
                let mut cursor = Cursor::new(&mut number[..]);
                write!(cursor, "{deadline}").expect("validated deadline");
                let n = cursor.position() as usize;
                bulk(&number[..n]);
            }
            EncodingEffect::EvictSet {
                victims,
                key,
                value,
            } => {
                for victim in *victims {
                    bulk(victim);
                }
                bulk(key);
                bulk(value);
            }
        }
    }
}

fn with_bulk(len: usize, n: usize) -> Result<usize, CodecError> {
    if n > MAX_BULK {
        return Err(CodecError::Length);
    }
    len.checked_add(bulk_size(n))
        .filter(|&total| total <= MAX_PAYLOAD_BYTES)
        .ok_or(CodecError::Length)
}

/// Bound the original batch before reducing duplicate and absent targets.
pub(crate) fn validate_del_bounds(keys: &[&[u8]]) -> Result<(), CodecError> {
    validate_batch_bounds(keys, b"DEL")
}

pub(super) fn validate_batch_bounds(keys: &[&[u8]], opcode: &[u8]) -> Result<(), CodecError> {
    if !(1..=MAX_KEYS).contains(&keys.len()) {
        return Err(CodecError::Effect);
    }
    let prefix = 3 + digits(keys.len() + 1) + bulk_size(opcode.len());
    keys.iter()
        .try_fold(prefix, |len, key| with_bulk(len, key.len()))?;
    Ok(())
}

pub(super) fn encoding<'e, 'a>(
    effect: &'e Effect<'a>,
    time: u64,
) -> Result<Encoding<'e, 'a>, CodecError> {
    let shape = match effect {
        Effect::Set { .. } => Shape::Set,
        Effect::Del(keys) if (1..=MAX_KEYS).contains(&keys.len()) => Shape::Del(keys.len()),
        Effect::Del(_) => return Err(CodecError::Effect),
        Effect::PexpireAt { deadline, .. } => {
            validate_deadline(*deadline, time)?;
            Shape::Expire
        }
    };
    let mut len = shape.prefix(&mut [0; 32]).len();
    let mut add = |n| {
        len = with_bulk(len, n)?;
        Ok(())
    };
    match effect {
        Effect::Set { key, value } => {
            add(key.len())?;
            add(value.len())?;
        }
        Effect::Del(keys) => {
            for (i, key) in keys.iter().enumerate() {
                add(key.len())?;
                if keys[..i].contains(key) {
                    return Err(CodecError::Effect);
                }
            }
        }
        Effect::PexpireAt { key, deadline } => {
            add(key.len())?;
            add((*deadline as u64).ilog10() as usize + 1)?;
        }
    }
    Ok(Encoding {
        effect: EncodingEffect::Legacy(effect),
        shape,
        len,
    })
}

/// Exact canonical size without allocating an effect or its payload.
pub(crate) fn set_payload_size(
    victims: &[&[u8]],
    key: &[u8],
    value_len: usize,
) -> Result<usize, CodecError> {
    if victims.len() > MAX_VICTIMS {
        return Err(CodecError::Effect);
    }
    let shape = if victims.is_empty() {
        Shape::Set
    } else {
        Shape::EvictSet(victims.len())
    };
    let mut len = shape.prefix(&mut [0; 32]).len();
    for (i, victim) in victims.iter().enumerate() {
        len = with_bulk(len, victim.len())?;
        if *victim == key || victims[..i].contains(victim) {
            return Err(CodecError::Effect);
        }
    }
    with_bulk(with_bulk(len, key.len())?, value_len)
}

pub(super) fn encoding_versioned<'e, 'a>(
    format: Format,
    effect: &'e VersionedEffect<'a>,
    time: u64,
) -> Result<Encoding<'e, 'a>, CodecError> {
    match effect {
        VersionedEffect::Legacy(effect) => encoding(effect, time),
        VersionedEffect::EvictSet {
            victims,
            key,
            value,
        } => {
            if format != Format::V2 || !(1..=MAX_VICTIMS).contains(&victims.len()) {
                return Err(CodecError::Effect);
            }
            let shape = Shape::EvictSet(victims.len());
            let len = set_payload_size(victims, key, value.len())?;
            Ok(Encoding {
                effect: EncodingEffect::EvictSet {
                    victims,
                    key,
                    value,
                },
                shape,
                len,
            })
        }
    }
}

pub fn encode_effect(effect: &Effect<'_>, time: u64) -> Result<Vec<u8>, CodecError> {
    encode_payload(encoding(effect, time)?)
}

pub fn encode_effect_versioned(
    format: Format,
    effect: &VersionedEffect<'_>,
    time: u64,
) -> Result<Vec<u8>, CodecError> {
    encode_payload(encoding_versioned(format, effect, time)?)
}

fn encode_payload(encoded: Encoding<'_, '_>) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(encoded.len())
        .map_err(|_| CodecError::Allocation)?;
    encoded.append_to(&mut bytes);
    Ok(bytes)
}

/// Inclusive range of canonical unsigned decimal values of an exact width
/// beginning with the available digits. All callers use at most 19 digits.
fn decimal_range(prefix: &[u8], width: usize) -> Option<(u64, u64)> {
    if prefix.len() > width || width == 0 || (width > 1 && prefix.first() == Some(&b'0')) {
        return None;
    }
    let value = prefix.iter().try_fold(0u64, |n, &b| {
        b.is_ascii_digit().then(|| n * 10 + u64::from(b - b'0'))
    })?;
    let scale = 10u64.pow((width - prefix.len()) as u32);
    let low = (value * scale).max(if width == 1 {
        0
    } else {
        10u64.pow((width - 1) as u32)
    });
    let high = (value * scale + scale - 1).min(10u64.pow(width as u32) - 1);
    (low <= high).then_some((low, high))
}

/// Can this many decimal bytes describe an admissible absolute deadline
/// extending the available digits? No database lookup is needed.
fn deadline_possible(prefix: &[u8], width: usize, time: u64) -> bool {
    let Some((lo, hi)) = decimal_range(prefix, width) else {
        return false;
    };
    let Some(first) = time.checked_add(1000) else {
        return false;
    };
    let low = lo.max(first);
    let high = hi.min(i64::MAX as u64);
    if low > high {
        return false;
    }
    let remainder = (low - time) % 1000;
    low.checked_add((1000 - remainder) % 1000)
        .is_some_and(|d| d <= high)
}

/// Try wire-size intervals for a free ordinary bulk. Decimal width
/// creates a one-byte gap at each power of ten.
fn any_bulk_range(min: usize, mut fits: impl FnMut(usize, usize) -> bool) -> bool {
    (1..=7).any(|width| {
        let (low, high) = decimal_range(b"", width).expect("valid width");
        let low = (low as usize).max(min);
        let high = (high as usize).min(MAX_BULK);
        low <= high && fits(bulk_size(low), bulk_size(high))
    })
}

/// Test whether a suffix of remaining ordinary bulks, or one final
/// deadline, can fill a wire-length interval exactly.
fn suffix_fits(
    shape: Shape,
    remaining: usize,
    empty_used: bool,
    time: u64,
    low: usize,
    high: usize,
) -> bool {
    let overlaps = |a, b| a <= high && low <= b;
    match remaining {
        0 => low == 0,
        1 if matches!(shape, Shape::Expire) => (1..=19).any(|width| {
            let size = bulk_size(width);
            overlaps(size, size) && deadline_possible(b"", width, time)
        }),
        1 => any_bulk_range(
            usize::from(matches!(shape, Shape::Del(_)) && empty_used),
            overlaps,
        ),
        n => {
            // Sums of two or more ordinary bulk sizes fill a continuous
            // interval: the first digit band is wider than each one-byte
            // gap, and adjacent bands overlap after addition. DEL and
            // EVICTSET permit at most one empty key. Even one-byte keys
            // have 256 choices, more than either shape's key count.
            let min = if matches!(shape, Shape::Del(_)) {
                n * bulk_size(1) - usize::from(!empty_used)
            } else if matches!(shape, Shape::EvictSet(_)) {
                // One unrestricted value and n-1 distinct keys remain.
                (n - 1) * bulk_size(1) + bulk_size(0) - usize::from(!empty_used)
            } else {
                n * bulk_size(0)
            };
            overlaps(min, n * bulk_size(MAX_BULK))
        }
    }
}

fn length_fits(
    shape: Shape,
    remaining: usize,
    empty_used: bool,
    time: u64,
    budget: usize,
    low: usize,
    high: usize,
) -> bool {
    if low > budget {
        return false;
    }
    suffix_fits(
        shape,
        remaining,
        empty_used,
        time,
        budget.saturating_sub(high),
        budget - low,
    )
}

/// Parse a bulk header, or check whether its incomplete prefix can fit.
/// The exact payload budget rules out prefixes that could only finish
/// beyond the enclosing record (including early completion).
fn bulk_length(
    input: &[u8],
    possible: impl Fn(usize, usize) -> bool,
) -> Result<Option<(usize, usize)>, CodecError> {
    if input.first().is_some_and(|&b| b != b'$') {
        return Err(CodecError::Effect);
    }
    let rest = input.get(1..).unwrap_or_default();
    // A canonical bulk length has at most seven digits. The CRLF must
    // therefore occur within nine bytes after '$'.
    if let Some(cr) = rest.iter().take(8).position(|&b| b == b'\r') {
        let (n, _) = decimal_range(&rest[..cr], cr).ok_or(CodecError::Effect)?;
        let n = usize::try_from(n).map_err(|_| CodecError::Length)?;
        if n > MAX_BULK || !possible(n, n) {
            return Err(CodecError::Effect);
        }
        return match rest.get(cr + 1) {
            Some(b'\n') => Ok(Some((n, cr + 3))),
            None => Ok(None),
            _ => Err(CodecError::Effect),
        };
    }
    if rest.len() > 7 {
        return Err(CodecError::Effect);
    }
    if (1..=7).any(|width| {
        decimal_range(rest, width).is_some_and(|(lo, hi)| {
            let hi = (hi as usize).min(MAX_BULK);
            lo as usize <= hi && possible(lo as usize, hi)
        })
    }) {
        Ok(None)
    } else {
        Err(CodecError::Effect)
    }
}

fn parse_args<'a>(
    shape: Shape,
    mut input: &'a [u8],
    mut budget: usize,
    time: u64,
) -> Result<Option<VersionedEffect<'a>>, CodecError> {
    let mut args: [&[u8]; MAX_KEYS] = [&[]; MAX_KEYS];
    let mut used_empty = false;
    let count = shape.args();
    for i in 0..count {
        let remaining = count - i - 1;
        let deadline = matches!(shape, Shape::Expire) && remaining == 0;
        let distinct = matches!(shape, Shape::Del(_))
            || (matches!(shape, Shape::EvictSet(_)) && remaining > 0);
        let possible = |lo: usize, hi: usize| {
            if deadline {
                return (lo.max(1)..=hi.min(19))
                    .any(|n| bulk_size(n) == budget && deadline_possible(b"", n, time));
            }
            // Split zero from nonzero for distinct keys so the suffix
            // cannot spend an empty key twice. Both intervals lie in one
            // decimal band.
            (lo == 0
                && !(distinct && used_empty)
                && length_fits(
                    shape,
                    remaining,
                    distinct || used_empty,
                    time,
                    budget,
                    bulk_size(0),
                    bulk_size(0),
                ))
                || (hi >= lo.max(1)
                    && length_fits(
                        shape,
                        remaining,
                        used_empty,
                        time,
                        budget,
                        bulk_size(lo.max(1)),
                        bulk_size(hi),
                    ))
        };
        let Some((len, header_len)) = bulk_length(input, possible)? else {
            return Ok(None);
        };
        let data_end = header_len + len;
        let end = data_end + 2;
        let data = &input[header_len..input.len().min(data_end)];
        if deadline && !deadline_possible(data, len, time) {
            return Err(CodecError::Timestamp);
        }
        if distinct && data.len() == len && args[..i].contains(&data) {
            return Err(CodecError::Effect);
        }
        if !b"\r\n".starts_with(&input[data_end.min(input.len())..end.min(input.len())]) {
            return Err(CodecError::Effect);
        }
        if input.len() < end {
            return Ok(None);
        }
        args[i] = data;
        used_empty |= data.is_empty();
        input = &input[end..];
        budget -= end;
    }
    if budget != 0 || !input.is_empty() {
        return Err(CodecError::Effect);
    }
    let effect = match shape {
        Shape::Set => Effect::Set {
            key: args[0],
            value: args[1],
        },
        Shape::Del(n) => {
            let mut keys = Vec::new();
            keys.try_reserve_exact(n)
                .map_err(|_| CodecError::Allocation)?;
            keys.extend_from_slice(&args[..n]);
            Effect::Del(keys)
        }
        Shape::EvictSet(n) => {
            let mut victims = Vec::new();
            victims
                .try_reserve_exact(n)
                .map_err(|_| CodecError::Allocation)?;
            victims.extend_from_slice(&args[..n]);
            return Ok(Some(VersionedEffect::EvictSet {
                victims,
                key: args[n],
                value: args[n + 1],
            }));
        }
        Shape::Expire => {
            let (d, _) = decimal_range(args[1], args[1].len()).ok_or(CodecError::Timestamp)?;
            Effect::PexpireAt {
                key: args[0],
                deadline: i64::try_from(d).map_err(|_| CodecError::Timestamp)?,
            }
        }
    };
    Ok(Some(VersionedEffect::Legacy(effect)))
}

/// Validate all available bytes against the canonical grammar and the
/// exact enclosing payload length. None means a possible proper prefix.
pub(super) fn inspect_payload_versioned(
    format: Format,
    input: &[u8],
    declared: usize,
    time: u64,
) -> Result<Option<VersionedEffect<'_>>, CodecError> {
    if !(1..=MAX_PAYLOAD_BYTES).contains(&declared) || input.len() > declared {
        return Err(CodecError::Length);
    }
    let shapes = [Shape::Set, Shape::Expire]
        .into_iter()
        .chain((1..=MAX_KEYS).map(Shape::Del))
        .chain(
            (1..=MAX_VICTIMS)
                .filter(|_| format == Format::V2)
                .map(Shape::EvictSet),
        );
    for shape in shapes {
        let mut fixed = [0; 32];
        let prefix = shape.prefix(&mut fixed);
        if declared < prefix.len() {
            continue;
        }
        if let Some(args) = input.strip_prefix(prefix) {
            // A full fixed prefix uniquely identifies the shape.
            return parse_args(shape, args, declared - prefix.len(), time);
        }
        if prefix.starts_with(input)
            && parse_args(shape, b"", declared - prefix.len(), time).is_ok()
        {
            return Ok(None);
        }
    }
    Err(CodecError::Effect)
}

pub(super) fn inspect_payload(
    input: &[u8],
    declared: usize,
    time: u64,
) -> Result<Option<Effect<'_>>, CodecError> {
    match inspect_payload_versioned(Format::V1, input, declared, time)? {
        Some(VersionedEffect::Legacy(effect)) => Ok(Some(effect)),
        Some(VersionedEffect::EvictSet { .. }) => Err(CodecError::Effect),
        None => Ok(None),
    }
}

pub fn decode_effect_versioned(
    format: Format,
    payload: &[u8],
    time: u64,
) -> Result<VersionedEffect<'_>, CodecError> {
    inspect_payload_versioned(format, payload, payload.len(), time)?.ok_or(CodecError::Effect)
}

pub fn decode_effect(payload: &[u8], time: u64) -> Result<Effect<'_>, CodecError> {
    inspect_payload(payload, payload.len(), time)?.ok_or(CodecError::Effect)
}
