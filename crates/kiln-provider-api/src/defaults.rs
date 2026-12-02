pub(crate) const fn none<T>() -> Option<T> {
    None
}

pub(crate) const fn vec<T>() -> Vec<T> {
    Vec::new()
}

pub(crate) const fn set<T>() -> std::collections::BTreeSet<T> {
    std::collections::BTreeSet::new()
}

pub(crate) const fn zero_u8() -> u8 {
    0
}

pub(crate) const fn false_flag() -> bool {
    false
}

pub(crate) const fn exact_whitespace() -> crate::spi::patch::WhitespaceMode {
    crate::spi::patch::WhitespaceMode::Exact
}
