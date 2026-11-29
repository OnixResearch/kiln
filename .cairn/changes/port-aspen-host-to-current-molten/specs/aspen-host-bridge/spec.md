## ADDED Requirements

### Requirement: Host cohort names the linked Aspen revision

r[kiln.aspen_host.cohort.linked]
The Aspen host's admitted runtime profile, adapter constants, producer fixtures and qualification receipts MUST name the Molten revision the host binary actually links. A revision bump MUST NOT land while any of them still names the previous revision.

#### Scenario: Ported host admits its own revision

r[kiln.aspen_host.cohort.linked.scenario.admitted]
- GIVEN the host built against the selected Molten revision
- WHEN startup admits the Aspen profile
- THEN the profile's revision MUST equal the linked revision

#### Scenario: Stale profile is refused

r[kiln.aspen_host.cohort.linked.scenario.stale]
- GIVEN a profile naming a different Molten revision than the linked one
- WHEN startup admission runs
- THEN it MUST refuse before binding the service
