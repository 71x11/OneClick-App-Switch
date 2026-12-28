fn main() {
    let mut res = winresource::WindowsResource::new();
    // 运行时读取工程目录，避免目录改名或移动后沿用缓存的旧路径导致图标/清单未嵌入
    let manifest_dir = std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| ".".to_string());
    let src_dir = std::path::PathBuf::from(&manifest_dir).join("assets");
    let ico = src_dir.join("app.ico");
    if ico.exists() {
        res.set_icon(ico.to_str().unwrap());
    }
    let manifest = std::path::PathBuf::from(&manifest_dir).join("app.manifest");
    if manifest.exists() {
        res.set_manifest_file(manifest.to_str().unwrap());
    }
    res.set("ProductName", "OneClick App Switch")
        .set("FileDescription", "OneClick App Switch")
        .set("ProductVersion", env!("CARGO_PKG_VERSION"))
        .set("FileVersion", env!("CARGO_PKG_VERSION"));
    let _ = res.compile();
}