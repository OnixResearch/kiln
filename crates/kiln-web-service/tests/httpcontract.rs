// r[impl kiln.web.http_contract]
// r[verify kiln.web.http_contract]

#[path = "httpcontract/harness.rs"]
mod harness;
#[path = "httpcontract/mock.rs"]
mod mock;
#[path = "httpcontract/reply.rs"]
mod reply;
#[path = "httpcontract/rules.rs"]
mod rules;
#[path = "httpcontract/suite/mod.rs"]
mod suite;
#[path = "httpcontract/wire/mod.rs"]
mod wire;
