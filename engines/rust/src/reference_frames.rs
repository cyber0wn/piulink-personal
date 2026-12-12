/// Returns None when the caller needs an IDR, Some(true) when the next picture
/// must confirm recovery, and Some(false) for an already invalidated range.
pub fn invalidate_references(
    first: u64,
    last: u64,
    encoded: u64,
    dpb: u32,
    previous: &mut (u64, u64),
    mut invalidate: impl FnMut(u64) -> bool,
) -> Option<bool> {
    if first > last || last == 0 {
        return None;
    }
    if previous.1 != 0 && first >= previous.0 && last <= previous.1 {
        return Some(false);
    }
    let span = encoded.checked_sub(first)?;
    if dpb <= 1 || span >= u64::from(dpb - 1) {
        return None;
    }
    for timestamp in first..=encoded {
        if !invalidate(timestamp) {
            return None;
        }
    }
    *previous = (first, encoded);
    Some(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_range_requests_idr_instead_of_matching_fresh_previous_sentinel() {
        let mut prev = (0, 0);
        assert_eq!(invalidate_references(0, 0, 10, 4, &mut prev, |_| true), None);
        assert_eq!(prev, (0, 0));
        assert_eq!(invalidate_references(9, 10, 10, 4, &mut prev, |_| true), Some(true));
        assert_eq!(prev, (9, 10));
        assert_eq!(invalidate_references(9, 10, 11, 4, &mut prev, |_| true), Some(false));
        assert_eq!(invalidate_references(0, 0, 11, 4, &mut prev, |_| true), None);
    }
}
