use crate::protocol::DecoderLimits;

// The reference restarts at the beginning on every call. It recognizes the
// grammar with slices and standard decimal parsing, independently of cursors,
// retained arguments and the incremental state machine.
pub(crate) type Parsed = (usize, Vec<Vec<u8>>);
pub(crate) type Reference = Result<Option<Parsed>, ()>;

fn number(input: &[u8], prefix: u8, header_limit: usize) -> Result<Option<(usize, usize)>, ()> {
    let first_break = input
        .iter()
        .take(header_limit)
        .position(|b| matches!(b, b'\r' | b'\n'));
    let Some(end) = first_break else {
        return if input.len() >= header_limit {
            Err(())
        } else {
            Ok(None)
        };
    };
    if input[end] != b'\r' || end + 2 > header_limit {
        return Err(());
    }
    match input.get(end + 1) {
        None => return Ok(None),
        Some(b'\n') => {}
        _ => return Err(()),
    }
    let digits = input[..end].strip_prefix(&[prefix]).ok_or(())?;
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return Err(());
    }
    let value = std::str::from_utf8(digits)
        .map_err(|_| ())?
        .parse::<usize>()
        .map_err(|_| ())?;
    Ok(Some((end + 2, value)))
}

pub(crate) fn reference(input: &[u8], limits: DecoderLimits) -> Reference {
    let Some((mut offset, count)) = number(input, b'*', limits.max_header_bytes)? else {
        return Ok(None);
    };
    if offset > limits.max_frame_bytes || count > limits.max_arguments {
        return Err(());
    }
    let mut args = Vec::new();
    for _ in 0..count {
        let Some((header, length)) = number(&input[offset..], b'$', limits.max_header_bytes)?
        else {
            return Ok(None);
        };
        if length > limits.max_bulk_bytes {
            return Err(());
        }
        let start = offset.checked_add(header).ok_or(())?;
        let end = start.checked_add(length).ok_or(())?;
        offset = end.checked_add(2).ok_or(())?;
        if offset > limits.max_frame_bytes {
            return Err(());
        }
        for (index, expected) in [(end, b'\r'), (end + 1, b'\n')] {
            if input.get(index).is_some_and(|byte| *byte != expected) {
                return Err(());
            }
        }
        if input.len() < offset {
            return Ok(None);
        }
        args.push(input[start..end].to_vec());
    }
    Ok(Some((offset, args)))
}
