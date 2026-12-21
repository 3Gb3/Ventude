fn main() {
    let config = slint_build::CompilerConfiguration::new().with_edition((1, 19)).with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/explorer.slint", config).expect("interface do explorador");
    // Ícone do .exe (o da janela vem do .slint). Sem o RC.EXE, só fica sem ícone.
    println!("cargo:rerun-if-changed=icon/explorer.ico");
    embed_resource::compile("icon/explorer.rc", embed_resource::NONE).manifest_optional().expect("ícone do explorador");
}
