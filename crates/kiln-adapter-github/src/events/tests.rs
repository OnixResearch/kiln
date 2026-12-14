use super::*;

// r[verify kiln.github.authentication]
// r[verify kiln.github.events]
// r[verify kiln.untrusted.policy]
// r[verify kiln.untrusted.policy.scenario.deny]
// r[verify kiln.untrusted.classification]
// r[verify kiln.github.replay]
// r[verify kiln.triggers.evaluate]
// r[verify kiln.triggers.replay]
kiln_forge_shell::define_forge_event_tests!(
    prefix: "github",
    admit_closed: |policy, headers, body, secret, max_bytes| {
        super::admit_event_with(
            policy,
            headers,
            body,
            secret,
            max_bytes,
            EventAdmission {
                closed_pull_requests: true,
            },
        )
    },
);
