//! Sub-dispatch helper for merge-train mutation routes.

impl crate::gateway::core::Service {
    pub(super) fn d_rail_post(
        &self,
        segments: &[&str],
        c: &super::DispatchCtx<'_>,
    ) -> crate::gateway::core::Handled {
        match segments.get(1).copied() {
            Some("enqueue") => self.d_merge_train_enqueue(c),
            Some("dequeue") => self.d_merge_train_dequeue(c),
            Some("pause") => self.d_merge_train_pause(c),
            Some("resume") => self.d_merge_train_resume(c),
            Some("reorder") => self.d_merge_train_reorder(c),
            Some("flush") => self.d_merge_train_flush(c),
            Some("derivation") => self.d_merge_train_attach_derivation(c),
            Some("proof") => self.d_merge_train_record_proof(c),
            Some(_) | None => Err(super::replicated::no_route()),
        }
    }
}
