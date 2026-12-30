fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("ui/app.slint failed to compile");

    #[cfg(windows)]
    {
        // The icon and the details Explorer shows
        println!("cargo:rerun-if-changed=ui/icons/app.ico");
        winresource::WindowsResource::new()
            .set_icon("ui/icons/app.ico")
            .set("ProductName", "Antinomy Mod Manager")
            .set("FileDescription", "Antinomy Mod Manager")
            .set("LegalCopyright", "Copyright © 2026 Expectationn. GPL-3.0")
            .compile()
            .expect("the program's icon could not be added");
    }
}
