fn main() {
    println!("cargo:rerun-if-changed=assets/baud.rc");
    println!("cargo:rerun-if-changed=assets/baud.ico");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        embed_resource::compile("assets/baud.rc", embed_resource::NONE)
            .manifest_optional()
            .expect("failed to compile Windows icon resource");
    }
}
