use crate::{Result, util::*};
use std::collections::{BTreeMap, BTreeSet};

fn documented(text: &str) -> Result<Vec<String>> {
    let section = text
        .split_once("## Publication order")
        .ok_or("missing publication order")?
        .1
        .split("\n## ")
        .next()
        .ok_or("empty publication order")?;
    let mut order = Vec::new();
    for line in section.lines() {
        let Some((number, name)) = line.split_once(". ") else {
            continue;
        };
        if number.parse::<usize>().is_ok() {
            let name = name
                .strip_prefix('\x60')
                .and_then(|s| s.strip_suffix('\x60'))
                .ok_or("invalid publication order entry")?;
            order.push(name.to_owned());
        }
    }
    Ok(order)
}

fn validate(order: &[String], packages: &[(String, Vec<String>)]) -> Result<()> {
    let positions: BTreeMap<_, _> = order.iter().enumerate().map(|(i, n)| (n, i)).collect();
    let expected: BTreeSet<_> = packages.iter().map(|(name, _)| name).collect();
    if positions.len() != order.len()
        || positions.keys().copied().collect::<BTreeSet<_>>() != expected
    {
        return fail("publication order must list every published crate exactly once");
    }
    for (name, dependencies) in packages {
        for dep in dependencies {
            if dep != name && dep.starts_with("veliqo") {
                let position = positions.get(dep).ok_or("unlisted published dependency")?;
                if *position >= positions[name] {
                    return fail(format!("{dep} must be published before {name}"));
                }
            }
        }
    }
    Ok(())
}

pub fn check() -> Result<()> {
    let order = documented(&std::fs::read_to_string("docs/RELEASING.md")?)?;
    let metadata = metadata()?;
    let crate_root = root().join("crates");
    let mut packages = Vec::new();
    for package in metadata["packages"].as_array().ok_or("missing packages")? {
        let path = package["manifest_path"]
            .as_str()
            .ok_or("missing manifest path")?;
        if !std::path::Path::new(path).starts_with(&crate_root) {
            continue;
        }
        let name = package["name"]
            .as_str()
            .ok_or("missing package name")?
            .to_owned();
        let dependencies = package["dependencies"]
            .as_array()
            .ok_or("missing dependencies")?
            .iter()
            .filter(|dep| dep["kind"].is_null() || dep["kind"] == "build")
            .filter_map(|dep| dep["name"].as_str().map(str::to_owned))
            .collect();
        packages.push((name, dependencies));
    }
    validate(&order, &packages)?;
    println!("Publication order: {} crates", packages.len());
    Ok(())
}

#[cfg(test)]
#[path = "order_tests.rs"]
mod tests;
