#[test]
fn capture_paths_have_no_persistence_or_network_apis() {
    let sources = [
        include_str!("../src/lib.rs"),
        include_str!("../../privacy/src/lib.rs"),
        include_str!("../../capture-platform/src/lib.rs"),
    ];
    let manifests = [
        include_str!("../Cargo.toml"),
        include_str!("../../privacy/Cargo.toml"),
        include_str!("../../capture-platform/Cargo.toml"),
    ];
    for forbidden in [
        "std::fs",
        "std::net",
        "TcpStream",
        "UdpSocket",
        "File::",
        "reqwest",
        "ureq",
        "hyper",
    ] {
        for source in sources {
            assert!(
                !source.contains(forbidden),
                "forbidden capture API: {forbidden}"
            );
        }
        for manifest in manifests {
            assert!(
                !manifest.contains(forbidden),
                "forbidden capture dependency: {forbidden}"
            );
        }
    }
}
