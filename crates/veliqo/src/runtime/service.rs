//! User scoped native service installation. Only explicit CLI/SDK calls invoke it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::{fs, path::PathBuf};
use std::{io, path::Path, process::Command};

fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "service command failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn home() -> io::Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is unavailable"))
}
#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

#[cfg(any(target_os = "windows", test))]
fn task_xml(exe: &str, state: &str, principal: &str) -> String {
    let arguments = format!("runtime run --state \"{state}\"");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><Enabled>true</Enabled><UserId>{}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="User"><UserId>{}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings><MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy><DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries><StopIfGoingOnBatteries>false</StopIfGoingOnBatteries><StartWhenAvailable>true</StartWhenAvailable><ExecutionTimeLimit>PT0S</ExecutionTimeLimit><RestartOnFailure><Interval>PT1M</Interval><Count>100</Count></RestartOnFailure></Settings>
  <Actions Context="User"><Exec><Command>{}</Command><Arguments>{}</Arguments></Exec></Actions>
</Task>"#,
        xml(principal),
        xml(principal),
        xml(exe),
        xml(&arguments)
    )
}
fn utf8(path: &Path) -> io::Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "service paths must be UTF-8"))
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn write_service(path: &Path, contents: &str) -> io::Result<bool> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    use std::io::Write;
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            if let Err(error) = file
                .write_all(contents.as_bytes())
                .and_then(|()| file.sync_all())
            {
                drop(file);
                let _ = fs::remove_file(path);
                return Err(error);
            }
            Ok(true)
        }
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let metadata = fs::symlink_metadata(path)?;
            if !metadata.is_file()
                || metadata.file_type().is_symlink()
                || fs::read_to_string(path)? != contents
            {
                return Err(io::Error::other("existing service definition differs"));
            }
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "linux")]
fn quote(s: &str) -> String {
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$")
            .replace('\n', "\\n")
            .replace('\t', "\\t")
    )
}

#[cfg(target_os = "windows")]
fn task_output(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xff, 0xfe]) || bytes.get(1) == Some(&0) {
        let bytes = bytes.strip_prefix(&[0xff, 0xfe]).unwrap_or(bytes);
        let words: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect();
        String::from_utf16_lossy(&words)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

#[cfg(target_os = "windows")]
fn task_name(state: &str) -> String {
    format!(
        "Veliqo Runtime {}",
        &blake3::hash(state.as_bytes()).to_hex()[..16]
    )
}

/// Install for service.
pub fn install(executable: &Path, state: &Path) -> io::Result<()> {
    let exe = utf8(executable)?;
    let state = utf8(state)?;
    #[cfg(target_os = "macos")]
    {
        let path = home()?.join("Library/LaunchAgents/io.veliqo.runtime.plist");
        let body = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>Label</key><string>io.veliqo.runtime</string>
<key>ProgramArguments</key><array><string>{}</string><string>runtime</string><string>run</string><string>--state</string><string>{}</string></array>
<key>RunAtLoad</key><true/><key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict></dict></plist>
"#,
            xml(exe),
            xml(state)
        );
        let uid = std::process::Command::new("id").arg("-u").output()?;
        if !uid.status.success() {
            return Err(io::Error::other("cannot determine user id"));
        }
        let domain = format!("gui/{}", String::from_utf8_lossy(&uid.stdout).trim());
        let created = write_service(&path, &body)?;
        let service = format!("{domain}/io.veliqo.runtime");
        let current = Command::new("launchctl")
            .args(["print", &service])
            .output()?;
        if current.status.success() {
            if String::from_utf8_lossy(&current.stdout).contains(&path.to_string_lossy()[..]) {
                return Ok(());
            }
            return Err(io::Error::other(
                "another launch agent owns the service label",
            ));
        }
        if let Err(error) = run(Command::new("launchctl")
            .args(["bootstrap", &domain])
            .arg(&path))
        {
            if created {
                let _ = fs::remove_file(&path);
            }
            return Err(error);
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or(home()?.join(".config"));
        let path = base.join("systemd/user/veliqo-runtime.service");
        let body = format!(
            "# Veliqo user runtime\n[Unit]\nDescription=Veliqo optimization runtime\n[Service]\nType=simple\nExecStart={} runtime run --state {}\nRestart=on-failure\nRestartSec=10\n[Install]\nWantedBy=default.target\n",
            quote(exe),
            quote(state)
        );
        let created = write_service(&path, &body)?;
        let result =
            run(Command::new("systemctl").args(["--user", "daemon-reload"])).and_then(|()| {
                run(Command::new("systemctl").args([
                    "--user",
                    "enable",
                    "--now",
                    "veliqo-runtime.service",
                ]))
            });
        if result.is_err() && created {
            let _ = fs::remove_file(&path);
            let _ = run(Command::new("systemctl").args(["--user", "daemon-reload"]));
        }
        result
    }
    #[cfg(target_os = "windows")]
    {
        use std::io::Write;
        let username = std::env::var("USERNAME").map_err(|error| {
            io::Error::other(format!("current Windows user is unavailable: {error}"))
        })?;
        let principal = std::env::var("USERDOMAIN")
            .map(|domain| format!("{domain}\\{username}"))
            .unwrap_or(username);
        let name = task_name(state);
        let existing = Command::new("schtasks")
            .args(["/Query", "/TN", &name, "/XML"])
            .output()?;
        if existing.status.success() {
            let definition = task_output(&existing.stdout);
            if !definition.contains(&format!("<Command>{}</Command>", xml(exe)))
                || !definition.contains("runtime run --state")
                || !definition.contains(&xml(state))
            {
                return Err(io::Error::other("existing scheduled task differs"));
            }
            return run(Command::new("schtasks").args(["/Run", "/TN", &name]));
        }
        let path = Path::new(state).join(format!("task-{}.xml", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        let result = (|| {
            file.write_all(task_xml(exe, state, &principal).as_bytes())?;
            file.sync_all()?;
            drop(file);
            run(Command::new("schtasks")
                .args(["/Create", "/TN", &name, "/XML"])
                .arg(&path))?;
            if let Err(error) = run(Command::new("schtasks").args(["/Run", "/TN", &name])) {
                let _ = run(Command::new("schtasks").args(["/Delete", "/TN", &name, "/F"]));
                return Err(error);
            }
            Ok(())
        })();
        if let Err(error) = std::fs::remove_file(&path) {
            eprintln!(
                "could not remove temporary task definition {}: {error}",
                path.display()
            );
        }
        result
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = (exe, state);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported service manager",
        ))
    }
}

/// Uninstall for service.
pub fn uninstall(state: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        let path = home()?.join("Library/LaunchAgents/io.veliqo.runtime.plist");
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if !contents.contains("<string>io.veliqo.runtime</string>")
            || !contents.contains(&format!("<string>{}</string>", xml(utf8(state)?)))
        {
            return Err(io::Error::other("unrecognized launch agent"));
        }
        run(Command::new("launchctl").arg("bootout").arg(&path))?;
        fs::remove_file(path)
    }
    #[cfg(target_os = "linux")]
    {
        let base = std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or(home()?.join(".config"));
        let path = base.join("systemd/user/veliqo-runtime.service");
        let contents = match fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        };
        if !contents.starts_with("# Veliqo user runtime")
            || !contents.contains(&quote(utf8(state)?))
        {
            return Err(io::Error::other("unrecognized service unit"));
        }
        run(Command::new("systemctl").args([
            "--user",
            "disable",
            "--now",
            "veliqo-runtime.service",
        ]))?;
        fs::remove_file(path)?;
        run(Command::new("systemctl").args(["--user", "daemon-reload"]))
    }
    #[cfg(target_os = "windows")]
    {
        let state = utf8(state)?;
        let name = task_name(state);
        let output = Command::new("schtasks")
            .args(["/Query", "/TN", &name, "/XML"])
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("cannot inspect scheduled task"));
        }
        let xml_task = task_output(&output.stdout);
        if !xml_task.contains("runtime run --state") || !xml_task.contains(&xml(state)) {
            return Err(io::Error::other("unrecognized scheduled task"));
        }
        run(Command::new("schtasks").args(["/Delete", "/TN", &name, "/F"]))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = state;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported service manager",
        ))
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
