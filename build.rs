//! Gibt der fertigen rustify.exe ihr Symbol und ihren Namen (z. B. im Task-Manager).

fn main() {
    println!("cargo:rerun-if-changed=symbol/rustify.ico");
    let mut resource = winresource::WindowsResource::new();
    resource
        .set_icon("symbol/rustify.ico")
        .set("ProductName", "Rustify")
        .set("FileDescription", "Rustify")
        .set("OriginalFilename", "Rustify.exe");
    if let Err(error) = resource.compile() {
        println!("cargo:warning=Symbol konnte nicht eingebaut werden: {error}");
    }
}
