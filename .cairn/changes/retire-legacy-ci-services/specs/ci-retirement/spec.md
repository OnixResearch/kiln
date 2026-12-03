# Retire Legacy Ci Services Specification Delta

## Purpose

After the post-cutover rollback window closes cleanly, leaving Buildbot master/workers, nixbot services, legacy webhooks, timers, secrets, and firewall openings running adds operational drift and attack surface. Retirement must remove legacy CI invocations while preserving history, replacement GC roots, the Nix daemon, and Kiln's Nix adapter.

## ADDED Requirements

### Requirement: Complete legacy CI decommissioning while preserving Nix daemon and replacement roots

r[kiln.ci.retire.clean] Legacy Buildbot/nixbot services, webhooks, timers, secrets, and firewall openings MUST be removed only after verifying replacement Kiln GC roots and preserving the Nix daemon and `kiln-adapter-nix`.

#### Scenario: Post-retirement host runs Kiln CI cleanly with zero legacy Buildbot/nixbot processes

r[kiln.ci.retire.clean.scenario]
- GIVEN legacy Buildbot/nixbot units, webhooks, and secrets removed via `onix-deploy`
- WHEN a PR and nightly build run through Kiln
- THEN Kiln evaluates, realizes via Nix daemon, retains roots, and reports status with zero legacy services active
