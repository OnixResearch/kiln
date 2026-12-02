pub(super) mod parta;
pub(super) mod partb;
pub(super) mod rows;

const fn contains_id_param(path: &[u8]) -> bool {
    let mut rest = path;
    while let Some((&b0, t0)) = rest.split_first() {
        if b0 == b'{'
            && let Some((&b1, t1)) = t0.split_first()
            && b1 == b'i'
            && let Some((&b2, t2)) = t1.split_first()
            && b2 == b'd'
            && let Some((&b3, _)) = t2.split_first()
            && b3 == b'}'
        {
            return true;
        }
        rest = t0;
    }
    false
}

const fn verify_const_invariants() -> bool {
    if super::codes::FleetRpcId::ALL.len() != super::codes::FleetRpcId::COUNT {
        return false;
    }
    if rows::FLEET_RPC_SPECS.len() != super::codes::FleetRpcId::COUNT {
        return false;
    }
    let mut routes: &[super::codes::FleetRpcId] = &super::codes::FleetRpcId::ALL;
    let mut specs: &[crate::rpc_registry::FleetRpcSpec] = &rows::FLEET_RPC_SPECS;
    while let (Some((&route, next_routes)), Some((spec, next_specs))) =
        (routes.split_first(), specs.split_first())
    {
        let tag = route as u8;
        let is_found = parta::try_spec(tag).is_some() || partb::try_spec(tag).is_some();
        if !is_found {
            return false;
        }
        let expected = route.spec();
        if !super::ops::bytes_eq(expected.id.as_bytes(), spec.id.as_bytes()) {
            return false;
        }
        let has_id = contains_id_param(expected.path.as_bytes());
        let is_classified_id = !matches!(route.id_param_kind(), super::forms::IdParamKind::None);
        if has_id != is_classified_id {
            return false;
        }
        routes = next_routes;
        specs = next_specs;
    }
    true
}

const _: () = assert!(verify_const_invariants());
