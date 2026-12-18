//! Embeds the Windows executable icon resource on Windows targets.
//!
//! On other platforms `embed_resource::compile` is a no-op (`NotWindows`).

fn main() {
    println!("cargo:rerun-if-changed=assets/quacktail.rc");
    println!("cargo:rerun-if-changed=assets/quacktail.ico");
    embed_resource::compile("assets/quacktail.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("failed to embed Windows resources");
}
