fn main() {
    let package = "../../apps/cli/package.json";
    println!("cargo:rerun-if-changed={package}");
    let contents = std::fs::read(package).expect("read co-canvas package metadata");
    let metadata: serde_json::Value =
        serde_json::from_slice(&contents).expect("parse co-canvas package metadata");
    let version = metadata["version"]
        .as_str()
        .expect("co-canvas package version");
    println!("cargo:rustc-env=CO_CANVAS_VERSION={version}");
}
