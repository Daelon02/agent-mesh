fn main() -> std::io::Result<()> {
    println!("cargo:rerun-if-changed=assets/agent-mesh.ico");
    #[cfg(target_os = "windows")]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("assets/agent-mesh.ico")
            .set("ProductName", "Agent Mesh")
            .set("FileDescription", "Agent Mesh")
            .set("OriginalFilename", "agent-mesh.exe")
            .compile_for("agent-mesh")?;
    }
    Ok(())
}
