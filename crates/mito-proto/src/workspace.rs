//! `MITO.md`: the file at the top of a folder that makes it a workspace, and
//! that every agent working in it reads first.

use crate::valid_workspace_name;

pub const MARKER: &str = "MITO.md";

/// The name in a `MITO.md` (`workspace: name` between `---` lines).
pub fn marker_name(text: &str) -> Option<String> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    let name = lines.take_while(|l| l.trim() != "---").find_map(|l| l.trim().strip_prefix("workspace:"))?;
    let name = name.trim().trim_matches(['"', '\'']).to_string();
    valid_workspace_name(&name).then_some(name)
}

/// A folder's name made into a workspace's: "My Shop" is "my-shop".
pub fn name_from(s: &str) -> String {
    let dashed: String = s.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let name = dashed.split('-').filter(|p| !p.is_empty()).collect::<Vec<_>>().join("-");
    let name = name.chars().take(40).collect::<String>();
    if name.is_empty() { "workspace".into() } else { name }
}

pub fn marker_text(name: &str) -> String {
    format!(
        "---\nworkspace: {name}\n---\n\n# {name}\n\n\
         This folder is a Mitochondria workspace. Agents on all your devices work on copies of it,\n\
         and what they change comes back here as diffs.\n\n\
         Every agent reads this file first. Write down what it should know: what the projects are,\n\
         how to check a change, what to leave alone.\n"
    )
}

