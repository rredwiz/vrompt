fn main() {
    println!("cargo:rerun-if-changed=art/vrompt.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        winresource::WindowsResource::new().set_icon("art/vrompt.ico").set("FileDescription", "Vrompt").set("ProductName", "Vrompt").compile().expect("the icon");
    }
}
