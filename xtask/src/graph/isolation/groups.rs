use super::*;
use serde_json::Value;
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

type Selection = (String, Vec<Dependencies>);

pub(super) struct Group {
    enabled: BTreeSet<String>,
    cases: Vec<Selection>,
}

impl Group {
    pub(super) fn len(&self) -> usize {
        self.cases.len()
    }

    pub(super) fn check(&self, root: &Path, manifest: &str, name: &str) -> io::Result<usize> {
        let (representative, _) = self.cases.first().ok_or(io::ErrorKind::InvalidData)?;
        let graph = tree(root, manifest, Some(name), Some(representative), "all")?;
        let packages = validate(&graph, false)?;
        let actual = packages
            .features
            .get(name)
            .ok_or(io::ErrorKind::InvalidData)?;
        if !self
            .enabled
            .iter()
            .all(|feature| actual.contains(feature.as_str()))
        {
            return Err(io::Error::other(format!(
                "FC-DEP-007 {name}/{representative} 本地功能展開與 Cargo 不符"
            )));
        }
        let mut failures = 0;
        for (selected, expected) in &self.cases {
            if !check_rules(&packages, name, (Some(selected), expected))? {
                failures += 1;
            }
        }
        Ok(failures)
    }
}

pub(super) fn partition(
    root: &Path,
    manifest: &str,
    name: &str,
    sets: Vec<Selection>,
) -> io::Result<Vec<Group>> {
    let metadata = matrix::declarations(root, manifest)?;
    let package = matrix::declared(&metadata, name)?;
    let features = package.get("features").ok_or(io::ErrorKind::InvalidData)?;
    let count = sets.len();
    let groups = group_by_features(features, sets)?;
    writeln!(
        io::stderr(),
        "{name} 共 {count} 組輸入，{} 組 Cargo 解析",
        groups.len()
    )?;
    Ok(groups)
}

fn group_by_features(features: &Value, sets: Vec<Selection>) -> io::Result<Vec<Group>> {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for selection in sets {
        let key = closure(features, &selection.0)?;
        groups.entry(key).or_default().push(selection);
    }
    Ok(groups
        .into_iter()
        .map(|(enabled, cases)| Group { enabled, cases })
        .collect())
}

fn closure(features: &Value, selected: &str) -> io::Result<BTreeSet<String>> {
    let mut pending = selected
        .split(',')
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    let mut enabled = BTreeSet::new();
    while let Some(name) = pending.pop() {
        if !enabled.insert(name.to_owned()) {
            continue;
        }
        let edges = features
            .get(name)
            .and_then(Value::as_array)
            .ok_or(io::ErrorKind::InvalidData)?;
        for edge in edges {
            let value = edge.as_str().ok_or(io::ErrorKind::InvalidData)?;
            if features.get(value).is_some() {
                pending.push(value);
            }
        }
    }
    Ok(enabled)
}
