//! Port of `DeviceUtils.createAppInstanceId` (desktop): a stable per-machine id, or a
//! random UUID when the platform does not provide one.

pub fn create_app_instance_id() -> String {
    machine_id().unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

/// IOPlatformUUID. Kotlin reads it through IOKit; `ioreg` returns the same value.
#[cfg(target_os = "macos")]
fn machine_id() -> Option<String> {
    let output = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    parse_ioreg_platform_uuid(&String::from_utf8_lossy(&output.stdout))
}

/// HKLM\SOFTWARE\Microsoft\Cryptography\MachineGuid.
#[cfg(windows)]
fn machine_id() -> Option<String> {
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()?;
    parse_reg_machine_guid(&String::from_utf8_lossy(&output.stdout))
}

/// `/etc/machine-id`, trimmed. Like Kotlin, an existing file is used even if empty.
#[cfg(not(any(target_os = "macos", windows)))]
fn machine_id() -> Option<String> {
    std::fs::read_to_string("/etc/machine-id")
        .ok()
        .map(|id| id.trim().to_string())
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
