use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const MAX_FILE_BYTES: usize = 128 * 1024;
const EXAMPLE: &str = r#"---
name: code-reviewer
description: 检查代码的正确性、可维护性与测试覆盖。
always_on: false
---
优先发现行为回归和数据一致性问题。按严重程度排序，说明证据和修复方法。
"#;

#[derive(Default, Deserialize)]
#[serde(default)]
struct Frontmatter {
    name: String,
    description: String,
    always_on: bool,
}

#[derive(Clone, Serialize)]
pub struct Skill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub always_on: bool,
    pub active: bool,
    pub valid: bool,
}

fn root(config: &Config) -> PathBuf {
    let fallback = Config::default().skills_dir.unwrap_or_default();
    let directory = match &config.skills_dir {
        Some(dir) if !dir.is_empty() => dir.clone(),
        _ => fallback,
    };
    PathBuf::from(directory)
}

pub fn directory(config: &Config) -> Result<PathBuf, String> {
    let directory = root(config);
    if !directory.is_absolute() {
        return Err("Skills 目录必须是绝对路径".into());
    }
    if !directory.exists() {
        let example = directory.join("code-reviewer");
        fs::create_dir_all(&example).map_err(|e| e.to_string())?;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(example.join("SKILL.md"))
        {
            Ok(mut file) => file
                .write_all(EXAMPLE.as_bytes())
                .map_err(|e| e.to_string())?,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    directory.canonicalize().map_err(|e| e.to_string())
}

fn frontmatter(mut reader: impl BufRead) -> Result<(Frontmatter, usize), String> {
    let mut line = String::new();
    let mut offset = reader.read_line(&mut line).map_err(|e| e.to_string())?;
    if line.trim() != "---" {
        return Ok((Frontmatter::default(), 0));
    }
    let mut header = String::new();
    loop {
        line.clear();
        let count = reader.read_line(&mut line).map_err(|e| e.to_string())?;
        if count == 0 {
            return Err("SKILL.md 缺少 Frontmatter 结束标记".into());
        }
        offset += count;
        if line.trim() == "---" {
            break;
        }
        header.push_str(&line);
    }
    let meta = if header.trim().is_empty() {
        Frontmatter::default()
    } else {
        serde_yaml::from_str(&header).map_err(|e| format!("SKILL.md Frontmatter 无效：{e}"))?
    };
    Ok((meta, offset))
}

fn summary(id: String, active: bool, parsed: Result<(Frontmatter, usize), String>) -> Skill {
    let (meta, valid) = match parsed {
        Ok((meta, _)) => (meta, true),
        Err(description) => (
            Frontmatter {
                description,
                ..Default::default()
            },
            false,
        ),
    };
    Skill {
        name: if meta.name.trim().is_empty() {
            id.clone()
        } else {
            meta.name
        },
        description: meta.description,
        always_on: meta.always_on,
        active: valid && active,
        id,
        valid,
    }
}

pub struct Catalog {
    pub root: PathBuf,
    pub skills: Vec<Skill>,
}

pub fn scan(config: &Config) -> Result<Catalog, String> {
    let root = directory(config)?;
    let mut pending = vec![root.clone()];
    let mut skills = Vec::new();
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let kind = entry.file_type().map_err(|e| e.to_string())?;
            if kind.is_dir() && !entry.file_name().to_string_lossy().starts_with('.') {
                pending.push(entry.path());
            } else if kind.is_file() && entry.file_name() == "SKILL.md" && dir != root {
                let Ok(file) = File::open(entry.path()) else {
                    continue;
                };
                if !file
                    .metadata()
                    .is_ok_and(|meta| meta.len() <= MAX_FILE_BYTES as u64)
                {
                    continue;
                }
                let id = dir
                    .strip_prefix(&root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let active = config.active_skills.contains(&id);
                let parsed = frontmatter(
                    BufReader::with_capacity(4096, file).take((MAX_FILE_BYTES + 1) as u64),
                );
                skills.push(summary(id, active, parsed));
            }
        }
    }
    skills.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(Catalog { root, skills })
}

fn skill_file(root: &Path, id: &str) -> Result<PathBuf, String> {
    let dir = root.join(id).canonicalize().map_err(|e| e.to_string())?;
    if dir == root || dir.strip_prefix(root).ok() != Some(Path::new(id)) {
        return Err("无效的 Skill 路径".into());
    }
    Ok(dir.join("SKILL.md"))
}

pub fn source(root: &Path, id: &str) -> Result<String, String> {
    let path = skill_file(root, id)?;
    if !path
        .symlink_metadata()
        .is_ok_and(|metadata| metadata.file_type().is_file())
    {
        return Err("Skill 文件不存在或不是普通文件".into());
    }
    let mut content = String::new();
    File::open(path)
        .and_then(|file| {
            file.take((MAX_FILE_BYTES + 1) as u64)
                .read_to_string(&mut content)
        })
        .map_err(|e| e.to_string())?;
    if content.len() > MAX_FILE_BYTES {
        return Err("SKILL.md 超过 128 KiB".into());
    }
    Ok(content)
}

pub fn body(root: &Path, id: &str, limit: usize) -> Result<(String, bool), String> {
    let source = source(root, id)?;
    let (_, start) = frontmatter(source.as_bytes())?;
    let mut chars = source[start..].trim().chars();
    let body: String = chars.by_ref().take(limit).collect();
    Ok((body, chars.next().is_some()))
}

pub fn save(config: &Config, id: String, source: String) -> Result<Skill, String> {
    if source.len() > MAX_FILE_BYTES {
        return Err("SKILL.md 超过 128 KiB".into());
    }
    let active = config.active_skills.contains(&id);
    let parsed = frontmatter(source.as_bytes())?;
    let path = skill_file(&directory(config)?, &id)?;
    let mut file =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| e.to_string())?;
    file.write_all(source.as_bytes())
        .map_err(|e| e.to_string())?;
    file.persist(path).map_err(|e| e.to_string())?;
    Ok(summary(id, active, Ok(parsed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listing_large_skills_omits_bodies_and_editor_reads_original() {
        let fixture = tempfile::tempdir().unwrap();
        let content = format!(
            "---\nname: fixture\ndescription: summary\n---\n{}",
            "文本".repeat(16_384)
        );
        let config = Config {
            skills_dir: Some(fixture.path().to_string_lossy().into_owned()),
            active_skills: vec!["skill-0".into()],
            ..Config::default()
        };
        for i in 0..16 {
            let folder = fixture.path().join(format!("skill-{i}"));
            fs::create_dir(&folder).unwrap();
            fs::write(folder.join("SKILL.md"), &content).unwrap();
        }

        let catalog = scan(&config).unwrap();
        let encoded = serde_json::to_vec(&catalog.skills).unwrap();
        assert_eq!(catalog.skills.len(), 16);
        assert!(catalog.skills[0].active);
        assert!(encoded.len() < 2 * 1024);
        assert_eq!(source(&catalog.root, "skill-0").unwrap(), content);
        assert_eq!(
            body(&catalog.root, "skill-0", 4).unwrap(),
            ("文本文本".into(), true)
        );
        assert!(source(&catalog.root, "../../").is_err());
        println!(
            "Skill listing: {} bytes for {} bytes of source",
            encoded.len(),
            content.len() * 16
        );
    }
}
