// Print the fixed v2 observation expression for the real-engine fixture.
fn main() {
    let snapshot = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "snapshot-1".into());
    let limits = dozer_browser_use::v2::LimitsV2::default();
    print!(
        "{}",
        dozer_browser_use::observe::observation_script(limits, &snapshot)
    );
}
