fn main() {
    println!("cargo:rerun-if-env-changed=CHATFOLIO_BUILD_FLAVOR");
    tauri_build::build();
}
