use std::{env, fs, io, path::PathBuf, process::Command};

const BACKEND: &str = "WGPU_BACKEND";
const SAFE_RENDERER: &str = "--safe-renderer";

pub(crate) struct FastRenderer(PathBuf);

pub(crate) fn enable_fast_renderer() -> Option<FastRenderer> {
    if env::var_os(BACKEND).is_some() || env::args_os().any(|arg| arg == SAFE_RENDERER) {
        return None;
    }
    let exe = env::current_exe().ok()?;
    // Enable only for an installation where Vulkan has been verified on the local GPU.
    let preference = fs::read_to_string(exe.with_file_name("vaynex-renderer.txt")).ok()?;
    if preference.trim() != "vulkan" {
        return None;
    }
    // Windows permits process environment changes, and startup has not started the GUI yet.
    unsafe { env::set_var(BACKEND, "vulkan") };
    Some(FastRenderer(exe))
}

impl FastRenderer {
    pub(crate) fn restart_compatible(self) -> io::Result<()> {
        // Queue the last log records before the next instance rotates the file.
        log::logger().flush();
        Command::new(self.0)
            .args(env::args_os().skip(1))
            .arg(SAFE_RENDERER)
            .env_remove(BACKEND)
            .spawn()?;
        Ok(())
    }
}
