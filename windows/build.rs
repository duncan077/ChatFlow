fn watch_dir(dir: &std::path::Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            watch_dir(&path);
        } else {
            println!("cargo:rerun-if-changed={}", path.display());
        }
    }
}

fn main() {
    watch_dir(std::path::Path::new("ui"));
    watch_dir(std::path::Path::new("media"));
    for path in ["build-ui.mjs", "package-lock.json"] {
        println!("cargo:rerun-if-changed={path}");
    }
    let built = std::process::Command::new("node")
        .arg("build-ui.mjs")
        .status()
        .expect("Install Node.js to build the Windows UI");
    assert!(
        built.success(),
        "Run npm ci in rust/windows before building the app"
    );
    tauri_build::build()
}
