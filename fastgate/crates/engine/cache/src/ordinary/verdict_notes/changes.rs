//! Optional, public evidence for a miss. It never enters a pass key.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct Changes {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_files: Option<Files>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub changed_tool: Option<Tool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Files {
    pub first: String,
    pub count: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Tool {
    pub name: String,
    pub before: String,
    pub after: String,
    pub moved: bool,
}

impl Changes {
    pub fn group(&self, name: &str) -> String {
        if name == "files"
            && let Some(files) = &self.changed_files
        {
            let mut line = format!("files: {}", files.first);
            if files.count > 1 {
                line.push_str(&format!(" and {} more", files.count - 1));
            }
            return line;
        }
        if name == "tools"
            && let Some(tool) = &self.changed_tool
        {
            let detail = if tool.moved {
                format!("{} to {}", tool.before, tool.after)
            } else {
                format!("changed at {}", tool.after)
            };
            return format!("tools: {} ({detail})", tool.name);
        }
        name.to_owned()
    }

    pub fn describe(&self) -> Option<String> {
        let files = self.changed_files.as_ref().map(|_| self.group("files"));
        let tool = self.changed_tool.as_ref().map(|_| self.group("tools"));
        let words: Vec<_> = files.into_iter().chain(tool).collect();
        (!words.is_empty()).then(|| words.join(", "))
    }
}
