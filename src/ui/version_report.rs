/// OS の版が分かるときは名前に添える。
pub fn os_name() -> String {
    #[cfg(target_os = "linux")]
    {
        let distro = std::fs::read_to_string("/etc/os-release")
            .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
            .ok()
            .and_then(|release| {
                let name = release
                    .lines()
                    .find_map(|line| line.strip_prefix("PRETTY_NAME="))?;
                let name = name.trim().trim_matches(['"', '\'']);
                (!name.is_empty()).then(|| name.to_owned())
            });
        distro.map_or_else(|| "Linux".into(), |name| format!("Linux ({name})"))
    }
    #[cfg(target_os = "macos")]
    {
        let version = std::process::Command::new("/usr/bin/sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok());
        name_with_version("macOS", version.as_deref().map(str::trim))
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;

        // シェルの版表示の末尾にある数値だけを使う。表示言語によって変わる語は使わない。
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let version = std::env::var_os("SystemRoot")
            .map(|root| {
                std::path::PathBuf::from(root)
                    .join("System32")
                    .join("cmd.exe")
            })
            .and_then(|cmd| {
                std::process::Command::new(cmd)
                    .args(["/d", "/c", "ver"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output()
                    .ok()
            })
            .filter(|output| output.status.success());
        let text = version
            .as_ref()
            .map(|output| String::from_utf8_lossy(&output.stdout));
        let number = text.as_deref().and_then(|text| {
            let before_bracket = text.trim_end().strip_suffix(']')?;
            before_bracket.split_ascii_whitespace().last()
        });
        name_with_version("Windows", number)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        std::env::consts::OS.into()
    }
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn name_with_version(name: &str, version: Option<&str>) -> String {
    match version.filter(|version| {
        version.contains('.')
            && version
                .bytes()
                .all(|byte| byte.is_ascii_digit() || byte == b'.')
    }) {
        Some(version) => format!("{name} {version}"),
        None => name.into(),
    }
}

pub fn report_line(label: &str, os: &str, arch: &str) -> String {
    format!("{label} / {os} / {arch}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_keeps_prerelease_and_architecture() {
        assert_eq!(
            report_line("Hayate Library 0.2.0-rc.2", "Windows 10.0.26100", "x86"),
            "Hayate Library 0.2.0-rc.2 / Windows 10.0.26100 / x86"
        );
        assert_eq!(
            report_line("Hayate Library 0.2.0", "Linux", "aarch64"),
            "Hayate Library 0.2.0 / Linux / aarch64"
        );
    }
}
