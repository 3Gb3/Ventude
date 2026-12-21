fn main() {
    let config = slint_build::CompilerConfiguration::new().with_edition((1, 19));
    slint_build::compile_with_config("ui/app.slint", config).expect("interface do Ventude");
    // Ícone do .exe: o mesmo do Ventude em Python.
    println!("cargo:rerun-if-changed=../../../packaging/ventude.ico");
    embed_resource::compile("ventude.rc", embed_resource::NONE).manifest_optional().expect("ícone do Ventude");
    // Versão publicada: o Release carimba VENTUDE_VERSION (scripts/stamp_version.ps1); fora dele, a do Cargo.
    println!("cargo:rerun-if-env-changed=VENTUDE_VERSION");
    let version = std::env::var("VENTUDE_VERSION").ok().filter(|v| !v.trim().is_empty()).unwrap_or_else(|| std::env::var("CARGO_PKG_VERSION").unwrap_or_default());
    println!("cargo:rustc-env=VENTUDE_VERSION={}", version.trim());
}
