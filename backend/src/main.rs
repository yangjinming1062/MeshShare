#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    meshshare_lib::run_windows_job_child();
    #[cfg(windows)]
    match meshshare_lib::handle_installer_command(&std::env::args_os().skip(1).collect::<Vec<_>>())
    {
        Ok(false) => {}
        Ok(true) => return,
        Err(error) => {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("--cli")) {
            if let Err(error) =
                tauri::async_runtime::block_on(meshshare_lib::run_cli(args.collect()))
            {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
            return;
        }
    }
    if std::env::args().any(|arg| arg == "--meshshare-cleanup-autostart") {
        #[cfg(windows)]
        let _ =
            meshshare_lib::handle_installer_command(&["--meshshare-unregister-agent-skill".into()]);
        meshshare_lib::cleanup_autostart();
        return;
    }
    #[cfg(target_os = "linux")]
    configure_linux_webkit();
    meshshare_lib::run();
}

#[cfg(target_os = "linux")]
fn configure_linux_webkit() {
    const COMPOSITING: &str = "WEBKIT_DISABLE_COMPOSITING_MODE";
    let has_render_device = std::fs::read_dir("/dev/dri").is_ok_and(|entries| {
        entries
            .flatten()
            .any(|entry| entry.file_name().as_encoded_bytes().starts_with(b"renderD"))
    });
    if !has_render_device && std::env::var_os(COMPOSITING).is_none() {
        // 在 GTK、WebKit 和工作线程启动前关闭软件合成，避免为窗口常驻额外图形缓冲。
        std::env::set_var(COMPOSITING, "1");
    }
}
