//! Standalone BHOJANTRA loopback thermal print-agent daemon (`127.0.0.1:9199`).

use bhojantra_print::agent::{run_print_agent, AgentConfig};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cfg = AgentConfig::from_env()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    run_print_agent(cfg)
}
