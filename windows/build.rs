// Значок, манифест (запуск от администратора: VPN без этого не создать) и библиотека Wintun внутри программы.
fn main() {
    println!("cargo:rerun-if-env-changed=WINTUN_DLL");
    println!("cargo:rerun-if-changed=res/app.rc");
    println!("cargo:rerun-if-changed=res/app.manifest");
    let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("wintun.dll");
    match std::env::var("WINTUN_DLL") { Ok(p) if !p.is_empty() => { std::fs::copy(&p, &out).expect("WINTUN_DLL"); } _ => { std::fs::write(&out, b"").unwrap(); } }
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() { embed_resource::compile("res/app.rc", embed_resource::NONE).manifest_required().unwrap(); }
}
