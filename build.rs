fn main() {
    println!("cargo:rerun-if-changed=assets/branding/ts-rebuild.ico");
    #[cfg(target_os = "windows")]
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/branding/ts-rebuild.ico");
        res.set("ProductName", "TS Rebuild");
        res.set(
            "FileDescription",
            "TS Rebuild - MPEG-TS to MP4 Media Converter",
        );
        res.compile()
            .expect("Failed to embed Windows executable icon resource");
    }
}
