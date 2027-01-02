//! Значок и сведения о версии для exe.

fn main() {
    println!("cargo:rerun-if-changed=assets/ostrov.ico");
    if std::env::var_os("CARGO_CFG_WINDOWS").is_none() {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/ostrov.ico");
    res.set("ProductName", "Островок");
    res.set("FileDescription", "Островок");
    res.set_language(0x0419);
    if let Err(e) = res.compile() {
        // Без значка программа работает так же.
        println!("cargo:warning=значок не добавлен: {e}");
    }
}
