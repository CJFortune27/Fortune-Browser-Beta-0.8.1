fn main() {
    println!("cargo:rerun-if-changed=src/fortune.ico");
    embed_resource::compile("src/app.rc", embed_resource::NONE).manifest_optional().unwrap();
}
