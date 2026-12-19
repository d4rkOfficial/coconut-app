//! 插件系统 V2：每个插件是 `plugins/<id>/` 目录，清单写在 `manifest.json`，
//! 入口是包内单文件脚本。本模块只负责「插件是什么」：清单校验、目录扫描、状态落盘；
//! 真正运行脚本的是 `plugin_rt.rs`。

use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

/// 当前插件清单版本。启动器只加载 `apiVersion: 2` 的包。
pub const API_VERSION: u32 = 2;

/// 插件可申请的权限。权限由 Rust 侧强制。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord)]
pub enum Permission {
    /// Coconut.page.run / 浮层 script / 浮层显隐 / CSS 注入
    Page,
    /// Coconut.tools.call / Coconut.toolbox.exit
    Toolbox,
    /// Coconut.net.fetch / Coconut.net.webSocket
    Network,
    /// Coconut.storage
    Storage,
    /// Coconut.ui（浮层 / CSS / rAF）
    Ui,
    /// Coconut.http.createServer
    Server,
    /// 原始 WS 帧（onEvent 的 frame 事件）
    Events,
}

impl Permission {
    pub const ALL: &[Permission] = &[
        Permission::Page,
        Permission::Toolbox,
        Permission::Network,
        Permission::Storage,
        Permission::Ui,
        Permission::Server,
        Permission::Events,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Permission::Page => "page",
            Permission::Toolbox => "toolbox",
            Permission::Network => "network",
            Permission::Storage => "storage",
            Permission::Ui => "ui",
            Permission::Server => "server",
            Permission::Events => "events",
        }
    }

    pub fn parse(value: &str) -> Option<Permission> {
        Some(match value.trim().to_ascii_lowercase().as_str() {
            "page" => Permission::Page,
            "toolbox" => Permission::Toolbox,
            "network" => Permission::Network,
            "storage" => Permission::Storage,
            "ui" => Permission::Ui,
            "server" => Permission::Server,
            "events" => Permission::Events,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PluginMeta {
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub api_version: u32,
    pub entry: String,
    pub permissions: Vec<Permission>,
}

impl PluginMeta {
    pub fn has(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }
}

/// 一个已加载的插件包。
#[derive(Clone, Debug)]
pub struct Plugin {
    /// 目录名，同时是插件 id
    pub id: String,
    /// 插件包目录
    pub path: Option<PathBuf>,
    pub source: String,
    pub meta: PluginMeta,
    pub builtin: bool,
}

#[derive(Debug, Deserialize)]
struct ManifestFile {
    #[serde(rename = "apiVersion")]
    api_version: Option<u32>,
    id: Option<String>,
    name: Option<String>,
    #[serde(default)]
    version: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    entry: Option<String>,
    #[serde(default)]
    permissions: Vec<String>,
}

fn default_entry() -> String {
    "index.js".to_string()
}

fn valid_id(id: &str) -> bool {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if id.len() > 64 || !first.is_ascii_alphanumeric() {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn safe_entry(entry: &str) -> bool {
    let path = Path::new(entry);
    !entry.trim().is_empty()
        && !path.is_absolute()
        && !path.components().any(|part| {
            matches!(
                part,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

/// 从磁盘加载一个插件包目录。
pub fn load_plugin(dir: &Path) -> Result<Plugin, String> {
    let id = dir
        .file_name()
        .map(|value| value.to_string_lossy().to_string())
        .unwrap_or_default();
    if !valid_id(&id) {
        return Err(format!("插件目录名不合法：{id}"));
    }
    let manifest_path = dir.join("manifest.json");
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("读取插件清单 {} 失败：{error}", manifest_path.display()))?;
    let manifest_text = manifest_text.trim_start_matches('\u{feff}');
    let manifest: ManifestFile = serde_json::from_str(manifest_text)
        .map_err(|error| format!("插件清单 JSON 无效：{error}"))?;

    let api_version = manifest.api_version.unwrap_or(0);
    if api_version != API_VERSION {
        return Err(format!(
            "插件清单 apiVersion 必须为 {API_VERSION}（实际 {api_version}）"
        ));
    }
    if let Some(declared) = manifest.id.as_deref() {
        if declared != id {
            return Err(format!("插件清单 id（{declared}）与目录名（{id}）不一致"));
        }
    }
    let name = manifest
        .name
        .unwrap_or_default()
        .trim()
        .to_string();
    if name.is_empty() {
        return Err("插件清单缺少 name".to_string());
    }

    let entry = manifest.entry.unwrap_or_else(default_entry);
    if !safe_entry(&entry) {
        return Err(format!("插件入口路径不合法：{entry}"));
    }
    let entry_path = dir.join(&entry);
    let source = std::fs::read_to_string(&entry_path)
        .map_err(|error| format!("读取插件入口 {} 失败：{error}", entry_path.display()))?;
    let source = source.trim_start_matches('\u{feff}').to_string();
    if source.trim().is_empty() {
        return Err("插件入口是空的".to_string());
    }

    let mut permissions: Vec<Permission> = Vec::new();
    for raw in &manifest.permissions {
        let item = raw.trim();
        if item.is_empty() {
            continue;
        }
        if item.eq_ignore_ascii_case("all") {
            for permission in Permission::ALL {
                if !permissions.contains(permission) {
                    permissions.push(*permission);
                }
            }
            continue;
        }
        let Some(permission) = Permission::parse(item) else {
            return Err(format!("未知权限：{item}"));
        };
        if !permissions.contains(&permission) {
            permissions.push(permission);
        }
    }
    permissions.sort();

    let meta = PluginMeta {
        name,
        version: if manifest.version.trim().is_empty() {
            "0.0.0".to_string()
        } else {
            manifest.version.trim().to_string()
        },
        description: manifest.description,
        author: manifest.author,
        api_version,
        entry,
        permissions,
    };

    Ok(Plugin {
        id,
        path: Some(dir.to_path_buf()),
        source,
        meta,
        builtin: false,
    })
}

/// 扫描插件目录里的子目录（跳过隐藏目录、`_` 开头的模板、storage / logs）。
pub fn scan_plugins(dir: &Path) -> Vec<Plugin> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            path.file_name()
                .map(|name| {
                    let name = name.to_string_lossy();
                    !name.starts_with('.')
                        && !name.starts_with('_')
                        && name != "storage"
                        && name != "logs"
                })
                .unwrap_or(false)
        })
        .collect();
    dirs.sort();
    dirs.iter().filter_map(|path| load_plugin(path).ok()).collect()
}

/// 每个插件的启用状态 / 连续错误数，落在 `plugins/state.json`。
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginState {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// 连续失败次数（成功一次就清零），到 3 次自动停用
    #[serde(default)]
    pub errors: u32,
    #[serde(default)]
    pub last_error: String,
    /// 手动「伪删除」标记：把 state.json 里这个字段改成 true 就会从插件列表里消失。
    #[serde(default)]
    pub removed: bool,
}

fn default_true() -> bool {
    true
}

impl Default for PluginState {
    fn default() -> Self {
        Self {
            enabled: true,
            errors: 0,
            last_error: String::new(),
            removed: false,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PluginStates {
    #[serde(default)]
    pub plugins: std::collections::BTreeMap<String, PluginState>,
}

impl PluginStates {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<PluginStates>(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        std::fs::write(path, serde_json::to_vec_pretty(self).unwrap_or_default())
            .map_err(|error| format!("保存插件状态失败：{error}"))
    }

    pub fn state(&self, id: &str) -> PluginState {
        self.plugins.get(id).cloned().unwrap_or_default()
    }

    pub fn get_mut(&mut self, id: &str) -> &mut PluginState {
        self.plugins.entry(id.to_string()).or_default()
    }
}

/// 插件列表里给前端看的形状（serde 序列化给启动页）。
#[derive(Clone, Debug, Serialize)]
pub struct PluginInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub author: String,
    pub api_version: u32,
    pub entry: String,
    pub permissions: Vec<String>,
    pub builtin: bool,
    pub enabled: bool,
    pub errors: u32,
    pub last_error: String,
    pub path: String,
}

impl PluginInfo {
    pub fn from_plugin(plugin: &Plugin, state: &PluginState) -> Self {
        Self {
            id: plugin.id.clone(),
            name: plugin.meta.name.clone(),
            version: plugin.meta.version.clone(),
            description: plugin.meta.description.clone(),
            author: plugin.meta.author.clone(),
            api_version: plugin.meta.api_version,
            entry: plugin.meta.entry.clone(),
            permissions: plugin
                .meta
                .permissions
                .iter()
                .map(|permission| permission.as_str().to_string())
                .collect(),
            builtin: plugin.builtin,
            enabled: state.enabled,
            errors: state.errors,
            last_error: state.last_error.clone(),
            path: plugin
                .path
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "coconut-plugin-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).expect("mkdir");
        root
    }

    fn write_package(root: &Path, id: &str, manifest: &str, source: &str) {
        let dir = root.join(id);
        std::fs::create_dir_all(&dir).expect("mkdir package");
        std::fs::write(dir.join("manifest.json"), manifest).expect("write manifest");
        std::fs::write(dir.join("index.js"), source).expect("write entry");
    }

    #[test]
    fn loads_manifest_v2_and_permissions() {
        let root = temp_root("manifest");
        write_package(
            &root,
            "eye-care",
            r#"{
                "apiVersion": 2,
                "id": "eye-care",
                "name": "护眼滤镜",
                "version": "1.2.0",
                "description": "暖色滤镜",
                "author": "测试",
                "entry": "index.js",
                "permissions": ["toolbox", "page", "ui"]
            }"#,
            "Coconut.define({ onStart() {} })",
        );
        let plugin = load_plugin(&root.join("eye-care")).expect("load");
        assert_eq!(plugin.id, "eye-care");
        assert_eq!(plugin.meta.name, "护眼滤镜");
        assert_eq!(plugin.meta.version, "1.2.0");
        assert_eq!(plugin.meta.author, "测试");
        assert_eq!(plugin.meta.api_version, 2);
        assert_eq!(plugin.meta.entry, "index.js");
        assert!(plugin.meta.has(Permission::Page));
        assert!(plugin.meta.has(Permission::Toolbox));
        assert!(plugin.meta.has(Permission::Ui));
        assert!(!plugin.meta.has(Permission::Network));
        assert_eq!(
            plugin.meta.permissions,
            vec![Permission::Page, Permission::Toolbox, Permission::Ui]
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn all_expands_to_every_permission() {
        let root = temp_root("all");
        write_package(
            &root,
            "p",
            r#"{ "apiVersion": 2, "name": "P", "permissions": ["all", "page"] }"#,
            "1;",
        );
        let plugin = load_plugin(&root.join("p")).expect("load");
        assert_eq!(plugin.meta.permissions, Permission::ALL.to_vec());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_old_shape_and_bad_manifests() {
        let root = temp_root("reject");
        write_package(
            &root,
            "old",
            r#"{ "apiVersion": 1, "name": "Old" }"#,
            "1;",
        );
        assert!(load_plugin(&root.join("old")).is_err());

        write_package(
            &root,
            "mismatch",
            r#"{ "apiVersion": 2, "id": "other", "name": "M" }"#,
            "1;",
        );
        assert!(load_plugin(&root.join("mismatch")).is_err());

        write_package(
            &root,
            "unknown",
            r#"{ "apiVersion": 2, "name": "U", "permissions": ["dom"] }"#,
            "1;",
        );
        assert!(load_plugin(&root.join("unknown")).is_err());

        let escape = root.join("escape");
        std::fs::create_dir_all(&escape).unwrap();
        std::fs::write(
            escape.join("manifest.json"),
            r#"{ "apiVersion": 2, "name": "E", "entry": "../x.js" }"#,
        )
        .unwrap();
        assert!(load_plugin(&escape).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn scan_reads_package_dirs_only_and_sorts() {
        let root = temp_root("scan");
        write_package(&root, "b", r#"{ "apiVersion": 2, "name": "B" }"#, "1;");
        write_package(&root, "a", r#"{ "apiVersion": 2, "name": "A" }"#, "1;");
        write_package(
            &root,
            "_template",
            r#"{ "apiVersion": 2, "name": "T" }"#,
            "1;",
        );
        std::fs::create_dir_all(root.join("storage")).unwrap();
        std::fs::write(root.join("legacy.js"), "// @name Legacy\n").unwrap();
        let plugins = scan_plugins(&root);
        assert_eq!(plugins.len(), 2);
        assert_eq!(plugins[0].id, "a");
        assert_eq!(plugins[1].meta.name, "B");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn states_roundtrip() {
        let root = temp_root("state");
        let path = root.join("state.json");
        let mut states = PluginStates::default();
        states.get_mut("free-models").enabled = false;
        states.get_mut("free-models").errors = 2;
        states.save(&path).expect("save");
        let loaded = PluginStates::load(&path);
        assert!(!loaded.state("free-models").enabled);
        assert_eq!(loaded.state("free-models").errors, 2);
        assert!(loaded.state("missing").enabled);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn quickjs_runs_and_exposes_host_functions() {
        use rquickjs::{Context, Function, Object, Runtime};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        let runtime = Runtime::new().expect("runtime");
        let context = Context::full(&runtime).expect("context");
        let hits = Arc::new(AtomicUsize::new(0));
        let counter = hits.clone();
        context.with(|ctx| {
            let value: i32 = ctx.eval("1 + 2 * 3").expect("eval");
            assert_eq!(value, 7);

            let host = Object::new(ctx.clone()).expect("object");
            host.set(
                "log",
                Function::new(ctx.clone(), move |message: String| {
                    assert_eq!(message, "hi");
                    counter.fetch_add(1, Ordering::SeqCst);
                })
                .expect("function"),
            )
            .expect("set log");
            ctx.globals().set("host", host).expect("set host");
            let out: String = ctx.eval("host.log('hi'); 'ok'").expect("eval host");
            assert_eq!(out, "ok");
        });
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }
}
