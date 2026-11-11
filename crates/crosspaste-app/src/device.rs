//! Port of `DeviceUtils.createAppInstanceId` (desktop): a stable per-machine id, or a
//! random UUID when the platform does not provide one.

use std::io;

/// Fails only when the machine id exists but cannot be read (Linux), as Kotlin does:
/// silently falling back would rotate the identity.
pub fn create_app_instance_id() -> io::Result<String> {
    match machine_id()? {
        Some(id) => Ok(id),
        None => {
            tracing::warn!("no machine id available; using a random appInstanceId");
            Ok(uuid::Uuid::new_v4().to_string())
        }
    }
}

/// IOPlatformUUID. Kotlin reads it through IOKit; `ioreg` returns the same value.
/// Like Kotlin, a failure falls back to a random id.
#[cfg(target_os = "macos")]
fn machine_id() -> io::Result<Option<String>> {
    let output = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output();
    Ok(match output {
        Ok(output) => parse_ioreg_platform_uuid(&String::from_utf8_lossy(&output.stdout)),
        Err(e) => {
            tracing::warn!("failed to run ioreg: {e}");
            None
        }
    })
}

/// HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid. Like Kotlin, a failure falls
/// back to a random id.
#[cfg(windows)]
fn machine_id() -> io::Result<Option<String>> {
    use std::os::windows::process::CommandExt;
    // No console window flashes when a GUI process runs a console program.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let system_root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let reg = std::path::Path::new(&system_root).join(r"System32\reg.exe");
    let output = std::process::Command::new(reg)
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output();
    Ok(match output {
        Ok(output) => parse_reg_machine_guid(&String::from_utf8_lossy(&output.stdout)),
        Err(e) => {
            tracing::warn!("failed to query MachineGuid: {e}");
            None
        }
    })
}

/// `/etc/machine-id`, trimmed. Like Kotlin, only a missing file falls back to a random
/// id; an existing file is used even if empty, and a read error fails.
#[cfg(not(any(target_os = "macos", windows)))]
fn machine_id() -> io::Result<Option<String>> {
    const MACHINE_ID: &str = "/etc/machine-id";
    match std::fs::read_to_string(MACHINE_ID) {
        Ok(id) => Ok(Some(id.trim().to_string())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!("failed to read {MACHINE_ID}: {e}"),
        )),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn parse_ioreg_platform_uuid(output: &str) -> Option<String> {
    output
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))
        .and_then(|line| line.split('"').nth(3))
        .map(str::to_string)
}

#[cfg_attr(not(windows), allow(dead_code))]
fn parse_reg_machine_guid(output: &str) -> Option<String> {
    output
        .lines()
        .find(|line| line.trim_start().starts_with("MachineGuid"))
        .and_then(|line| line.split_whitespace().nth(2))
        .map(str::to_string)
        .filter(|id| !id.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ioreg_platform_uuid() {
        let output = r#"+-o J316sAP  <class IOPlatformExpertDevice, id 0x100000201>
    {
      "IOPlatformSerialNumber" = "ABC123"
      "IOPlatformUUID" = "C781ED07-50C6-566C-B346-AA02ABE076F3"
    }"#;
        assert_eq!(
            parse_ioreg_platform_uuid(output).as_deref(),
            Some("C781ED07-50C6-566C-B346-AA02ABE076F3")
        );
        assert_eq!(parse_ioreg_platform_uuid("nothing"), None);
    }

    #[test]
    fn parses_reg_machine_guid() {
        let output = "\r\nHKEY_LOCAL_MACHINE\\SOFTWARE\\Microsoft\\Cryptography\r\n    MachineGuid    REG_SZ    3f2504e0-4f89-11d3-9a0c-0305e82c3301\r\n\r\n";
        assert_eq!(
            parse_reg_machine_guid(output).as_deref(),
            Some("3f2504e0-4f89-11d3-9a0c-0305e82c3301")
        );
        assert_eq!(parse_reg_machine_guid(""), None);
    }

    #[test]
    fn random_fallback_is_a_lowercase_uuid() {
        // Same shape as Java's UUID.randomUUID().toString().
        let id = uuid::Uuid::new_v4().to_string();
        assert_eq!(id.len(), 36);
        assert_eq!(id, id.to_lowercase());
    }
}
