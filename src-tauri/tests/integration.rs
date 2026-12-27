//! Unified integration test entry for `pinex`.

#[path = "integration/cli_contract.rs"]
mod cli_contract;
#[cfg(feature = "mcp")]
#[path = "integration/mcp_contract.rs"]
mod mcp_contract;
