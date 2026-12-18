use super::Fault;
use super::config::{Distribution, Mix};

pub const KEY_COUNT: usize = 32_768;
pub const KEY_LEN: usize = 16;
pub const VALUE_LEN: usize = 256;
pub const BLOCK_LEN: usize = 20;
pub const SEQUENCE_LEN: usize = 163_840;
pub const SMOKE_OPERATIONS: usize = BLOCK_LEN * 2;

pub const PING: &[u8] = b"*1\r\n$4\r\nPING\r\n";
pub const DBSIZE: &[u8] = b"*1\r\n$6\r\nDBSIZE\r\n";
const GET_PREFIX: &[u8] = b"*2\r\n$3\r\nGET\r\n$16\r\n";
const SET_PREFIX: &[u8] = b"*3\r\n$3\r\nSET\r\n$16\r\n";
const VALUE_PREFIX: &[u8] = b"$256\r\n";
const GET_LEN: usize = GET_PREFIX.len() + KEY_LEN + 2;
const VALUE_START: usize = GET_LEN + VALUE_PREFIX.len();
const SET_LEN: usize = VALUE_START + VALUE_LEN + 2;
const GAMMA: u64 = 0x9e37_79b9_7f4a_7c15;
const OP_DOMAIN: u64 = 0x4f50_4552_4154_494f;
const KEY_DOMAIN: u64 = 0x4b45_5953_5452_4541;
pub const FINGERPRINT_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FINGERPRINT_PRIME: u64 = 0x0100_0000_01b3;
pub const VERSION: &str = "splitmix64-block20-v1";

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    Get = 0,
    Set = 1,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Set => "set",
        }
    }
}

#[repr(transparent)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Descriptor(u32);

impl Descriptor {
    pub fn new(op: Op, key: usize) -> Self {
        Self((u32::from(op as u8) << 16) | key as u32)
    }

    pub fn key(self) -> usize {
        (self.0 & 0xffff) as usize
    }

    pub fn op(self) -> Op {
        if self.0 >> 16 == 0 { Op::Get } else { Op::Set }
    }

    pub fn bytes(self) -> [u8; 4] {
        self.0.to_le_bytes()
    }
}

pub struct SplitMix64(pub u64);

impl SplitMix64 {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(GAMMA);
        mix64(self.0)
    }

    pub fn bounded(&mut self, bound: u64) -> u64 {
        let threshold = bound.wrapping_neg() % bound;
        loop {
            let sample = self.next();
            if sample >= threshold {
                return sample % bound;
            }
        }
    }
}

fn mix64(mut word: u64) -> u64 {
    word = (word ^ (word >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    word = (word ^ (word >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    word ^ (word >> 31)
}

pub fn stream_seeds(seed: u64, client: usize) -> (u64, u64) {
    let id = mix64((client as u64).wrapping_add(GAMMA));
    (mix64(seed ^ id ^ OP_DOMAIN), mix64(seed ^ id ^ KEY_DOMAIN))
}

fn select_key(rng: &mut SplitMix64, distribution: Distribution) -> usize {
    match distribution {
        Distribution::Uniform => rng.bounded(KEY_COUNT as u64) as usize,
        Distribution::Hot if rng.bounded(5) < 4 => 0,
        Distribution::Hot => 1 + rng.bounded((KEY_COUNT - 1) as u64) as usize,
    }
}

pub struct Sequence {
    descriptors: Vec<Descriptor>,
    pub fingerprint: u64,
}

impl Sequence {
    pub fn generate(
        seed: u64,
        client: usize,
        mix: Mix,
        distribution: Distribution,
        len: usize,
    ) -> Result<Self, Fault> {
        if !matches!(len, SEQUENCE_LEN | SMOKE_OPERATIONS) {
            return Err(Fault::Error("invalid_sequence_length"));
        }
        let (operations, keys) = stream_seeds(seed, client);
        let (mut operations, mut keys) = (SplitMix64(operations), SplitMix64(keys));
        let mut descriptors = reserved(len)?;
        let mut fingerprint = fingerprint_bytes(FINGERPRINT_OFFSET, b"exp002-descriptors-v1\0");
        for _ in 0..len / BLOCK_LEN {
            let mut block = [Op::Get; BLOCK_LEN];
            block[..mix.set_count()].fill(Op::Set);
            for i in (1..BLOCK_LEN).rev() {
                block.swap(i, operations.bounded((i + 1) as u64) as usize);
            }
            for op in block {
                let descriptor = Descriptor::new(op, select_key(&mut keys, distribution));
                fingerprint = fingerprint_bytes(fingerprint, &descriptor.bytes());
                descriptors.push(descriptor);
            }
        }
        Ok(Self {
            descriptors,
            fingerprint,
        })
    }

    pub fn at(&self, consumed: u64) -> Descriptor {
        self.descriptors[(consumed % self.len() as u64) as usize]
    }

    pub fn len(&self) -> usize {
        self.descriptors.len()
    }
}

pub fn fingerprint_bytes(fingerprint: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(fingerprint, |state, &byte| {
        (state ^ u64::from(byte)).wrapping_mul(FINGERPRINT_PRIME)
    })
}

pub fn key(index: usize) -> [u8; KEY_LEN] {
    let mut bytes = *b"k000000000000000";
    let mut index = index;
    for digit in bytes[1..].iter_mut().rev() {
        *digit = b'0' + (index % 10) as u8;
        index /= 10;
    }
    bytes
}

pub fn value(index: usize, variant: u8) -> [u8; VALUE_LEN] {
    let mut bytes = [0; VALUE_LEN];
    bytes[..8].copy_from_slice(&(index as u64).to_be_bytes());
    bytes[8] = variant;
    for (position, byte) in bytes.iter_mut().enumerate().skip(9) {
        *byte = (131 * index + 71 * usize::from(variant) + 17 * position) as u8;
    }
    bytes
}

struct Frames {
    get: [u8; GET_LEN],
    set: [[u8; SET_LEN]; 3],
}

pub struct Dataset(Vec<Frames>);

impl Dataset {
    pub fn prepare() -> Result<Self, Fault> {
        let mut frames = reserved(KEY_COUNT)?;
        for index in 0..KEY_COUNT {
            let key = key(index);
            let mut get = [0; GET_LEN];
            get[..GET_PREFIX.len()].copy_from_slice(GET_PREFIX);
            get[GET_PREFIX.len()..GET_LEN - 2].copy_from_slice(&key);
            get[GET_LEN - 2..].copy_from_slice(b"\r\n");
            let set = std::array::from_fn(|variant| {
                let mut frame = [0; SET_LEN];
                frame[..SET_PREFIX.len()].copy_from_slice(SET_PREFIX);
                frame[SET_PREFIX.len()..GET_LEN - 2].copy_from_slice(&key);
                frame[GET_LEN - 2..GET_LEN].copy_from_slice(b"\r\n");
                frame[GET_LEN..VALUE_START].copy_from_slice(VALUE_PREFIX);
                frame[VALUE_START..SET_LEN - 2].copy_from_slice(&value(index, variant as u8));
                frame[SET_LEN - 2..].copy_from_slice(b"\r\n");
                frame
            });
            frames.push(Frames { get, set });
        }
        Ok(Self(frames))
    }

    pub fn frame(&self, descriptor: Descriptor, variant: u8) -> &[u8] {
        let frames = &self.0[descriptor.key()];
        match descriptor.op() {
            Op::Get => &frames.get,
            Op::Set => &frames.set[usize::from(variant)],
        }
    }

    pub fn value(&self, key: usize, variant: u8) -> &[u8] {
        &self.0[key].set[usize::from(variant)][VALUE_START..SET_LEN - 2]
    }
}

pub fn reserved<T>(len: usize) -> Result<Vec<T>, Fault> {
    let mut values = Vec::new();
    values
        .try_reserve_exact(len)
        .map_err(|_| Fault::Error("allocation_failed"))?;
    Ok(values)
}
