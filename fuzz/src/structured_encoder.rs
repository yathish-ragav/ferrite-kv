use bytes::BytesMut;

use crate::{
    encoder_reference::{parse, reference},
    protocol::{Encoder, EncoderLimits, Response},
};

const NORMAL: EncoderLimits = EncoderLimits {
    max_response_bytes: 2_097_152,
    max_array_elements: 1024,
    max_nesting_depth: 8,
};
const SMALL: EncoderLimits = EncoderLimits {
    max_response_bytes: 96,
    max_array_elements: 4,
    max_nesting_depth: 3,
};

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> &'a [u8] {
        let (bytes, remaining) = self.0.split_at(len.min(self.0.len()));
        self.0 = remaining;
        bytes
    }

    fn byte(&mut self) -> u8 {
        self.take(1).first().copied().unwrap_or(0)
    }

    fn value(&mut self, budget: &mut usize, depth: usize) -> Response {
        *budget -= 1;
        match self.byte() % 8 {
            0 => Response::Null,
            1 => {
                let mut integer = [0; 8];
                let bytes = self.take(8);
                integer[..bytes.len()].copy_from_slice(bytes);
                Response::integer(i64::from_le_bytes(integer))
            }
            2 => Response::integer(if self.byte() % 2 == 0 {
                i64::MIN
            } else {
                i64::MAX
            }),
            kind @ (3..=5) => {
                let len = usize::from(u16::from_le_bytes([self.byte(), self.byte()]));
                let bytes = self.take(len).to_vec();
                match kind {
                    3 => Response::simple_string(bytes),
                    4 => Response::error(bytes),
                    _ => Response::bulk(bytes),
                }
            }
            6 if depth < 10 => {
                let count = usize::from(self.byte()).min(*budget);
                let mut values = Vec::new();
                for _ in 0..count {
                    if *budget == 0 {
                        break;
                    }
                    values.push(self.value(budget, depth + 1));
                }
                Response::array(values)
            }
            _ => Response::bulk(Vec::new()),
        }
    }
}

// Input format v1: limit byte, prefix length (low six bits), prefix bytes,
// then a bounded tree. Missing data becomes zero; consumption never rewinds.
pub fn check(data: &[u8]) {
    if data.len() > 65_536 {
        return;
    }
    let mut input = Input(data);
    let limits = if input.byte() % 2 == 0 { NORMAL } else { SMALL };
    let prefix_len = usize::from(input.byte() & 63);
    let prefix = input.take(prefix_len);
    let response = input.value(&mut 128, 0);
    let expected =
        reference(&response, limits, 0).filter(|bytes| bytes.len() <= limits.max_response_bytes);
    let mut output = BytesMut::from(prefix);
    let capacity = output.capacity();
    let pointer = output.as_ptr();
    let result = Encoder::new(limits).unwrap().encode(&response, &mut output);
    match (expected, result) {
        (Some(wire), Ok(())) => {
            assert_eq!(&output[..prefix.len()], prefix);
            assert_eq!(&output[prefix.len()..], wire);
            assert_eq!(
                parse(&output[prefix.len()..], limits).as_ref(),
                Some(&response)
            );
            assert!(output.len() - prefix.len() <= limits.max_response_bytes);
        }
        (None, Err(_)) => {
            assert_eq!(&output[..], prefix);
            assert_eq!(output.capacity(), capacity);
            assert_eq!(output.as_ptr(), pointer);
        }
        (expected, actual) => panic!(
            "encoder oracle mismatch: expected success={}, actual={actual:?}",
            expected.is_some()
        ),
    }
}
