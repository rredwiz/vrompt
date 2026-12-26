fn main() {
    // The speech libraries lie next to the program.
    match std::env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,@executable_path"),
        Ok("linux") => println!("cargo:rustc-link-arg-bins=-Wl,-rpath,$ORIGIN"),
        _ => {}
    }
    println!("cargo:rerun-if-changed=art/vrompt.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() {
        winresource::WindowsResource::new().set_icon("art/vrompt.ico").set("FileDescription", "Vrompt").set("ProductName", "Vrompt").compile().expect("the icon");
    }
}
