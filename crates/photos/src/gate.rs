//! The budget of memory for what decodes pictures and videos.
//!
//! Decoding a picture takes many times its size (a 12 MP photo is 36 MB once decoded, a 108 MP one
//! ten times that) and several threads decode at once: on a small machine they would fill it. Each
//! job reserves what it expects to need from the pool of the process
//! ([`amana_shared_kernel::memory`], shared with everything else that is big) before it reads or
//! decodes anything, and waits until that much is free. A job bigger than the whole pool is let in
//! alone.

const MIB: u64 = 1024 * 1024;

/// What one job may ask at most: more is refused (a picture of that size is not worth the risk).
/// A little over half the memory objective, so that one job alone, the biggest, still leaves room
/// for the rest of the node; 640 MB without an objective.
pub(crate) fn largest() -> usize {
    amana_shared_kernel::memory::share(55, 128 * MIB, 2048 * MIB, 640 * MIB) as usize
}
