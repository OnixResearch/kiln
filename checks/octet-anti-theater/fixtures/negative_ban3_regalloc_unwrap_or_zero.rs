// Negative fixture for Ban 3: silent .unwrap_or(0) fallback in compiler register/stack tables.
use std::collections::BTreeMap;

pub fn bad_reg_lookup(reg_table: &BTreeMap<u32, u32>, vreg: u32) -> u32 {
    reg_table.get(&vreg).copied().unwrap_or(0)
}
