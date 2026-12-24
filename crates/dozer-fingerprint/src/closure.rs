// 由 `build.rs` 与测试共同 include,不要写模块级文档注释(`//!`)。
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// 本仓库 crate 里不参与编译进二进制的目录。
const SKIPPED: &[&str] = &[
    "tests",
    "examples",
    "benches",
    "web",
    "node_modules",
    "target",
];

pub struct Inputs {
    /// 本仓库 crate 名。
    pub local: BTreeSet<String>,
    /// 外部包 `名称 版本 来源 校验和`。
    pub external: BTreeSet<String>,
    /// 参与哈希的文件(相对仓库根,已排序)。
    pub files: BTreeSet<PathBuf>,
    /// 构建脚本要监视的路径。
    pub watch: BTreeSet<PathBuf>,
}

type Error = Box<dyn std::error::Error>;

struct Locked {
    version: String,
    origin: String,
    dependencies: Vec<String>,
}

pub fn inputs(root: &Path, start: &str) -> Result<Inputs, Error> {
    let lock_path = root.join("Cargo.lock");
    let lock: toml::Table = std::fs::read_to_string(&lock_path)?.parse()?;
    let text = |t: &toml::Value, key: &str| {
        t.get(key)
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let mut packages: BTreeMap<String, Vec<Locked>> = BTreeMap::new();
    for package in lock
        .get("package")
        .and_then(|p| p.as_array())
        .ok_or("锁文件缺 package")?
    {
        let dependencies = package
            .get("dependencies")
            .and_then(|d| d.as_array())
            .map(|d| {
                d.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        packages
            .entry(text(package, "name"))
            .or_default()
            .push(Locked {
                version: text(package, "version"),
                origin: format!("{} {}", text(package, "source"), text(package, "checksum")),
                dependencies,
            });
    }

    let mut out = Inputs {
        local: BTreeSet::new(),
        external: BTreeSet::new(),
        files: BTreeSet::new(),
        watch: BTreeSet::from([lock_path]),
    };
    let mut seen = BTreeSet::new();
    // 依赖写法同锁文件:`名称` 或 `名称 版本`。
    let mut queue = vec![start.to_string()];
    while let Some(entry) = queue.pop() {
        let mut words = entry.split(' ');
        let name = words.next().unwrap_or_default().to_string();
        let wanted = words.next();
        for locked in packages.get(&name).into_iter().flatten() {
            if wanted.is_some_and(|v| v != locked.version)
                || !seen.insert((name.clone(), locked.version.clone()))
            {
                continue;
            }
            let dir = root.join("crates").join(&name);
            if dir.join("Cargo.toml").is_file() {
                out.local.insert(name.clone());
                // 锁文件把本仓库 crate 的 dev 依赖也混在一起,这里按清单过滤。
                let wanted = manifest_dependencies(&dir.join("Cargo.toml"))?;
                queue.extend(
                    locked
                        .dependencies
                        .iter()
                        .filter(|d| wanted.contains(d.split(' ').next().unwrap_or_default()))
                        .cloned(),
                );
                for child in std::fs::read_dir(&dir)? {
                    let child = child?.path();
                    let file_name = child.file_name().and_then(|n| n.to_str()).unwrap_or("");
                    if SKIPPED.contains(&file_name) || file_name.starts_with('.') {
                        continue;
                    }
                    out.watch.insert(child.clone());
                    collect_files(root, &child, &mut out.files)?;
                }
            } else {
                out.external
                    .insert(format!("{name} {} {}", locked.version, locked.origin));
                queue.extend(locked.dependencies.iter().cloned());
            }
        }
    }
    if !out.local.contains(start) {
        return Err(format!("找不到 {start}").into());
    }
    Ok(out)
}

/// 清单里非 dev 依赖的包名(`package =` 重命名取真名)。
fn manifest_dependencies(path: &Path) -> Result<BTreeSet<String>, Error> {
    let manifest: toml::Table = std::fs::read_to_string(path)?.parse()?;
    let mut names = BTreeSet::new();
    let mut add = |table: Option<&toml::Value>| {
        for (key, value) in table.and_then(|t| t.as_table()).into_iter().flatten() {
            let real = value.get("package").and_then(|p| p.as_str()).unwrap_or(key);
            names.insert(real.to_string());
        }
    };
    add(manifest.get("dependencies"));
    add(manifest.get("build-dependencies"));
    for target in manifest
        .get("target")
        .and_then(|t| t.as_table())
        .into_iter()
        .flat_map(|t| t.values())
    {
        add(target.get("dependencies"));
        add(target.get("build-dependencies"));
    }
    Ok(names)
}

fn collect_files(root: &Path, path: &Path, files: &mut BTreeSet<PathBuf>) -> Result<(), Error> {
    if path.is_dir() {
        for child in std::fs::read_dir(path)? {
            collect_files(root, &child?.path(), files)?;
        }
    } else if path.file_name().is_some_and(|n| n != ".DS_Store") {
        files.insert(path.strip_prefix(root)?.to_path_buf());
    }
    Ok(())
}

pub fn digest(root: &Path, inputs: &Inputs) -> Result<String, Error> {
    let mut hasher = Sha256::new();
    for package in &inputs.external {
        hasher.update(package.as_bytes());
        hasher.update([0]);
    }
    for file in &inputs.files {
        let content = std::fs::read(root.join(file))?;
        hasher.update(file.to_string_lossy().as_bytes());
        hasher.update([0]);
        hasher.update((content.len() as u64).to_le_bytes());
        hasher.update(&content);
    }
    Ok(hasher
        .finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf()
    }

    /// 钉住输入范围:漏算会导致守护进程变了却不提示重启。
    #[test]
    fn the_scope_covers_the_daemon_and_leaves_the_gui_out() {
        let inputs = inputs(&root(), "dozerd").unwrap();
        for name in [
            "dozerd",
            "dozer-core",
            "dozer-model",
            "dozer-services",
            "dozer-store-project",
        ] {
            assert!(inputs.local.contains(name), "{name} 应在范围内");
        }
        for name in ["dozer-app", "dozer-client", "dozer-mcp", "dozer-panel-todo"] {
            assert!(!inputs.local.contains(name), "{name} 不应在范围内");
        }
        for external in ["rusqlite ", "portable-pty ", "bytehost-apps ", "bytegit "] {
            assert!(
                inputs.external.iter().any(|p| p.starts_with(external)),
                "{external}"
            );
        }
        assert!(
            inputs
                .files
                .contains(Path::new("crates/dozerd/src/todo.rs"))
        );
        assert!(
            inputs
                .files
                .contains(Path::new("crates/dozer-core/src/protocol.rs"))
        );
        assert!(
            !inputs
                .files
                .iter()
                .any(|f| f.starts_with("crates/dozerd/tests"))
        );
    }

    /// 范围内的(非测试)代码不能引用自己 crate 目录之外的文件,否则那些文件不进指纹。
    #[test]
    fn nothing_in_scope_includes_files_from_outside_its_crate() {
        let root = root();
        for file in inputs(&root, "dozerd").unwrap().files {
            if file.extension().is_none_or(|e| e != "rs") {
                continue;
            }
            let text = std::fs::read_to_string(root.join(&file)).unwrap();
            let shipped = text.split("#[cfg(test)]").next().unwrap_or_default();
            for path in shipped
                .split("include_str!(\"")
                .skip(1)
                .chain(shipped.split("include_bytes!(\"").skip(1))
                .filter_map(|rest| rest.split('"').next())
            {
                // `crates/<名>/…`:向上的层数不能超过文件在自己 crate 里的深度。
                let depth = file.components().count() - 3;
                let ups = path.split('/').take_while(|p| *p == "..").count();
                assert!(ups <= depth, "{file:?} 引用了 crate 之外的 {path}");
            }
        }
    }

    #[test]
    fn the_digest_follows_content() {
        let root = root();
        let mut inputs = inputs(&root, "dozerd").unwrap();
        let before = digest(&root, &inputs).unwrap();
        assert_eq!(before, digest(&root, &inputs).unwrap());
        inputs.files.remove(Path::new("crates/dozerd/src/todo.rs"));
        assert_ne!(before, digest(&root, &inputs).unwrap());
    }
}
