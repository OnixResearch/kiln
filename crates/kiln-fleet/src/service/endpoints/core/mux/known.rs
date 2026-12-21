//! Known `/v1/*` path predicate for `405 Method Not Allowed` vs `404 Not Found`.

pub(super) fn has_v1_route_path(segments: &[&str]) -> bool {
    has_root_or_ops_path(segments) || has_resource_path(segments)
}

fn has_root_or_ops_path(segments: &[&str]) -> bool {
    matches!(
        segments,
        ["health"
            | "whoami"
            | "snapshot"
            | "watch"
            | "machines"
            | "windows"
            | "presence"
            | "fairness"
            | "repositories"
            | "version"
            | "claims"
            | "work"
            | "attempts"
            | "decisions"
            | "metrics"
            | "swarms"
            | "disruption-budgets"
            | "finalizers"
            | "tokens"
            | "approvals"
            | "projects",]
            | ["machines", "drift"]
            | ["projects", "enroll" | "remove" | "sync-cairns"]
            | [
                "cairn",
                "changes"
                    | "detail"
                    | "create"
                    | "artifact"
                    | "validate"
                    | "depend"
                    | "promote"
                    | "archive",
            ]
            | ["reconcile", "plan"]
            | ["workload-identity", "token"]
            | ["remediate", "plan" | "apply"]
            | ["config", "reload"]
            | ["compute", "scale", "plan" | "apply"]
            | [
                "merge-train",
                "status"
                    | "enqueue"
                    | "dequeue"
                    | "pause"
                    | "resume"
                    | "reorder"
                    | "flush"
                    | "derivation"
                    | "proof",
            ]
            | ["work", "admit"]
            | [
                "claims",
                "units" | "renew-session" | "release-session" | "liveness"
            ]
            | ["dispatch", "status" | "pause" | "resume"]
            | [
                "placement",
                "capabilities" | "split" | "move" | "guest-move",
            ]
            | ["slurm", "status" | "submit"]
            | ["slurm", "cairn-dag", "launch"]
            | ["hc", "connections"]
            | ["hc", "connections", "register" | "remove"]
            | ["fleet", "rollout", "status"]
            | ["fleet", "watchdog-probe"]
    )
}

fn has_resource_path(segments: &[&str]) -> bool {
    matches!(
        segments,
        ["tokens", _, "revoke"]
            | ["approvals", _, "approve"]
            | [
                "machines",
                _,
                "drain" | "spec" | "status" | "pause" | "resume" | "taints" | "forget",
            ]
            | ["machines", _, "windows"]
            | [
                "machines",
                _,
                "windows",
                _,
                "capture" | "send" | "keys" | "interrupt" | "control" | "stream",
            ]
            | [
                "machines",
                _,
                "windows",
                _,
                "control",
                "acquire" | "release",
            ]
            | [
                "work",
                _,
                "priority" | "reset-budget" | "promote-fleet" | "cancel",
            ]
            | ["finalizers", _, "confirm" | "force-clear"]
            | ["placement", "split" | "move" | "guest-move", _]
            | ["swarms", _]
            | [
                "swarms",
                _,
                "members" | "board" | "verdicts" | "watchdog" | "failover" | "graph",
            ]
            | [
                "claims",
                _,
                "renew" | "release" | "widen" | "narrow" | "touched"
            ]
            | ["slurm", "jobs", _]
            | ["slurm", "jobs", _, "cancel"]
            | [
                "attempts",
                _,
                "pane" | "prompt" | "interrupt" | "handoff" | "cancel",
            ]
            | ["decisions", _, "answer"]
    )
}
