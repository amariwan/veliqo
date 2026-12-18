use crate::{Result, agents, util::*};
use regex::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::path::{Component, Path};

fn tokens(text: &str) -> usize {
    text.chars().count().div_ceil(4).max(1)
}

fn bounded(text: &str, max: usize) -> String {
    if text.lines().count() <= max {
        text.to_owned()
    } else {
        format!(
            "{}\n\n[truncated at {max} lines]",
            text.lines().take(max).collect::<Vec<_>>().join("\n")
        )
    }
}

fn assemble(sources: &[(String, String)], budget: usize) -> (Vec<Value>, usize) {
    let mut seen = BTreeSet::new();
    let mut sections = Vec::new();
    let mut used = 0;
    for (label, text) in sources {
        let blocks: Vec<_> = text
            .split("\n\n")
            .filter_map(|block| {
                let key = block
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase();
                (!key.is_empty() && seen.insert(key)).then(|| block.trim())
            })
            .collect();
        if blocks.is_empty() {
            continue;
        }
        let mut content = blocks.join("\n\n");
        let mut count = tokens(&content);
        if used + count > budget {
            let allowance = (budget - used).saturating_sub(tokens("\n\n[truncated]"));
            if allowance <= 10 {
                break;
            }
            content = format!(
                "{}\n\n[truncated]",
                content
                    .chars()
                    .take(allowance * 4)
                    .collect::<String>()
                    .trim_end()
            );
            count = tokens(&content);
        }
        sections.push(json!({"source":label,"tokens":count,"content":content}));
        used += count;
        if used >= budget {
            break;
        }
    }
    (sections, used)
}

fn symbol(text: &str, name: &str) -> Result<Option<String>> {
    let pattern = Regex::new(&format!(
        r"(?m)^[ \t]*(?:pub(?:\([^)]*\))?[ \t]+)?(?:async[ \t]+)?(?:unsafe[ \t]+)?(?:fn|struct|enum|trait|const|static|type|mod)[ \t]+{}\b",
        regex::escape(name)
    ))?;
    let Some(found) = pattern.find(text) else {
        return Ok(None);
    };
    let start = found.start();
    let Some(offset) = text[found.end()..].find('{') else {
        let end = text[found.end()..]
            .find("\n\n")
            .map_or(text.len(), |n| found.end() + n);
        return Ok(Some(text[start..end].to_owned()));
    };
    let brace = found.end() + offset;
    let bytes = text.as_bytes();
    let (mut depth, mut i, mut state) = (0usize, brace, 0u8);
    while i < bytes.len() {
        let c = bytes[i];
        let next = bytes.get(i + 1).copied();
        match state {
            1 if c == b'\\' => {
                i += 1;
            }
            1 if c == b'"' => state = 0,
            2 if c == b'\n' => state = 0,
            3 if c == b'*' && next == Some(b'/') => {
                state = 0;
                i += 1;
            }
            0 => match c {
                b'"' => state = 1,
                b'/' if next == Some(b'/') => {
                    state = 2;
                    i += 1;
                }
                b'/' if next == Some(b'*') => {
                    state = 3;
                    i += 1;
                }
                b'{' => depth += 1,
                b'}' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return Ok(Some(text[start..=i].to_owned()));
                    }
                }
                _ => {}
            },
            _ => {}
        }
        i += 1;
    }
    Ok(Some(text[start..].to_owned()))
}

fn relative(path: &str) -> Result<&Path> {
    let path = Path::new(path);
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return fail("context paths must be relative to the workspace");
    }
    Ok(path)
}

fn rust_files(dir: &Path, paths: &mut Vec<String>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_symlink() || entry.file_name() == "target" {
            continue;
        }
        if kind.is_dir() {
            rust_files(&entry.path(), paths)?;
        } else if kind.is_file() && entry.path().extension().is_some_and(|x| x == "rs") {
            paths.push(entry.path().to_str().ok_or("non UTF8 path")?.to_owned());
        }
    }
    Ok(())
}

pub fn run(args: &[String]) -> Result<()> {
    let mut task = Vec::new();
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--files" {
            i += 1;
            while i < args.len() && !args[i].starts_with("--") {
                relative(&args[i])?;
                if !files.contains(&args[i]) {
                    files.push(args[i].clone());
                }
                i += 1;
            }
        } else if [
            "--symbol",
            "--budget",
            "--profile",
            "--max-file-lines",
            "--cache-dir",
        ]
        .contains(&args[i].as_str())
        {
            i += 2;
        } else if args[i].starts_with("--") {
            i += 1;
        } else {
            task.push(args[i].clone());
            i += 1;
        }
    }
    let task = if task.is_empty() {
        files.join(" ")
    } else {
        task.join(" ")
    };
    let file_refs: Vec<_> = files.iter().map(String::as_str).collect();
    let ranked = agents::rank(&task, &file_refs)?;
    let name = &ranked.first().ok_or("no matching skill")?.1;
    let skill = agents::skills()?
        .into_iter()
        .find(|s| s["name"].as_str() == Some(name))
        .ok_or("missing skill")?;
    let path = skill["path"].as_str().ok_or("missing skill path")?;
    let raw = std::fs::read_to_string(relative(path)?)?;
    let body = raw
        .split_once("\n---")
        .ok_or("invalid skill frontmatter")?
        .1
        .trim_start_matches('\n');
    let budget = option(args, "--budget")
        .map(str::parse)
        .transpose()?
        .filter(|n: &usize| *n > 0)
        .unwrap_or(match option(args, "--profile") {
            Some("small") => 1500,
            Some("review") => 6000,
            Some("release") => 8000,
            _ => 4000,
        });
    let max = option(args, "--max-file-lines")
        .map(str::parse)
        .transpose()?
        .unwrap_or(400);
    let mut sources = Vec::new();
    let mut missing = Vec::new();
    if Path::new("AGENTS.md").is_file() {
        sources.push(("AGENTS.md".into(), std::fs::read_to_string("AGENTS.md")?));
    }
    sources.push((name.clone(), body.to_owned()));
    if let Some(sym) = option(args, "--symbol") {
        let mut candidates = files.clone();
        if candidates.is_empty() {
            rust_files(Path::new("crates"), &mut candidates)?;
            candidates.sort();
        }
        let mut found = false;
        for file in candidates {
            if !Path::new(&file).is_file() {
                continue;
            }
            if let Some(snippet) = symbol(&std::fs::read_to_string(&file)?, sym)? {
                sources.push((format!("{sym} @ {file}"), bounded(&snippet, max)));
                found = true;
                break;
            }
        }
        if !found {
            missing.push(format!("symbol:{sym}"));
        }
    } else {
        for file in &files {
            if !Path::new(file).is_file() {
                missing.push(file.clone());
                continue;
            }
            sources.push((file.clone(), bounded(&std::fs::read_to_string(file)?, max)));
        }
    }
    for reference in agents::words(&skill, "references") {
        let p = Path::new(path)
            .parent()
            .ok_or("missing skill directory")?
            .join(relative(&reference)?);
        if p.is_file() {
            sources.push((reference, std::fs::read_to_string(p)?));
        }
    }
    let required = agents::mandatory(&task);
    let safety = ".agents/rules/safety.md";
    if !required.is_empty() && !required.contains(name) && Path::new(safety).is_file() {
        sources.push((
            "rules/safety.md (mandatory)".into(),
            std::fs::read_to_string(safety)?,
        ));
    }
    let registry = sha256(&std::fs::read(".agents/registry.toml")?);
    let source_hashes: Vec<_> = sources
        .iter()
        .map(|(label, text)| (label, sha256(text.as_bytes())))
        .collect();
    let quote = |s: &str| serde_json::to_string(s).expect("string serialization");
    let entries = source_hashes
        .iter()
        .map(|(label, hash)| format!("[{}, {}]", quote(label), quote(hash)))
        .collect::<Vec<_>>()
        .join(", ");
    let key_data = format!(
        "{{\"budget\": {budget}, \"registry\": {}, \"skill\": {}, \"sources\": [{entries}]}}",
        quote(&registry),
        quote(name)
    );
    let key = sha256(key_data.as_bytes());
    let cache_dir = relative(option(args, "--cache-dir").unwrap_or("target/agent-context"))?;
    let cache_path = cache_dir.join(format!("{key}.json"));
    let cached = !has(args, "--no-cache") && !has(args, "--refresh") && cache_path.is_file();
    let (sections, used) = if cached {
        let doc = json(&cache_path)?;
        if doc["key"] != key {
            return fail("context cache key mismatch");
        }
        (
            doc["sections"]
                .as_array()
                .ok_or("invalid context cache")?
                .clone(),
            doc["used_tokens"].as_u64().ok_or("invalid token count")? as usize,
        )
    } else {
        let (sections, used) = assemble(&sources, budget);
        if !has(args, "--no-cache") {
            write(
                &cache_path,
                serde_json::to_string_pretty(
                    &json!({"key":key,"sections":sections,"used_tokens":used}),
                )? + "\n",
            )?;
        }
        (sections, used)
    };
    if has(args, "--json") {
        println!(
            "{}",
            serde_json::to_string_pretty(
                &json!({"task":task,"selected_skill":name,"mandatory_skills":required,
            "budget_tokens":budget,"used_tokens":used,"revision":&key[..12],"cached":cached,"files":files,
            "missing_context":missing,"sections":sections})
            )?
        );
    } else {
        println!(
            "<!-- task context: {name}, ~{used}/{budget} tokens, revision={}, cache={} -->",
            &key[..12],
            if cached { "hit" } else { "miss" }
        );
        for item in missing {
            println!("<!-- MISSING CONTEXT: {item} -->");
        }
        for section in sections {
            println!(
                "\n<!-- {} (~{} tokens) -->\n",
                section["source"].as_str().unwrap_or(""),
                section["tokens"]
            );
            println!("{}", section["content"].as_str().unwrap_or(""));
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "agent_context_tests.rs"]
mod tests;
