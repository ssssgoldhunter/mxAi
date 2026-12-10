use crate::config::Config;
use serde::Serialize;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, Metadata};
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};

#[derive(Serialize)]
pub struct ModelInfo {
    pub relative_path: String,
    pub absolute_path: PathBuf,
    pub alias: String,
    pub size_bytes: u64,
    pub size_gb: f64,
    pub shard_count: u32,
    pub found_shards: usize,
}

#[derive(Serialize)]
pub struct Shard {
    pub file_name: String,
    pub path: PathBuf,
    pub size_bytes: u64,
}

pub fn common_dirs() -> Vec<String> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return vec![];
    };
    [
        ".lmstudio/models",
        ".ollama/models",
        ".cache/huggingface/hub",
        ".cache/lm-studio/models",
        "Library/Application Support/LM Studio/models",
    ]
    .into_iter()
    .map(|dir| home.join(dir))
    .filter(|path| path.is_dir())
    .filter_map(|path| path.into_os_string().into_string().ok())
    .collect()
}

fn roots(config: &Config) -> Vec<PathBuf> {
    config
        .model_dirs
        .iter()
        .map(PathBuf::from)
        .filter_map(|root| root.canonicalize().ok())
        .filter(|root| root.is_dir())
        .collect()
}

pub fn model_entry(path: &str) -> Result<(), String> {
    let candidate = Path::new(path);
    let normalized = path
        .trim_start_matches('/')
        .split('/')
        .all(|part| !matches!(part, "" | "." | ".."));
    if !normalized
        || !candidate
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::RootDir))
        || !is_gguf(candidate)
        || shard_parts(candidate).is_some_and(|(_, index, _)| index != 1)
    {
        return Err(format!("无效的 GGUF 模型入口：{path}"));
    }
    Ok(())
}

pub fn resolve(config: &Config, path: &str) -> Result<PathBuf, String> {
    model_entry(path)?;
    let path = config.models_dir.join(path);
    let canonical = path
        .canonicalize()
        .map_err(|err| format!("无法打开模型 {}：{err}", path.display()))?;
    if !canonical.is_file() || !roots(config).iter().any(|root| canonical.starts_with(root)) {
        return Err("模型必须位于已配置的扫描目录中".into());
    }
    Ok(path)
}

fn is_gguf(path: &Path) -> bool {
    path.extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
}

pub fn split_shard(stem: &str) -> Option<(&str, u32, u32)> {
    let (prefix, total) = stem.rsplit_once("-of-")?;
    let (base, index) = prefix.rsplit_once('-')?;
    if ![index, total]
        .iter()
        .all(|part| part.len() == 5 && part.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let (index, total) = (index.parse().ok()?, total.parse().ok()?);
    (!base.is_empty() && index > 0 && index <= total).then_some((base, index, total))
}

fn shard_parts(path: &Path) -> Option<(&str, u32, u32)> {
    path.file_stem()?.to_str().and_then(split_shard)
}

fn allowed_metadata(path: &Path, roots: &[PathBuf]) -> Option<Metadata> {
    if !is_gguf(path) {
        return None;
    }
    let canonical = path.canonicalize().ok()?;
    if !roots.iter().any(|root| canonical.starts_with(root)) {
        return None;
    }
    let meta = canonical.metadata().ok()?;
    meta.is_file().then_some(meta)
}

struct Bundle {
    entry: PathBuf,
    total: u32,
    parts: BTreeMap<u32, (PathBuf, Metadata)>,
}

fn bundle_files(files: Vec<(PathBuf, Metadata)>) -> Vec<Bundle> {
    let mut groups = BTreeMap::<(String, u32), BTreeMap<u32, (PathBuf, Metadata)>>::new();
    let mut bundles = Vec::new();
    for (path, meta) in files {
        if let Some((base, index, total)) = shard_parts(&path) {
            groups
                .entry((base.to_owned(), total))
                .or_default()
                .entry(index)
                .or_insert((path, meta));
        } else {
            bundles.push(Bundle {
                entry: path.clone(),
                total: 1,
                parts: BTreeMap::from([(1, (path, meta))]),
            });
        }
    }
    for ((_, total), parts) in groups {
        if let Some((entry, _)) = parts.get(&1) {
            bundles.push(Bundle {
                entry: entry.clone(),
                total,
                parts,
            });
        }
    }
    bundles
}

impl Bundle {
    fn size(&self) -> u64 {
        let mut identities = HashSet::new();
        self.parts
            .values()
            .filter(|(_, meta)| identities.insert((meta.dev(), meta.ino())))
            .map(|(_, meta)| meta.len())
            .fold(0, u64::saturating_add)
    }

    fn info(&self, config: &Config) -> Option<ModelInfo> {
        let primary = config.models_dir.canonicalize().ok();
        let relative_path = primary
            .as_ref()
            .and_then(|root| self.entry.strip_prefix(root).ok())
            .unwrap_or(&self.entry)
            .to_str()?
            .to_owned();
        let size_bytes = self.size();
        Some(ModelInfo {
            alias: config.preset(&relative_path).alias,
            relative_path,
            absolute_path: self.entry.clone(),
            size_bytes,
            size_gb: size_bytes as f64 / 1e9,
            shard_count: self.total,
            found_shards: self.parts.len(),
        })
    }
}

pub fn scan_models(config: &Config) -> Vec<ModelInfo> {
    let mut roots = roots(config);
    if let Ok(primary) = config.models_dir.canonicalize() {
        roots.sort_by_key(|root| root != &primary);
    }
    let mut stack: Vec<_> = roots.iter().rev().cloned().collect();
    let mut directories = HashSet::new();
    let mut models = BTreeMap::<(u64, u64), ModelInfo>::new();
    while let Some(dir) = stack.pop() {
        if !directories.insert(dir.clone()) {
            continue;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut files = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                stack.push(path);
            } else if let Some(meta) = allowed_metadata(&path, &roots) {
                files.push((path, meta));
            }
        }
        for bundle in bundle_files(files) {
            let Some(model) = bundle.info(config) else {
                continue;
            };
            let (_, first) = &bundle.parts[&1];
            match models.entry((first.dev(), first.ino())) {
                std::collections::btree_map::Entry::Vacant(entry) => {
                    entry.insert(model);
                }
                std::collections::btree_map::Entry::Occupied(mut entry)
                    if model.found_shards > entry.get().found_shards =>
                {
                    entry.insert(model);
                }
                _ => {}
            }
        }
    }
    let mut models: Vec<_> = models.into_values().collect();
    models.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
    models
}

pub fn inspect_bundle(config: &Config, path: &str) -> Result<(ModelInfo, Vec<Shard>), String> {
    let entry = resolve(config, path)?;
    let parent = entry
        .parent()
        .ok_or("模型路径没有上级目录")?
        .canonicalize()
        .map_err(|err| err.to_string())?;
    let entry = parent.join(entry.file_name().ok_or("模型路径没有文件名")?);
    let roots = roots(config);
    let files = if let Some((base, _, total)) = shard_parts(&entry) {
        fs::read_dir(&parent)
            .map_err(|err| err.to_string())?
            .flatten()
            .map(|file| file.path())
            .filter(|path| {
                shard_parts(path).is_some_and(|(name, _, count)| name == base && count == total)
            })
            .filter_map(|path| allowed_metadata(&path, &roots).map(|meta| (path, meta)))
            .collect()
    } else {
        vec![(
            entry.clone(),
            allowed_metadata(&entry, &roots).ok_or("无法读取模型文件")?,
        )]
    };
    let bundle = bundle_files(files)
        .into_iter()
        .find(|bundle| bundle.entry == entry)
        .ok_or("无法读取首个分片")?;
    let info = bundle.info(config).ok_or("模型路径不是 UTF-8")?;
    let parts = bundle
        .parts
        .into_values()
        .map(|(path, meta)| Shard {
            file_name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            path,
            size_bytes: meta.len(),
        })
        .collect();
    Ok((info, parts))
}
