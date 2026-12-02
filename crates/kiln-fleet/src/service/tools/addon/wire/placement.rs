//! Split/move/guest-move and swarm graph routes.

pub(super) fn handle(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    if let Some(route) = moves(name, arguments)? {
        return Ok(Some(route));
    }
    swarms(name, arguments)
}

fn moves(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_placement_capabilities" => super::json_get("/v1/placement/capabilities".to_owned()),
        "kiln_placement_split_plan" => {
            super::json_post("/v1/placement/split/plan".to_owned(), arguments.clone())
        }
        "kiln_placement_split_submit" => {
            super::json_post("/v1/placement/split".to_owned(), arguments.clone())
        }
        "kiln_placement_split_status" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "placement")?,
                "placement",
            )?;
            super::json_get(format!("/v1/placement/split/{id}"))
        }
        "kiln_placement_move_plan" => {
            super::json_post("/v1/placement/move/plan".to_owned(), arguments.clone())
        }
        "kiln_placement_move_submit" => {
            super::json_post("/v1/placement/move".to_owned(), arguments.clone())
        }
        "kiln_placement_move_status" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "move_id")?,
                "move_id",
            )?;
            super::json_get(format!("/v1/placement/move/{id}"))
        }
        "kiln_placement_guest_move_overview" => {
            super::json_get("/v1/placement/guest-move".to_owned())
        }
        "kiln_placement_guest_move_plan" => super::json_post(
            "/v1/placement/guest-move/plan".to_owned(),
            arguments.clone(),
        ),
        "kiln_placement_guest_move_submit" => {
            super::json_post("/v1/placement/guest-move".to_owned(), arguments.clone())
        }
        "kiln_placement_guest_move_status" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "move_id")?,
                "move_id",
            )?;
            super::json_get(format!("/v1/placement/guest-move/{id}"))
        }
        _ => Ok(None),
    }
}

fn swarms(
    name: &str,
    arguments: &serde_json::Value,
) -> Result<Option<super::super::DispatchRoute>, String> {
    match name {
        "kiln_swarms" => super::json_get("/v1/swarms".to_owned()),
        "kiln_swarm_graph" => {
            let id = super::super::check::hex_identity(
                super::super::check::req_str(arguments, name, "swarm")?,
                "swarm",
            )?;
            let mut query = Vec::with_capacity(1);
            if let Some(format) = super::super::check::opt_str(arguments, "format") {
                query.push(("format", format.to_owned()));
            }
            super::json_get(super::super::check::append_query(
                &format!("/v1/swarms/{id}/graph"),
                &query,
            ))
        }
        _ => Ok(None),
    }
}
