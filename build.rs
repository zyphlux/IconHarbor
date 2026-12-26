fn main() {
    println!("cargo:rerun-if-changed=assets/IconHarbor.rc");
    println!("cargo:rerun-if-changed=assets/IconHarbor.manifest");
    println!("cargo:rerun-if-changed=assets/IconHarbor.ico");
    embed_resource::compile("assets/IconHarbor.rc", embed_resource::NONE)
        .manifest_required()
        .unwrap();
}
