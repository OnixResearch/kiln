# Cockpit GUI TypeScript DTO Contract (`contracts/cockpit-gui-dto`)

Deterministic Kamacite-aligned TypeScript DTO export generated from
`kiln-fleet-core` (`surface::frames`, `mantle_exec`, `rising_tide_gate`) under
`kamacite-preserves-packed-canonical-v2` for sibling consumer
`OnixResearch/kiln-cockpit-gui`.

- **Zero JS/TS/Node build dependencies in `OnixResearch/kiln`.**
- Regenerate: `nu contracts/cockpit-gui-dto/generate.nu`
- Drift gate (CI): `nu contracts/cockpit-gui-dto/generate.nu --check`
- Positive + negative drift tests: `nu contracts/cockpit-gui-dto/test_drift.nu`
