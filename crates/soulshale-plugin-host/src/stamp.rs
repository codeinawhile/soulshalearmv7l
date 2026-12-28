//! Stamps that stand for data players choose, such as the names and texts of items.

use std::hash::{BuildHasher, Hash, RandomState};
use std::sync::LazyLock;

/// The key of every stamp of this process, the same on all threads. Nothing keeps a stamp
/// longer: a restart that keeps the players starts another process.
static KEY: LazyLock<RandomState> = LazyLock::new(RandomState::new);

/// The stamp of `value`: equal values have equal stamps. Different values share one only by a
/// chance of 1 in 2^64 for each pair, and nobody can look for such a pair without the key.
pub fn keyed(value: impl Hash) -> u64 {
    KEY.hash_one(value)
}
