pub(crate) const fn none<T>() -> Option<T> {
    None
}

pub(crate) const fn set<T>() -> alloc::collections::BTreeSet<T> {
    alloc::collections::BTreeSet::new()
}

pub(crate) const fn map<K, V>() -> alloc::collections::BTreeMap<K, V> {
    alloc::collections::BTreeMap::new()
}

pub(crate) const fn zero_u64() -> u64 {
    0
}
