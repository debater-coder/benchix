//! Heap allocator implementations
pub mod bump;
pub mod linked_list;

/// Adapted from: <https://os.phil-opp.com/allocator-designs/#implementing-globalalloc>
/// Align the given address `addr` upwards to alignment `align`.
///
/// Requires that `align` is a power of two.
pub fn align_up(addr: usize, align: usize) -> Result<usize, ()> {
    Ok((addr.checked_add(align - 1).ok_or(())?) & !(align - 1))
}
