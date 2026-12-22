#![cfg(windows)]
#[test]
fn uia_read_probe() {
    howlpc::uia::read_probe::run();
}
