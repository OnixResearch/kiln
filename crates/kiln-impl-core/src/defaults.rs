pub(crate) const fn none<T>() -> Option<T> {
    None
}

pub(crate) const fn vec<T>() -> alloc::vec::Vec<T> {
    alloc::vec::Vec::new()
}

pub(crate) const fn set<T>() -> alloc::collections::BTreeSet<T> {
    alloc::collections::BTreeSet::new()
}

pub(crate) const fn map<K, V>() -> alloc::collections::BTreeMap<K, V> {
    alloc::collections::BTreeMap::new()
}

pub(crate) const fn zero_u32() -> u32 {
    0
}

pub(crate) const fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

pub(crate) const fn zero_u64() -> u64 {
    0
}

pub(crate) const fn false_flag() -> bool {
    false
}

pub(crate) const fn is_false(value: &bool) -> bool {
    !*value
}
