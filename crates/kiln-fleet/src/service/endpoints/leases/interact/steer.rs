//! Workload split placement, queued move, and guest move endpoint wrappers.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn placement_admission(
        &self,
        machine: &str,
        request: &crate::http::Request,
    ) -> Result<(), crate::gateway::core::ReplyErr> {
        self.operator(machine)?;
        if request.query.is_some() {
            return Err(crate::gateway::core::err_reply(
                400,
                "fleet_query",
                "placement does not accept query parameters",
            ));
        }
        Ok(())
    }

    pub(in crate::gateway) fn placement_capabilities(
        &self,
        machine: &str,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!(crate::dispatch::placement::capabilities(self)),
        ))
    }

    // r[impl kiln.sdlc.workload_placement]
    pub(in crate::gateway) fn placement_preview(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/split/plan")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let plan = crate::dispatch::placement::preview(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "plan": plan }),
        ))
    }

    pub(in crate::gateway) fn placement_submit(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/split")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let placement = crate::dispatch::placement::submit(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            202,
            serde_json::json!({ "placement": placement }),
        ))
    }

    pub(in crate::gateway) fn placement_status(
        &self,
        machine: &str,
        request: &crate::http::Request,
        id: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let identity = crate::gateway::core::diag::path_identity(id)?;
        let mut pool = self.open("GET /v1/placement/split/{id}")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let placement = crate::dispatch::placement::status(self, implementer, &identity, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "placement": placement }),
        ))
    }

    // r[impl kiln.sdlc.queued_workload_move]
    pub(in crate::gateway) fn move_preview(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/move/plan")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let plan = crate::dispatch::placement::preview_move(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "plan": plan }),
        ))
    }

    pub(in crate::gateway) fn move_submit(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/move")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let placement = crate::dispatch::placement::submit_move(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            202,
            serde_json::json!({ "placement": placement }),
        ))
    }

    pub(in crate::gateway) fn move_status(
        &self,
        machine: &str,
        request: &crate::http::Request,
        id: &str,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let id = crate::gateway::core::diag::path_identity(id)?;
        let mut pool = self.open("GET /v1/placement/move/{id}")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let placement = crate::dispatch::placement::status_move(implementer, &id, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "placement": placement }),
        ))
    }

    // r[impl kiln.sdlc.guest_move]
    pub(in crate::gateway) fn guest_move_overview(
        &self,
        machine: &str,
        request: &crate::http::Request,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let _pool = self.open("GET /v1/placement/guest-move")?;
        let overview = crate::guest_move::guest_move_overview(self)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(200, serde_json::json!(overview)))
    }

    pub(in crate::gateway) fn guest_move_preview(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/guest-move/plan")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let plan = crate::guest_move::preview_guest_move(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "plan": plan }),
        ))
    }

    pub(in crate::gateway) fn guest_move_submit(
        &self,
        machine: &str,
        request: &crate::http::Request,
        now_ms: u64,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let body = crate::gateway::core::diag::parse_body(&request.body)?;
        let mut pool = self.open("POST /v1/placement/guest-move")?;
        let implementer = crate::gateway::core::checked_out_mut(&mut pool)?;
        let guest_move = crate::guest_move::submit_guest_move(self, implementer, body, now_ms)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            202,
            serde_json::json!({ "guest_move": guest_move }),
        ))
    }

    pub(in crate::gateway) fn guest_move_status(
        &self,
        machine: &str,
        request: &crate::http::Request,
        id: &str,
    ) -> crate::gateway::core::Handled {
        self.placement_admission(machine, request)?;
        let id = crate::gateway::core::diag::path_identity(id)?;
        let _pool = self.open("GET /v1/placement/guest-move/{id}")?;
        let guest_move = crate::guest_move::guest_move_status(self, &id)
            .map_err(|error| crate::gateway::core::diag::store_error(&error))?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({ "guest_move": guest_move }),
        ))
    }
}
