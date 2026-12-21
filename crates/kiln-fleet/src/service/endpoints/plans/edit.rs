//! Cairn change creation, artifact editing, validation, and dependency mutation endpoints.

impl crate::gateway::core::Service {
    pub(in crate::gateway) fn cairn_create(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnCreateRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let change = crate::cairn_lifecycle::create_change(
            &project,
            parsed.change_id.as_str(),
            &parsed.request,
            parsed.domain.as_deref(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let actor = principal.display_name();
        crate::log::info(
            "api.cairn_created",
            serde_json::json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": change.change_id,
            }),
        );
        Ok(crate::http::Response::new(
            201,
            serde_json::json!({
                "change": change,
                "outcome": "created",
            }),
        ))
    }

    pub(in crate::gateway) fn cairn_artifact(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnArtifactRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let artifact = super::wire_cairn_artifact_kind(parsed.artifact);
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let (change, content_blake3) = crate::cairn_lifecycle::update_artifact_cas(
            &project,
            parsed.change_id.as_str(),
            artifact,
            &parsed.content,
            parsed.expected_blake3.as_deref(),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        let actor = principal.display_name();
        crate::log::info(
            "api.cairn_artifact_updated",
            serde_json::json!({
                "actor": actor,
                "repository": project.repository,
                "change_id": change.change_id,
                "artifact": artifact,
                "stage": change.stage,
            }),
        );
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "change": change,
                "content_blake3": content_blake3,
                "outcome": "updated",
            }),
        ))
    }

    pub(in crate::gateway) fn cairn_validate(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnValidateRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let enrolled_projects = self
            .projects
            .list()
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let result = crate::cairn_lifecycle::validate_change_with_projects(
            &project,
            &enrolled_projects,
            parsed.change_id.as_str(),
            self.config.cairn_executable.as_deref(),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        Ok(crate::http::Response::new(200, serde_json::json!(result)))
    }

    pub(in crate::gateway) fn cairn_depend(
        &self,
        principal: &kiln_fleet_core::multi_user::PrincipalIdentity,
        body: &[u8],
    ) -> crate::gateway::core::Handled {
        let parsed: kiln_fleet_core::wire_types::CairnDependRequest =
            crate::gateway::core::diag::parse_body(body)?;
        self.authorize_principal(
            principal,
            kiln_fleet_core::tokens::ApiTokenAction::CairnWrite,
            Some(parsed.repository.as_str()),
        )?;
        let project = self
            .projects
            .get(parsed.repository.as_str())
            .map_err(crate::gateway::core::diag::mappers::project_error_response)?;
        let depends_on = crate::cairn_lifecycle::update_dependency(
            &project,
            parsed.change_id.as_str(),
            parsed.dependency.as_str(),
            super::wire_cairn_depend_action(parsed.action),
        )
        .map_err(crate::gateway::core::diag::mappers::cairn_error_response)?;
        Ok(crate::http::Response::new(
            200,
            serde_json::json!({
                "repository": project.repository,
                "change_id": parsed.change_id,
                "depends_on": depends_on,
            }),
        ))
    }
}
