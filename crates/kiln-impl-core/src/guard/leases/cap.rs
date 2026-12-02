//! Immutable authority ceilings and attenuation checks.

use alloc::string::ToString;

/// The requested terms of one ceiling, before its generation and identity are
/// fixed.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CeilingTerms {
    /// Service audience the grant is valid for.
    pub audience: alloc::string::String,
    /// Project scope.
    pub project: alloc::string::String,
    /// Exact work scope, or the whole project when absent.
    pub work: Option<crate::types::ContentId>,
    /// Protected operations the grant may invoke.
    pub operations: alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
    /// Last valid instant, exclusive, in host seconds.
    pub not_after_s: u64,
    /// Further delegation hops permitted below a binding with this ceiling.
    pub max_depth: u8,
    /// Disclosure routes the grant may use.
    pub disclosure_routes: alloc::collections::BTreeSet<alloc::string::String>,
}

/// Immutable authority ceiling. A scope increase needs a new, independently
/// authorized ceiling and identity.
#[derive(Clone, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuthorityCeiling {
    /// BLAKE3 identity over every other field.
    pub identity: crate::types::ContentId,
    /// Service audience the grant is valid for.
    pub audience: alloc::string::String,
    /// Authority generation the ceiling was admitted under.
    pub generation: u64,
    /// Project scope.
    pub project: alloc::string::String,
    /// Exact work scope, or the whole project when absent.
    pub work: Option<crate::types::ContentId>,
    /// Protected operations the grant may invoke.
    pub operations: alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
    /// Last valid instant, exclusive, in host seconds.
    pub not_after_s: u64,
    /// Further delegation hops permitted below a binding with this ceiling.
    pub max_depth: u8,
    /// Disclosure routes the grant may use.
    pub disclosure_routes: alloc::collections::BTreeSet<alloc::string::String>,
}

impl AuthorityCeiling {
    /// Fix one ceiling's generation and identity.
    ///
    /// # Errors
    /// Returns a diagnostic for a zero generation, malformed text, an empty
    /// operation set, a zero lifetime, a depth above [`super::MAX_GRANT_DEPTH`] or too
    /// many disclosure routes.
    pub fn new(generation: u64, terms: CeilingTerms) -> crate::types::CoreResult<Self> {
        let view = CeilingView {
            audience: &terms.audience,
            generation,
            project: &terms.project,
            work: terms.work.as_ref(),
            operations: &terms.operations,
            not_after_s: terms.not_after_s,
            max_depth: terms.max_depth,
            disclosure_routes: &terms.disclosure_routes,
        };
        view.validate_bounds()?;
        let identity = crate::types::ContentId::from_blake3_hex(view.digest_hex())?;
        Ok(Self {
            identity,
            audience: terms.audience,
            generation,
            project: terms.project,
            work: terms.work,
            operations: terms.operations,
            not_after_s: terms.not_after_s,
            max_depth: terms.max_depth,
            disclosure_routes: terms.disclosure_routes,
        })
    }

    /// Revalidate bounds and recompute the identity of a ceiling that may have
    /// arrived through serde.
    ///
    /// # Errors
    /// Returns the bounds diagnostic, or `authority_ceiling_identity` when the
    /// identity does not recompute.
    pub fn validate(&self) -> crate::types::CoreResult<()> {
        self.view().validate_bounds()?;
        self.identity.validate()?;
        if self.identity.as_str() != self.view().digest_hex() {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_identity",
                "ceiling.identity",
                "authority ceiling identity does not recompute",
            ));
        }
        Ok(())
    }

    /// Whether this ceiling contains `other` in every attenuable dimension.
    #[must_use]
    pub fn covers(&self, other: &Self) -> bool {
        self.attenuation(other).is_none()
    }

    /// First dimension in which `child` is broader than this ceiling.
    pub(super) fn attenuation(&self, child: &Self) -> Option<super::vocab::LineageRefusal> {
        if child.audience != self.audience {
            return Some(super::vocab::LineageRefusal::WidenAudience);
        }
        let is_work_widened = match (&self.work, &child.work) {
            (Some(parent), Some(child)) => parent != child,
            (Some(_), None) => true,
            (None, _) => false,
        };
        if child.project != self.project
            || is_work_widened
            || !child.disclosure_routes.is_subset(&self.disclosure_routes)
        {
            return Some(super::vocab::LineageRefusal::WidenResource);
        }
        if !child.operations.is_subset(&self.operations) {
            return Some(super::vocab::LineageRefusal::WidenOperation);
        }
        if child.not_after_s > self.not_after_s {
            return Some(super::vocab::LineageRefusal::OutlivesParent);
        }
        if child.max_depth >= self.max_depth {
            return Some(super::vocab::LineageRefusal::DepthExceeded);
        }
        None
    }

    pub(super) fn view(&self) -> CeilingView<'_> {
        CeilingView {
            audience: &self.audience,
            generation: self.generation,
            project: &self.project,
            work: self.work.as_ref(),
            operations: &self.operations,
            not_after_s: self.not_after_s,
            max_depth: self.max_depth,
            disclosure_routes: &self.disclosure_routes,
        }
    }
}

/// Borrowed ceiling fields, so requested terms and retained ceilings share one
/// bounds check and one identity.
pub(super) struct CeilingView<'a> {
    audience: &'a str,
    generation: u64,
    project: &'a str,
    work: Option<&'a crate::types::ContentId>,
    operations: &'a alloc::collections::BTreeSet<kiln_ci_core::authority_types::ProtectedOperation>,
    not_after_s: u64,
    max_depth: u8,
    disclosure_routes: &'a alloc::collections::BTreeSet<alloc::string::String>,
}

impl CeilingView<'_> {
    fn validate_bounds(&self) -> crate::types::CoreResult<()> {
        super::vocab::text_field(
            "ceiling.audience",
            self.audience,
            kiln_ci_core::authority_types::MAX_AUTHORITY_FIELD_BYTES,
        )?;
        super::vocab::text_field(
            "ceiling.project",
            self.project,
            kiln_ci_core::authority_types::MAX_AUTHORITY_FIELD_BYTES,
        )?;
        if let Some(work) = self.work {
            work.validate()?;
        }
        if self.generation == 0 {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_generation",
                "ceiling.generation",
                "authority ceiling requires a non-zero generation",
            ));
        }
        if self.operations.is_empty() {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_operations",
                "ceiling.operations",
                "authority ceiling requires at least one operation",
            ));
        }
        if self.not_after_s == 0 {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_lifetime",
                "ceiling.not_after_s",
                "authority ceiling requires a bounded non-zero lifetime",
            ));
        }
        if self.max_depth > kiln_ci_core::authority_types::MAX_GRANT_DEPTH {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_depth",
                "ceiling.max_depth",
                "authority ceiling delegation depth exceeds the lineage bound",
            ));
        }
        if self.disclosure_routes.len() > super::vocab::MAX_DISCLOSURE_ROUTES {
            return Err(crate::types::Diagnostic::new(
                "authority_ceiling_routes",
                "ceiling.disclosure_routes",
                "authority ceiling names too many disclosure routes",
            ));
        }
        for route in self.disclosure_routes {
            super::vocab::text_field(
                "ceiling.disclosure_routes",
                route,
                kiln_ci_core::authority_types::MAX_AUTHORITY_FIELD_BYTES,
            )?;
        }
        Ok(())
    }

    pub(super) fn digest_hex(&self) -> alloc::string::String {
        let mut hasher = blake3::Hasher::new();
        hasher.update(super::vocab::CEILING_DOMAIN);
        super::vocab::put_text(&mut hasher, self.audience);
        super::vocab::put_u64(&mut hasher, self.generation);
        super::vocab::put_text(&mut hasher, self.project);
        super::vocab::put_optional_id(&mut hasher, self.work);
        super::vocab::put_u64(&mut hasher, self.operations.len() as u64);
        for operation in self.operations {
            super::vocab::put_text(&mut hasher, operation.basalt_operation());
        }
        super::vocab::put_u64(&mut hasher, self.not_after_s);
        hasher.update(&[self.max_depth]);
        super::vocab::put_u64(&mut hasher, self.disclosure_routes.len() as u64);
        for route in self.disclosure_routes {
            super::vocab::put_text(&mut hasher, route);
        }
        hasher.finalize().to_hex().to_string()
    }
}
