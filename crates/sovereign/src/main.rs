//! `sovereign` daemon & CLI entrypoint. CORE implements C4 here.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("sovereign {}", env!("CARGO_PKG_VERSION"));
        return;
    }
    println!(
        "sovereign {} (M0 bootstrap scaffold — run with --version)",
        env!("CARGO_PKG_VERSION")
    );
}

#[cfg(test)]
mod tests {
    #[test]
    fn workspace_links_all_crates() {
        assert!(!sovereign_safety::safety_stub_version().is_empty());
        assert!(!sovereign_llm::llm_stub_version().is_empty());
        assert!(!sovereign_agent::agent_stub_version().is_empty());
        assert!(!sovereign_kb::kb_stub_version().is_empty());
        assert!(!sovereign_ingest::ingest_stub_version().is_empty());
        assert!(!sovereign_office::office_stub_version().is_empty());
        assert!(!sovereign_sandbox::sandbox_stub_version().is_empty());
        assert!(!sovereign_netmon::netmon_stub_version().is_empty());
    }
}
