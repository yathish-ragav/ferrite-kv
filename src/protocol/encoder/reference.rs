use crate::protocol::{EncoderLimits, Response};

// Independent whole-value representation. The bounded test inputs permit
// building the expected wire before comparing its size to the policy.
pub(crate) fn reference(
    response: &Response,
    limits: EncoderLimits,
    depth: usize,
) -> Option<Vec<u8>> {
    let (prefix, body) = match response {
        Response::SimpleString(s) | Response::Error(s) => {
            if s.contains(&b'\r') || s.contains(&b'\n') {
                return None;
            }
            (
                if matches!(response, Response::Error(_)) {
                    b'-'
                } else {
                    b'+'
                },
                s.to_vec(),
            )
        }
        Response::Integer(n) => (b':', format!("{n}").into_bytes()),
        Response::Null => return Some(b"$-1\r\n".to_vec()),
        Response::Bulk(s) => {
            return Some([format!("${}\r\n", s.len()).as_bytes(), s, b"\r\n"].concat());
        }
        Response::Array(items) => {
            if depth == limits.max_nesting_depth || items.len() > limits.max_array_elements {
                return None;
            }
            let mut wire = format!("*{}\r\n", items.len()).into_bytes();
            for item in items {
                wire.extend(reference(item, limits, depth + 1)?);
            }
            return Some(wire);
        }
    };
    Some([&[prefix], body.as_slice(), b"\r\n"].concat())
}

// Bounded independent response reader. It recognizes all six response types,
// and rejects a suffix, invalid line, excess nesting or excessive declarations.
fn read_value(
    input: &mut &[u8],
    limits: EncoderLimits,
    depth: usize,
    budget: &mut usize,
) -> Option<Response> {
    *budget = budget.checked_sub(1)?;
    let (tag, rest) = input.split_first()?;
    let end = rest.iter().position(|b| matches!(b, b'\r' | b'\n'))?;
    if rest.get(end..end + 2)? != b"\r\n" {
        return None;
    }
    let line = &rest[..end];
    *input = &rest[end + 2..];
    let decimal = || std::str::from_utf8(line).ok()?.parse::<usize>().ok();
    Some(match tag {
        b'+' => Response::simple_string(line.to_vec()),
        b'-' => Response::error(line.to_vec()),
        b':' => Response::integer(std::str::from_utf8(line).ok()?.parse().ok()?),
        b'$' if line == b"-1" => Response::Null,
        b'$' => {
            let len = decimal()?;
            let end = len.checked_add(2)?;
            if input.get(len..end)? != b"\r\n" {
                return None;
            }
            let value = Response::bulk(input[..len].to_vec());
            *input = &input[end..];
            value
        }
        b'*' => {
            let count = decimal()?;
            if depth >= limits.max_nesting_depth
                || count > limits.max_array_elements
                || count > *budget
            {
                return None;
            }
            let mut values = Vec::new();
            for _ in 0..count {
                values.push(read_value(input, limits, depth + 1, budget)?);
            }
            Response::array(values)
        }
        _ => return None,
    })
}

pub(crate) fn parse(wire: &[u8], limits: EncoderLimits) -> Option<Response> {
    if wire.len() > limits.max_response_bytes {
        return None;
    }
    let mut input = wire;
    // Every response node has at least three wire bytes. Bound total work by
    // the supplied bytes as well as the array and recursion limits.
    let mut budget = wire.len() / 3;
    let result = read_value(&mut input, limits, 0, &mut budget)?;
    input.is_empty().then_some(result)
}
