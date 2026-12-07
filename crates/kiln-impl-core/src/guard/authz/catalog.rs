//! Entry-point classification types, table validation, and holder role lookup.

/// Maximum bytes in one entry-point item name.
pub const MAX_ENTRY_ITEM_BYTES: usize = 128;
/// Maximum reviewed entry points.
pub const MAX_ENTRY_POINTS: usize = 512;

/// How one externally reachable entry point relates to protected authority.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryClass {
    /// Admits a fresh exact invocation of the operation before its effect.
    Protected(kiln_ci_core::authority_types::ProtectedOperation),
    /// Records or re-observes the outcome of an effect already admitted under
    /// the operation, bound to that effect's original identity. It never
    /// starts a new effect; where it adopts a provider outcome it presents a
    /// fresh invocation for the original effect identity.
    Reconcile(kiln_ci_core::authority_types::ProtectedOperation),
    /// Reads state only. It confers and consumes no authority.
    ObservationOnly,
    /// Operator-owned configuration, intake or ledger maintenance that the
    /// deployment authenticates outside implementation authority.
    OperatorConfig,
}

impl EntryClass {
    /// Stable redacted class label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Protected(_) => "protected",
            Self::Reconcile(_) => "reconcile",
            Self::ObservationOnly => "observation-only",
            Self::OperatorConfig => "operator-config",
        }
    }

    /// Operation the class names, if any.
    #[must_use]
    pub const fn operation(self) -> Option<kiln_ci_core::authority_types::ProtectedOperation> {
        match self {
            Self::Protected(operation) | Self::Reconcile(operation) => Some(operation),
            Self::ObservationOnly | Self::OperatorConfig => None,
        }
    }
}

/// One reviewed externally reachable entry point: an `Implementer` public
/// function, an implementer CLI subcommand, a fleet API route or a web control
/// route. An entry point that multiplexes several commands lists one row per
/// class it reaches, for example `admission_apply` admits claims, admits
/// dispatch requests and applies operator ledger configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EntryPoint {
    /// Repository path of the item.
    pub path: &'static str,
    /// Function name, subcommand or `METHOD route`.
    pub item: &'static str,
    /// Reviewed class.
    pub class: EntryClass,
}

// r[impl kiln.implementation.authority.coverage.entry_points]
/// Verify that an entry-point table is bounded, unique and covers every
/// protected operation at its reviewed owner.
///
/// # Errors
/// Returns a diagnostic for an empty or oversized table, an invalid path or
/// item, a duplicate `(path, item, class)` row, or a protected operation with
/// no `Protected` entry at its coverage owner path.
pub fn validate_entry_points(entries: &[EntryPoint]) -> crate::types::CoreResult<()> {
    if entries.is_empty() || entries.len() > MAX_ENTRY_POINTS {
        return Err(crate::types::Diagnostic::new(
            "authority_entry_points_bound",
            "entry_points",
            "entry-point table must be non-empty and bounded",
        ));
    }
    for (index, entry) in entries.iter().enumerate() {
        if entry.path.is_empty()
            || entry.path.len() > super::matrix::MAX_OWNER_PATH_BYTES
            || entry.path.trim() != entry.path
            || entry.item.is_empty()
            || entry.item.len() > MAX_ENTRY_ITEM_BYTES
            || entry.item.trim() != entry.item
        {
            return Err(crate::types::Diagnostic::new(
                "authority_entry_point_name",
                "entry_points.item",
                "entry point path and item must be bounded non-empty trimmed text",
            ));
        }
        if entries.iter().skip(index.saturating_add(1)).any(|other| {
            other.path == entry.path && other.item == entry.item && other.class == entry.class
        }) {
            return Err(crate::types::Diagnostic::new(
                "authority_entry_point_duplicate",
                "entry_points.item",
                "entry point row appears more than once",
            ));
        }
    }
    for operation in kiln_ci_core::authority_types::ProtectedOperation::ALL {
        let owner = super::matrix::coverage(operation).owner_path;
        if !entries
            .iter()
            .any(|entry| entry.path == owner && entry.class == EntryClass::Protected(operation))
        {
            return Err(crate::types::Diagnostic::new(
                "authority_entry_point_unowned",
                "entry_points.class",
                "every protected operation needs a protected entry at its owner path",
            ));
        }
    }
    Ok(())
}

// r[impl kiln.implementation.authority.selection.scenario.scoped]
/// Holder roles one reviewed entry point can sign for: the role of every
/// operation its `Protected` and `Reconcile` rows name. An entry point with no
/// such row loads no holder key.
#[must_use]
pub fn entry_point_roles(
    entries: &[EntryPoint],
    path: &str,
    item: &str,
) -> alloc::collections::BTreeSet<crate::guard::leases::GrantRole> {
    entries
        .iter()
        .filter(|entry| entry.path == path && entry.item == item)
        .filter_map(|entry| entry.class.operation())
        .map(crate::guard::leases::GrantRole::of)
        .collect()
}
