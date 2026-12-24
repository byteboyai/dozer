#[allow(dead_code)]
mod closure {
    include!("src/closure.rs");
}

fn main() {
    let manifest = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let root = manifest.ancestors().nth(2).expect("workspace root");
    let inputs = closure::inputs(root, "dozerd").expect("dozerd 依赖闭包");
    for path in &inputs.watch {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!(
        "cargo:rustc-env=DOZERD_FINGERPRINT={}",
        closure::digest(root, &inputs).expect("指纹")
    );
}
