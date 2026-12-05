fn main() {
    println!("cargo:rerun-if-env-changed=ORT_LIB_LOCATION");
    println!("cargo:rerun-if-env-changed=ORT_LIB_PATH");
    println!("cargo:rerun-if-env-changed=ORT_PREFER_DYNAMIC_LINK");
    let dynamic_link = std::env::var_os("ORT_PREFER_DYNAMIC_LINK").is_some();
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some()
        && std::env::var_os("CARGO_FEATURE_ORT_LOAD_DYNAMIC").is_none()
        && !dynamic_link
        && (std::env::var_os("ORT_LIB_LOCATION").is_some()
            || std::env::var_os("ORT_LIB_PATH").is_some())
    {
        for lib in ["dxguid", "DXCORE", "DXGI", "D3D12", "DirectML"] {
            println!("cargo:rustc-link-lib={lib}");
        }
    }
}
