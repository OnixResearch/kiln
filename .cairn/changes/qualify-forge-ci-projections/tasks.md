## Implementation Tasks

- [ ] [serial] Model forge projection outbox keys, aggregate context reducer, and visibility-checked badge projection in `crates/kiln-core`. r[kiln.ci.forge.outbox] r[kiln.ci.forge.badges]
- [ ] [parallel] Qualify GitHub and Gitea webhook auth, SHA-to-candidate binding, and durable rate-limited outbox delivery in `kiln-adapter-github` and `kiln-adapter-gitea`. r[kiln.ci.forge.outbox]
- [ ] [parallel] Serve paginated matrix and visibility-aware SVG badge endpoints in `crates/kiln-web-service` and add replay/force-push/429/private-badge conformance tests. r[kiln.ci.forge.outbox] r[kiln.ci.forge.badges]
