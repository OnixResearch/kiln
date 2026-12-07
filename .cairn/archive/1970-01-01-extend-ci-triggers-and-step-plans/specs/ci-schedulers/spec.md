# Extend Ci Triggers And Step Plans Specification Delta

## Purpose

Classic Buildbot excels at flexible scheduling (SingleBranch, AnyBranch, ChangeFilter, Periodic/Nightly cron, Dependent/Triggerable, typed ForceScheduler, Try builds) and multi-step build factories. Kiln already has durable trigger starts and PR/ref supersession (`supersede-trigger-runs`), and needs typed Nickel-compiled scheduler rules and step DAGs without introducing a Python config layer or mutable global property bags.

## ADDED Requirements

### Requirement: Typed Nickel-compiled scheduler taxonomy with deduplicated starts

r[kiln.ci.sched.taxonomy] Kiln MUST admit SingleBranch, AnyBranch, ChangeFilter, Periodic/Nightly (with explicit timezone and missed-tick policy), Dependent, schema-checked Force, and immutable-base Try triggers into one deduplicated start path.

#### Scenario: Missed nightly and duplicate poll/webhook deliveries converge without duplicate starts

r[kiln.ci.sched.taxonomy.scenario]
- GIVEN duplicate webhook and poller deliveries for the same revision plus a missed nightly window
- WHEN scheduler admission evaluates them
- THEN exactly one logical start is admitted per dedup key

### Requirement: Try and fork runs are stripped of publish and production effect authority

r[kiln.ci.sched.try_isolation] Try and untrusted fork runs MUST be admitted with a non-privileged capability tier that cannot obtain publish credentials or authorize production effects.

#### Scenario: Try build cannot authorize deploy or cache publish

r[kiln.ci.sched.try_isolation.scenario]
- GIVEN a `Try` trigger with an immutable base and patch digest
- WHEN step admission checks effect/publish steps
- THEN publish credentials and production effects are denied before execution
