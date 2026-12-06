#[cfg(all(
    not(target_os = "android"),
    not(any(feature = "gui", all(feature = "headless", target_os = "linux")))
))]
fn main() {
    compile_error!("meshshare-cli is a companion binary of the desktop or Linux headless node");
}

#[cfg(all(
    not(target_os = "android"),
    any(feature = "gui", all(feature = "headless", target_os = "linux"))
))]
fn main() -> anyhow::Result<()> {
    #[cfg(windows)]
    meshshare_lib::run_windows_job_child();
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    if meshshare_lib::handle_installer_command(&arguments)? {
        return Ok(());
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(meshshare_lib::run_cli(arguments))
}

#[cfg(target_os = "android")]
fn main() {
    eprintln!("meshshare-cli is available on desktop platforms");
    std::process::exit(1);
}
