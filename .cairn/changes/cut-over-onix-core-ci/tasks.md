## Implementation Tasks

- [ ] [serial] Add Kiln required aggregate check (`kiln/ci`) on pilot repositories and verify live PR + Merge Train gating. r[kiln.ci.cutover.single_writer]
- [ ] [serial] Drain legacy Buildbot/nixbot work, revoke legacy cache-signing/deploy credentials, and enable Kiln single-writer cache/effect authority. r[kiln.ci.cutover.single_writer]
- [ ] [serial] Switch `onix-core` branch protection from `buildbot/nix-build` to `kiln/ci` and deploy updated host modules via `onix-deploy <host>` from `onix-core` `main`. r[kiln.ci.cutover.single_writer]
