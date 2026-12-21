// Lets the binary find libcef.so: next to itself, in the packaged location,
// or in the CEF distribution used for this build.
fn main() {
    println!("cargo::rerun-if-env-changed=CEF_PATH");
    let mut rpath = vec!["$ORIGIN".to_string(), "/usr/lib/cmux-linux".to_string()];
    if let Ok(p) = std::env::var("CEF_PATH") {
        let dir = std::path::Path::new(&p).join("158.0.6/cef_linux_x86_64");
        if let Ok(d) = dir.canonicalize() {
            rpath.push(d.to_string_lossy().to_string());
        }
    }
    println!("cargo::rustc-link-arg-bins=-Wl,-rpath,{}", rpath.join(":"));
}
