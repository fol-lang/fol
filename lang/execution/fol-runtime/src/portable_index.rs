#[inline(always)]
pub(crate) fn checked_index(index: i64, len: usize) -> Option<usize> {
    #[cfg(target_pointer_width = "64")]
    {
        let idx = index as usize;
        if idx < len {
            Some(idx)
        } else {
            None
        }
    }
    #[cfg(not(target_pointer_width = "64"))]
    {
        usize::try_from(index).ok().filter(|value| *value < len)
    }
}

#[inline]
pub fn slice_bound(bound: i64, len: usize) -> usize {
    if bound < 0 {
        len.saturating_sub(usize::try_from(bound.unsigned_abs()).unwrap_or(usize::MAX))
    } else {
        len.min(usize::try_from(bound).unwrap_or(usize::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::{checked_index, slice_bound};

    #[test]
    fn width_and_extreme_bounds_do_not_alias() {
        assert_eq!(checked_index(1 << 32, 8), None);
        assert_eq!(checked_index(-1, 8), None);
        assert_eq!(checked_index(7, 8), Some(7));
        assert_eq!(slice_bound(1 << 32, 8), 8);
        assert_eq!(slice_bound(i64::MIN, 8), 0);
        assert_eq!(slice_bound(-1, 8), 7);
    }
}
