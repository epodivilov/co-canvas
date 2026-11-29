use crate::Mode;
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

pub fn installed() -> io::Result<bool> {
    let executable = std::env::current_exe()?;
    let Some(bin) = executable.parent() else {
        return Ok(false);
    };
    let Some(resources) = bin.parent() else {
        return Ok(false);
    };
    let Some(contents) = resources.parent() else {
        return Ok(false);
    };
    if bin.file_name().is_none_or(|name| name != "bin")
        || resources.file_name().is_none_or(|name| name != "Resources")
        || contents.file_name().is_none_or(|name| name != "Contents")
        || contents
            .parent()
            .and_then(Path::extension)
            .is_none_or(|ext| ext != "app")
    {
        return Ok(false);
    }
    let bytes = match fs::read(resources.join("installation.json")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let marker: Value = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if marker.get("app_id").and_then(Value::as_str) != Some("dev.cocanvas.app")
        || marker.get("version").and_then(Value::as_str) != Some(env!("CO_CANVAS_VERSION"))
        || marker.get("ui").and_then(Value::as_str) != Some("tauri")
        || marker.get("ipc_major").and_then(Value::as_u64) != Some(1)
        || marker.get("api_min").and_then(Value::as_u64) != Some(1)
        || marker.get("api_max").and_then(Value::as_u64) != Some(1)
        || marker.get("schema_version").and_then(Value::as_u64) != Some(1)
    {
        return Err(io::Error::other("invalid installation metadata"));
    }
    Ok(true)
}

fn unit_path() -> io::Result<PathBuf> {
    let home =
        std::env::var_os("HOME").ok_or_else(|| io::Error::other("home directory unavailable"))?;
    Ok(PathBuf::from(home).join("Library/LaunchAgents/dev.cocanvas.app.runtime.plist"))
}

pub fn configured(directory: &Path, hub: &Path) -> io::Result<bool> {
    match fs::read_to_string(unit_path()?) {
        Ok(actual) => Ok(actual == plist(directory, hub)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

pub fn reconcile(mode: Mode, directory: &Path, hub: &Path) -> io::Result<()> {
    if !installed()? {
        return Ok(());
    }
    let path = unit_path()?;
    if mode != Mode::Always {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        };
    }
    let contents = plist(directory, hub)?;
    fs::create_dir_all(path.parent().unwrap())?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, contents)?;
    fs::rename(temp, path)
}

fn plist(directory: &Path, hub: &Path) -> io::Result<String> {
    let executable = std::env::current_exe()?;
    let args = [
        executable.as_path(),
        Path::new("--directory"),
        directory,
        Path::new("--hub"),
        hub,
    ];
    let mut xml_args = String::new();
    for arg in args {
        let text = arg
            .to_str()
            .ok_or_else(|| io::Error::other("startup argument must be UTF-8"))?;
        if text.chars().any(char::is_control) {
            return Err(io::Error::other(
                "startup argument contains control characters",
            ));
        }
        let escaped = text
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;");
        xml_args.push_str(&format!("<string>{escaped}</string>"));
    }
    Ok(format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?><!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\"><plist version=\"1.0\"><dict><key>Label</key><string>dev.cocanvas.app.runtime</string><key>ProgramArguments</key><array>{xml_args}</array><key>RunAtLoad</key><true/></dict></plist>"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_rejects_stale_login_target() {
        let previous = std::env::var_os("HOME");
        let root = std::env::temp_dir().join(format!("cc-startup-{}", std::process::id()));
        std::env::set_var("HOME", &root);
        let directory = root.join("runtime");
        let hub = root.join("Co-canvas.app/Contents/Resources/bin/co-canvas-hub");
        let path = unit_path().unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        assert!(!configured(&directory, &hub).unwrap());
        fs::write(&path, plist(&directory, &hub).unwrap()).unwrap();
        assert!(configured(&directory, &hub).unwrap());
        assert!(!configured(&directory, &root.join("moved/co-canvas-hub")).unwrap());
        fs::remove_dir_all(&root).unwrap();
        if let Some(previous) = previous {
            std::env::set_var("HOME", previous);
        } else {
            std::env::remove_var("HOME");
        }
    }
}
