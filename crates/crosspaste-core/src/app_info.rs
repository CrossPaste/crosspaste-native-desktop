use serde::{Deserialize, Serialize};

pub const APP_NAME: &str = "CrossPaste";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub app_instance_id: String,
    pub app_version: String,
    pub app_revision: String,
    pub user_name: String,
    /// Absent on peers that predate pairing v3.
    #[serde(default)]
    pub pairing_version: Option<i32>,
}

impl AppInfo {
    pub fn display_version(&self) -> String {
        if self.app_revision == "Unknown" {
            self.app_version.clone()
        } else {
            format!("{} ({})", self.app_version, self.app_revision)
        }
    }
}
