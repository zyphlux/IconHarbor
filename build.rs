// Generates the resource script so the file version always matches Cargo.toml. The updater
// compares this version to decide whether a download is newer than the installed copy.
fn main() {
    println!("cargo:rerun-if-changed=assets/IconHarbor.manifest");
    println!("cargo:rerun-if-changed=assets/IconHarbor.ico");
    let dir = std::env::var("CARGO_MANIFEST_DIR").unwrap().replace('\\', "/");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("IconHarbor.rc");
    let v = |k: &str| std::env::var(k).unwrap();
    let (major, minor, patch) = (v("CARGO_PKG_VERSION_MAJOR"), v("CARGO_PKG_VERSION_MINOR"), v("CARGO_PKG_VERSION_PATCH"));
    let version = v("CARGO_PKG_VERSION");
    let rc = format!(
        r#"#pragma code_page(65001)
1 ICON "{dir}/assets/IconHarbor.ico"
1 24 "{dir}/assets/IconHarbor.manifest"
1 VERSIONINFO
FILEVERSION {major},{minor},{patch},0
PRODUCTVERSION {major},{minor},{patch},0
FILEOS 0x40004
FILETYPE 0x1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "IconHarbor"
      VALUE "FileDescription", "IconHarbor"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "IconHarbor"
      VALUE "OriginalFilename", "IconHarbor.exe"
      VALUE "ProductName", "IconHarbor"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    std::fs::write(&out, rc).unwrap();
    embed_resource::compile(&out, embed_resource::NONE).manifest_required().unwrap();

    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
}
