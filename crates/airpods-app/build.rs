fn main() {
    // Layered child windows require Windows 8+ compatibility in the manifest.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_manifest::embed_manifest(embed_manifest::new_manifest("AirPodsWin.Widget"))
            .expect("embed Windows compatibility manifest");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
