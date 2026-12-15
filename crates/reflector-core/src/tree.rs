use crate::node::{Node, Target};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fmt,
};

pub const MAX_FILE_BYTES: u64 = 4096;
const MAX_CHANGED_NODES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// Listed by its operator, in `nodes/<GitHub login>/`.
    Community,
    /// A well-known service curated by the maintainers, in `public/`.
    Public,
}

/// A node by its place in the registry: `Lochnair/ams1` or `public/quad9`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NodeId(String);

impl NodeId {
    /// The node a file in `nodes/` or `public/` defines.
    pub fn from_path(path: &str) -> Result<Self, String> {
        let parts: Vec<_> = path.split('/').collect();
        let (id, file) = match parts[..] {
            ["nodes", operator, file] if is_login(operator) && operator != "public" => {
                (format!("{operator}/"), file)
            }
            ["public", file] => ("public/".to_owned(), file),
            _ => return Err(format!("{path}: expected nodes/<GitHub login>/<name>.toml")),
        };
        match file.strip_suffix(".toml") {
            Some(name) if is_file_name(name) => Ok(Self(id + name)),
            _ => Err(format!(
                "{path}: expected <name>.toml, with up to 32 lowercase letters, digits and dashes"
            )),
        }
    }

    pub fn source(&self) -> Source {
        match self.operator() {
            Some(_) => Source::Community,
            None => Source::Public,
        }
    }

    /// The GitHub login of whoever runs a community node.
    pub fn operator(&self) -> Option<&str> {
        let (folder, _) = self.0.split_once('/')?;
        (folder != "public").then_some(folder)
    }
}

impl fmt::Display for NodeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

fn is_login(text: &str) -> bool {
    !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn is_file_name(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// Whether a path belongs to the registry's data.
pub fn is_node_area(path: &str) -> bool {
    path.starts_with("nodes/") || path.starts_with("public/")
}

/// What somebody who isn't a maintainer may change in one pull request.
/// `changed` holds added, modified and deleted paths in the node area.
pub fn check_author<'a>(
    author: &str,
    changed: impl ExactSizeIterator<Item = &'a str>,
) -> Result<(), String> {
    if changed.len() > MAX_CHANGED_NODES {
        return Err(format!(
            "a pull request can change at most {MAX_CHANGED_NODES} nodes"
        ));
    }
    for path in changed {
        let owner = path
            .strip_prefix("nodes/")
            .and_then(|p| p.split('/').next());
        if !owner.is_some_and(|owner| owner.eq_ignore_ascii_case(author)) {
            return Err(format!(
                "{path}: you can only change files in nodes/{author}/"
            ));
        }
    }
    Ok(())
}

/// Parses every node file, given as path and content, and collects what is
/// wrong with them. Broken files are left out of the map.
pub fn parse<'a>(
    files: impl Iterator<Item = (&'a str, &'a str)>,
) -> (BTreeMap<NodeId, Node>, Vec<String>) {
    let mut nodes = BTreeMap::new();
    let mut problems = Vec::new();
    let mut listed = HashMap::new();
    for (path, text) in files {
        let id = match NodeId::from_path(path) {
            Ok(id) => id,
            Err(problem) => {
                problems.push(problem);
                continue;
            }
        };
        match Node::parse(text) {
            Ok(node) => {
                for target in &node.endpoints {
                    if let Some(other) = listed.insert(identity(target), path) {
                        problems.push(format!("{path}: {target} is already listed in {other}"));
                    }
                }
                nodes.insert(id, node);
            }
            Err(problem) => problems.push(format!("{path}: {problem}")),
        }
    }
    (nodes, problems)
}

/// The same IRTT server with another key is still the same server.
fn identity(target: &Target) -> Target {
    let mut target = target.clone();
    if let Target::Irtt { authentication, .. } = &mut target {
        *authentication = None;
    }
    target
}
