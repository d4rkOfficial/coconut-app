use axum::{
    body::{to_bytes, Body},
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        DefaultBodyLimit, Path as AxumPath, RawQuery, State,
    },
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get},
    Json, Router,
};
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::Manager;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot, Mutex, RwLock};
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};

use crate::i18n::{tr, Lang};
use crate::plugin_host::Plugins;
use crate::plugin_rt::PluginBridge;

pub const TOOLBOX_PORT: u16 = 47821;
pub const WS_PORT: u16 = 8765;
/// 工坊同站反代端口：工坊官方域在 iframe 里是跨站，Cookie 会因 SameSite 丢失；
/// 换成 127.0.0.1 的另一个端口就变成同站（SameSite 只看站点，不看端口）。
pub const WORKSHOP_PORT: u16 = 47822;
const API_UPSTREAM: &str = "https://wuwa-afyg-tool.200503.xyz";
/// 工坊（分享站）游戏数据接口：工具箱新版本的数据源。
const GAME_API_UPSTREAM: &str = "https://wuwa-afyg-share.200503.xyz/api/game";
const DIST_MANIFEST_URL: &str =
    "https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download/manifest.json";
const DIST_ARCHIVE_URL: &str =
    "https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download/toolbox.tar.gz";
// GitHub Release 资产走 release-assets.githubusercontent.com，部分网络会重置连接。
// 直连失败后依次尝试这些 GitHub 加速镜像；镜像只是兜底，不参与 manifest 检查。
const DIST_ARCHIVE_MIRRORS: &[&str] = &["https://gh-proxy.com/", "https://ghfast.top/"];
// 免费模型由 SDK 插件自带 HTTP 服务，启动器不再内置 opencode 代理。
/// 下载 / 读清单时「多久收不到数据」就放弃当前来源，转下一个镜像。
const STREAM_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const MIRROR_SWITCHED: &str = "__mirror_switched__";
/// 用户点了「停止更新」：检查 / 更新用的所有长任务都返回这个标记，
/// 前端据此显示「已停止更新」而不是「检查失败」。
pub const CANCELLED: &str = "__cancelled__";
/// 工具箱自带 PWA Service Worker，会预缓存 `/` 和 `_app` 资源。
/// 启动器每次进工具箱都换一份「空壳 + 清预缓存」的 sw.js：
/// 旧版本被缓存住、必须 Ctrl+Shift+R 才能看到新版本，就是它干的。
const SW_KILL: &str = r#"/* 启动器接管：静态文件由本地服务直接提供，工具箱不需要 Service Worker 离线缓存。
   这里把旧版本 Workbox 预缓存全部清掉（保留业务自己的图片缓存），并让 SW 变成不拦截任何请求的空壳。 */
self.addEventListener('install', () => self.skipWaiting());
self.addEventListener('activate', (event) => {
  event.waitUntil((async () => {
    let cleared = false;
    try {
      const names = await caches.keys();
      for (const name of names) {
        if (!/workbox|precache/i.test(name)) continue;
        if (await caches.delete(name)) cleared = true;
      }
    } catch (error) {}
    try {
      await self.clients.claim();
    } catch (error) {}
    if (!cleared) return;
    try {
      const clients = await self.clients.matchAll({ type: 'window' });
      for (const client of clients) client.navigate(client.url).catch(() => {});
    } catch (error) {}
  })());
});
"#;
// 注入工具箱的沉浸式外壳脚本（script 工具 action=run）。
const SHELL_INJECT: &str = include_str!("shell_inject.js");
/// 沉浸式标题栏的缩放范围（Ctrl + - / = 调整，步进 5%）。
const ZOOM_MIN: f64 = 0.9;
const ZOOM_MAX: f64 = 1.2;

#[derive(Default, Clone, Serialize, Deserialize)]
pub struct GameData {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub fetched_at: String,
    #[serde(default)]
    pub entries: HashMap<String, Value>,
}

pub struct ServerState {
    pub static_dir: PathBuf,
    pub data_dir: PathBuf,
    pub game_file: PathBuf,
    /// 本地化的图标（解压后的 webp）
    pub icons_dir: PathBuf,
    pub game: RwLock<GameData>,
    pub client: reqwest::Client,
    pub mirror_index: AtomicUsize,
    pub mirror_gen: AtomicUsize,
    pub theme: RwLock<String>,
    pub commit: RwLock<String>,
    pub build: RwLock<String>,
    pub progress: RwLock<String>,
    pub ready: AtomicBool,
    pub error: RwLock<String>,
    pub ws: WsHub,
    pub app: RwLock<Option<tauri::AppHandle>>,
    /// 工具箱整体缩放，只支持 100% / 120% 两档；用 f64 的位表示存进原子量。
    pub zoom: AtomicU64,
    /// 游戏数据是否正在后台拉取。
    pub crawling: AtomicBool,
    /// 工坊反代的当前上游（由 iframe 的 `?__coconut_target=` 设置，绝对路径请求沿用它）。
    pub workshop_target: RwLock<Option<String>>,
    /// 工具箱静态包是否正在下载 / 替换（自动更新与手动更新互斥）。
    pub updating: AtomicBool,
    /// 取消令牌：用户每点一次「停止更新」就 +1，长任务比对开始时的值判断是否被停掉。
    pub cancel_gen: AtomicUsize,
    /// 正在进行的「检查更新 / 更新」任务数（工具箱 + 游戏数据），启动页据此把启动按钮切成停止。
    pub activity: AtomicUsize,
    /// 插件管理器（内置 + 用户插件）。
    pub plugins: Plugins,
    /// console.* 的环形缓冲（内置调试终端轮询）。
    pub console: crate::console_bus::ConsoleBus,
    /// 启动页语言（前端按系统语言探测后通过 set_language 告诉这边）
    pub lang: RwLock<Lang>,
    /// WS 帧广播：debug 插件订阅用。
    pub frames: tokio::sync::broadcast::Sender<Value>,
    /// 最后一个「有 script 工具的」页面会话：插件的宿主调用优先用它，
    /// 免去「刚建立 / 正要关闭」那一瞬间在 hub 里找不到会话的尴尬。
    pub page_session: RwLock<Option<Arc<WsSession>>>,
    /// 上面这个开关的落盘位置（data_dir/settings.json）。
    pub settings_file: PathBuf,
}

/// 可停止长任务的计数守卫：`ServerState::activity_guard` 创建，离开作用域自动 -1。
pub struct ActivityGuard<'a>(&'a AtomicUsize);

impl Drop for ActivityGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

pub struct WsHub {
    sessions: Mutex<Vec<Arc<WsSession>>>,
}

pub struct WsSession {
    id: String,
    tx: mpsc::UnboundedSender<String>,
    pending: Mutex<HashMap<String, oneshot::Sender<Value>>>,
    tools: Mutex<HashSet<String>>,
    closed: AtomicBool,
    /// 往帧广播里塞一条记录（debug 插件订阅用）
    frames: tokio::sync::broadcast::Sender<Value>,
}

impl WsSession {
    async fn has_tool_async(&self, name: &str) -> bool {
        self.tools.lock().await.contains(name)
    }

    async fn exec(&self, tool: &str, args: Value, timeout: Duration) -> Result<Value, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("WS 连接已关闭".into());
        }
        let id = format!(
            "{}-{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis(),
            rand::thread_rng().gen::<u32>()
        );
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);
        let message = json!({
            "type": "exec",
            "id": id,
            "tool": tool,
            "args": args,
        });
        let _ = self.frames.send(json!({
            "direction": "send",
            "frame": message,
            "at": now_millis(),
        }));
        if self.tx.send(message.to_string()).is_err() {
            return Err("WS 发送失败".into());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(value)) => {
                if value.get("ok").and_then(Value::as_bool) == Some(false) {
                    Err(value
                        .get("error")
                        .and_then(Value::as_str)
                        .unwrap_or("工具执行失败")
                        .to_string())
                } else {
                    // 工具箱的 result 是 {type,id,ok,data}，data 才是工具返回值：
                    // script -> {value,logs}，其它工具 -> 工具自己的对象。
                    Ok(value.get("data").cloned().unwrap_or_else(|| {
                        let mut payload = value;
                        if let Some(object) = payload.as_object_mut() {
                            object.remove("type");
                            object.remove("id");
                            object.remove("ok");
                        }
                        payload
                    }))
                }
            }
            Ok(Err(_)) => Err("WS 请求被取消".into()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!("工具调用超时：{tool}"))
            }
        }
    }
}

impl WsHub {
    fn new() -> Self {
        Self {
            sessions: Mutex::new(Vec::new()),
        }
    }

    async fn add(&self, session: Arc<WsSession>) {
        self.sessions.lock().await.push(session);
    }

    async fn remove(&self, id: &str) {
        self.sessions.lock().await.retain(|s| s.id != id);
    }

    async fn snapshot(&self) -> Vec<Arc<WsSession>> {
        self.sessions.lock().await.clone()
    }

    pub async fn set_theme(&self, theme: &str) {
        for session in self.snapshot().await {
            if session.has_tool_async("manage_settings").await {
                let _ = session
                    .exec(
                        "manage_settings",
                        json!({ "action": "set", "key": "theme_mode", "value": theme }),
                        Duration::from_secs(10),
                    )
                    .await;
            }
        }
    }
}

impl ServerState {
    /// 标记「有一个可停止的检查 / 更新任务正在跑」；守卫析构时自动减一。
    pub fn activity_guard(&self) -> ActivityGuard<'_> {
        self.activity.fetch_add(1, Ordering::SeqCst);
        ActivityGuard(&self.activity)
    }

    /// 开始一个长任务时记下取消令牌，之后用 `is_cancelled` 比对。
    pub fn cancel_token(&self) -> usize {
        self.cancel_gen.load(Ordering::SeqCst)
    }

    pub fn is_cancelled(&self, token: usize) -> bool {
        self.cancel_gen.load(Ordering::SeqCst) != token
    }

    /// 用户点了「停止更新」：令牌 +1，所有在跑的长任务都会在下个检查点退出。
    pub fn request_cancel(&self) {
        self.cancel_gen.fetch_add(1, Ordering::SeqCst);
    }

    pub async fn set_progress(&self, text: impl Into<String>) {
        *self.progress.write().await = text.into();
    }

    pub fn log(&self, tag: &str, message: &str) {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let line = format!("[{stamp}] [{tag}] {message}\n");
        let path = self.data_dir.join("service.log");
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
    }

    /// 切换主题并落盘，同时把 theme_mode 推给工具箱。
    pub async fn set_theme(&self, theme: &str) -> Result<String, String> {
        let value = if theme == "dark" { "dark" } else { "light" };
        *self.theme.write().await = value.to_string();
        let language = self.lang.read().await.tag().to_string();
        write_settings(
            &self.settings_file,
            LauncherSettings {
                language,
                theme: value.to_string(),
            },
        )?;
        self.ws.set_theme(value).await;
        Ok(value.to_string())
    }

    /// 当前启动页语言（进度行 / 卸载步骤都用它）。
    pub async fn lang(&self) -> Lang {
        *self.lang.read().await
    }

    /// 改语言并落盘。返回是否发生变化。
    pub async fn set_language(&self, tag: &str) -> Result<bool, String> {
        let next = Lang::from_tag(tag);
        let mut slot = self.lang.write().await;
        let changed = *slot != next;
        *slot = next;
        drop(slot);
        if changed {
            let theme = self
                .theme
                .try_read()
                .map(|theme| theme.clone())
                .unwrap_or_default();
            write_settings(
                &self.settings_file,
                LauncherSettings {
                    language: next.tag().to_string(),
                    theme,
                },
            )?;
        }
        Ok(changed)
    }

    pub fn mirror_count(&self) -> usize {
        1 + DIST_ARCHIVE_MIRRORS.len()
    }

    pub fn switch_mirror(&self) -> usize {
        let next = (self.mirror_index.load(Ordering::SeqCst) + 1) % self.mirror_count();
        self.mirror_index.store(next, Ordering::SeqCst);
        self.mirror_gen.fetch_add(1, Ordering::SeqCst);
        self.log(
            "update",
            &format!("用户切换镜像到 {}", mirror_label(Lang::ZhCn, next)),
        );
        next
    }

    pub async fn set_app(&self, app: tauri::AppHandle) {
        *self.app.write().await = Some(app);
    }

    pub fn zoom(&self) -> f64 {
        f64::from_bits(self.zoom.load(Ordering::SeqCst))
    }

    fn store_zoom(&self, value: f64) {
        self.zoom.store(value.to_bits(), Ordering::SeqCst);
    }

    fn main_window(&self) -> Option<tauri::WebviewWindow> {
        // 只在真正处理指令时短暂持锁，避免跨 await 持锁。
        let app = self.app.try_read().ok().and_then(|slot| slot.clone())?;
        app.get_webview_window("main")
    }

    /// 处理注入脚本发来的窗口指令（沉浸式标题栏：缩放 / 最小化 / 缩放 / 关闭 / 拖动）。
    pub async fn window_action(&self, message: &Value) -> Value {
        let action = message["action"].as_str().unwrap_or("");
        let Some(window) = self.main_window() else {
            return json!({ "type": "window-state", "zoom": self.zoom(), "ok": false });
        };
        let mut ok = true;
        match action {
            "state" => {}
            "zoom-set" => {
                // 只认 90% ~ 120%，步进由前端按 5% 计算。
                let requested = message["zoom"].as_f64().unwrap_or_else(|| self.zoom());
                let next = ((requested * 100.0).round() / 100.0).clamp(ZOOM_MIN, ZOOM_MAX);
                if (next - self.zoom()).abs() > f64::EPSILON {
                    self.store_zoom(next);
                    if let Err(error) = window.set_zoom(next) {
                        ok = false;
                        self.log("window", &format!("设置缩放失败：{error}"));
                    }
                }
            }
            "minimize" => {
                if let Err(error) = window.minimize() {
                    ok = false;
                    self.log("window", &format!("最小化失败：{error}"));
                }
            }
            "maximize-toggle" => {
                let result = if window.is_maximized().unwrap_or(false) {
                    window.unmaximize()
                } else {
                    window.maximize()
                };
                if let Err(error) = result {
                    ok = false;
                    self.log("window", &format!("缩放窗口失败：{error}"));
                }
            }
            "close" => {
                if let Err(error) = window.close() {
                    ok = false;
                    self.log("window", &format!("关闭窗口失败：{error}"));
                }
            }
            "drag" => {
                // Windows 上直接走系统拖拽（WM_NCLBUTTONDOWN），比自算位移顺滑。
                if let Err(error) = window.start_dragging() {
                    ok = false;
                    self.log("window", &format!("拖动窗口失败：{error}"));
                }
            }
            _ => ok = false,
        }
        json!({ "type": "window-state", "zoom": self.zoom(), "ok": ok })
    }
}

/// 镜像序号 → 本地化名字（0 = 直连）。
pub fn mirror_label(lang: Lang, index: usize) -> String {
    if index == 0 {
        tr!(lang, "直连", "直連", "直接接続", "직접 연결", "Direct").to_string()
    } else {
        match lang {
            Lang::ZhCn => format!("镜像 {index}"),
            Lang::ZhTw => format!("鏡像 {index}"),
            Lang::Ja => format!("ミラー {index}"),
            Lang::Ko => format!("미러 {index}"),
            Lang::En => format!("Mirror {index}"),
        }
    }
}

/// 直连 + 各镜像的前缀（直连是空前缀）。清单和静态包共用同一套源。
fn mirror_bases() -> Vec<(usize, String)> {
    let mut bases = vec![(0usize, String::new())];
    for (index, mirror) in DIST_ARCHIVE_MIRRORS.iter().enumerate() {
        bases.push((index + 1, mirror.to_string()));
    }
    bases
}

/// 从 `start` 开始轮换：直连 -> 镜像 1 -> 镜像 2 -> 直连…
fn rotated_bases(start: usize) -> Vec<(usize, String)> {
    let bases = mirror_bases();
    let len = bases.len();
    let start = if len == 0 { 0 } else { start % len };
    (0..len)
        .map(|offset| bases[(start + offset) % len].clone())
        .collect()
}

/// 从 `start` 开始轮换的静态包地址。
fn rotated_sources(start: usize) -> Vec<(usize, String)> {
    rotated_bases(start)
        .into_iter()
        .map(|(index, prefix)| (index, format!("{prefix}{DIST_ARCHIVE_URL}")))
        .collect()
}

/// 放在 `tokio::select!` 里等用户点「停止更新」：轮询令牌，不持有任何连接。
/// 配合 select 使用时一旦用户点了停止，正在等待的网络请求会立刻被丢弃。
async fn cancel_watch(state: &ServerState, token: usize) {
    while !state.is_cancelled(token) {
        tokio::time::sleep(Duration::from_millis(120)).await;
    }
}

/// 用户停止更新：写一行「已停止更新」到进度行，并返回统一的取消错误。
async fn stopped(state: &ServerState) -> String {
    let lang = state.lang().await;
    state
        .set_progress(tr!(
            lang,
            "已停止更新",
            "已停止更新",
            "更新を停止しました",
            "업데이트를 중지했습니다",
            "Update stopped"
        ))
        .await;
    CANCELLED.to_string()
}

/// 启动器自己的设置（data_dir/settings.json）。
#[derive(Clone)]
struct LauncherSettings {
    /// 启动页语言（BCP-47 标签，例如 zh-Hans / zh-Hant / ja / ko / en）
    language: String,
    /// 昼夜主题（light / dark），空串 = 还没选过（跟随系统）
    theme: String,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            language: Lang::En.tag().to_string(),
            theme: String::new(),
        }
    }
}

fn read_settings(path: &PathBuf) -> LauncherSettings {
    let value = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    LauncherSettings {
        language: value["language"]
            .as_str()
            .unwrap_or(Lang::En.tag())
            .to_string(),
        theme: value["theme"].as_str().unwrap_or("").to_string(),
    }
}

fn write_settings(path: &PathBuf, settings: LauncherSettings) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let payload = json!({
        "language": settings.language,
        "theme": settings.theme,
    });
    std::fs::write(
        path,
        serde_json::to_vec_pretty(&payload).unwrap_or_default(),
    )
    .map_err(|error| format!("保存启动器设置失败：{error}"))
}

fn filter_response_headers(headers: &HeaderMap) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers {
        let key = name.as_str();
        if matches!(
            key,
            "connection"
                | "keep-alive"
                | "proxy-authenticate"
                | "proxy-authorization"
                | "te"
                | "trailer"
                | "transfer-encoding"
                | "upgrade"
                | "host"
                | "content-length"
        ) {
            continue;
        }
        out.insert(name.clone(), value.clone());
    }
    out
}

fn icon_mime(path: &std::path::Path) -> &'static str {
    match path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "webp" => "image/webp",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        _ => "application/octet-stream",
    }
}

/// 解析 `/icons/<path>`：先找本地化的游戏图标，再回落到工具箱静态目录里的同名图标。
fn resolve_icon(
    icons_dir: &std::path::Path,
    static_dir: &std::path::Path,
    path: &str,
) -> Option<PathBuf> {
    let relative = std::path::Path::new(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
    {
        return None;
    }
    let static_icons = static_dir.join("icons");
    for base in [icons_dir, static_icons.as_path()] {
        let candidate = base.join(relative);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// 内置调试终端读取 console.* 的接口（本地服务，不是公开插件 API）。
async fn console_handler(
    State(state): State<Arc<ServerState>>,
    RawQuery(query): RawQuery,
) -> Response {
    let since = query
        .as_deref()
        .and_then(|raw| raw.split('&').find_map(|pair| pair.strip_prefix("since=")))
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    Json(state.console.snapshot(since)).into_response()
}

async fn icons_handler(
    State(state): State<Arc<ServerState>>,
    AxumPath(path): AxumPath<String>,
) -> Response {
    let Some(file) = resolve_icon(&state.icons_dir, &state.static_dir, &path) else {
        return (StatusCode::NOT_FOUND, "not found").into_response();
    };
    match tokio::fs::read(&file).await {
        Ok(bytes) => {
            let mut response = Response::new(Body::from(bytes));
            response
                .headers_mut()
                .insert("content-type", HeaderValue::from_static(icon_mime(&file)));
            response.headers_mut().insert(
                "cache-control",
                HeaderValue::from_static("public, max-age=300"),
            );
            response
        }
        Err(error) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("读取图标失败：{error}"),
        )
            .into_response(),
    }
}

/// 工具箱自带的 `sw.js` / `registerSW.js` 一律换成空壳：
/// 静态文件本来就在本机，Service Worker 在这里只剩「把旧版本页面缓存住」一个作用。
async fn sw_handler() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        SW_KILL,
    )
}

/// 静态产物的缓存策略：
/// - `_app/immutable/*` 和 `/icons/*` 文件名带内容哈希，可以长缓存；
/// - 其余（index.html / 200.html / manifest…）一律 `no-cache`，每次进工具箱都回源校验，
///   否则工具箱更新完 WebView2 还拿着旧页面，用户得自己按 Ctrl+Shift+R。
fn static_cache_value(path: &str) -> Option<&'static str> {
    if path.starts_with("/v1/") || path.starts_with("/api/") {
        return None;
    }
    Some(
        if path.starts_with("/_app/immutable/") || path.starts_with("/icons/") {
            "public, max-age=31536000, immutable"
        } else {
            "no-cache"
        },
    )
}

async fn cache_control(request: axum::extract::Request, next: axum::middleware::Next) -> Response {
    let path = request.uri().path().to_string();
    let mut response = next.run(request).await;
    if let Some(value) = static_cache_value(&path) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static(value));
    }
    response
}

async fn api_proxy(
    State(state): State<Arc<ServerState>>,
    AxumPath(path): AxumPath<String>,
    RawQuery(query): RawQuery,
    request: axum::extract::Request,
) -> Response {
    let method = request.method().clone();

    // 带 lang 的请求是「同一路径的另一种语言」，不能拿中文缓存顶替，也不写进缓存。
    let localized = query
        .as_deref()
        .map(|value| value.to_ascii_lowercase().contains("lang="))
        .unwrap_or(false);

    if method == Method::GET && !localized {
        let key = api_cache_key(&path, query.as_deref());
        if let Some(value) = state.game.read().await.entries.get(&key).cloned() {
            let mut response = Json(value).into_response();
            response.headers_mut().insert(
                "cache-control",
                HeaderValue::from_static("public, max-age=60"),
            );
            return response;
        }
    }

    let headers = filter_response_headers(request.headers());
    let body = match to_bytes(request.into_body(), 32 * 1024 * 1024).await {
        Ok(value) => value,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "request too large").into_response(),
    };

    let mut url = if is_game_path(&path) {
        let rest = path.strip_prefix("game/").unwrap_or("");
        format!("{GAME_API_UPSTREAM}/{rest}")
    } else {
        format!("{API_UPSTREAM}/api/{path}")
    };
    if let Some(query) = query {
        url.push('?');
        url.push_str(&query);
    }

    let mut builder = state.client.request(method, url).headers(headers);
    if !body.is_empty() {
        builder = builder.body(body);
    }

    match builder.timeout(Duration::from_secs(30)).send().await {
        Ok(response) => {
            let status = response.status();
            let headers = filter_response_headers(response.headers());
            let stream = response.bytes_stream();
            let body = Body::from_stream(stream);
            let mut out = Response::new(body);
            *out.status_mut() = status;
            *out.headers_mut() = headers;
            out
        }
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": { "message": format!("API 上游请求失败：{error}"), "type": "upstream_error" } })),
        )
            .into_response(),
    }
}

/// `Set-Cookie` 改写：去掉 `Domain=`，让 Cookie 落到 127.0.0.1 上（host-only）。
/// `Secure` / `SameSite` 不动：127.0.0.1 被视为可信来源，Secure 也能正常读写；
/// 反过来 `SameSite=None` 必须搭配 Secure，剥掉反而会失效。
fn rewrite_set_cookie(value: &str) -> String {
    value
        .split(';')
        .filter(|part| !part.trim().to_ascii_lowercase().starts_with("domain="))
        .map(str::trim)
        .collect::<Vec<_>>()
        .join("; ")
}

/// 3xx 的 Location：上游域换成反代地址。
fn rewrite_location(value: &str, base: &str) -> String {
    match value.strip_prefix(base) {
        Some(rest) => format!("http://127.0.0.1:{WORKSHOP_PORT}{rest}"),
        None => value.to_string(),
    }
}

/// 工坊反代：把任意工坊实例（用户填的地址）搬到 127.0.0.1:47822，使其与工具箱同站。
/// iframe 首次导航带 `?__coconut_target=<origin>` 指定上游，之后的绝对路径请求沿用它。
async fn workshop_proxy(
    State(state): State<Arc<ServerState>>,
    request: axum::extract::Request,
) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let raw_query = request.uri().query().unwrap_or("").to_string();
    let incoming_headers = request.headers().clone();

    let mut target: Option<String> = None;
    let mut kept: Vec<String> = Vec::new();
    // 用 form-urlencoded 解析：目标地址是百分号编码过的
    for (key, value) in url::form_urlencoded::parse(raw_query.as_bytes()) {
        if key == "__coconut_target" {
            target = Some(value.into_owned());
        } else {
            kept.push(
                url::form_urlencoded::Serializer::new(String::new())
                    .append_pair(&key, &value)
                    .finish(),
            );
        }
    }
    let kept_query = kept.join("&");

    if let Some(value) = target.as_deref() {
        // 只接受带协议头的 http(s) 地址
        if let Ok(parsed) = url::Url::parse(value) {
            if parsed.scheme() == "http" || parsed.scheme() == "https" {
                let origin = parsed.origin().ascii_serialization();
                *state.workshop_target.write().await = Some(origin);
            }
        }
    }

    let Some(base) = state.workshop_target.read().await.clone() else {
        return (
            StatusCode::BAD_GATEWAY,
            "工坊代理尚未指定上游：请从工具箱里打开工坊",
        )
            .into_response();
    };

    let mut url = format!("{base}{path}");
    if !kept_query.is_empty() {
        url.push('?');
        url.push_str(&kept_query);
    }

    let body = match to_bytes(request.into_body(), 64 * 1024 * 1024).await {
        Ok(value) => value,
        Err(_) => return (StatusCode::PAYLOAD_TOO_LARGE, "request too large").into_response(),
    };

    let mut headers = HeaderMap::new();
    for (name, value) in &incoming_headers {
        let key = name.as_str();
        if matches!(
            key,
            "host" | "origin" | "referer" | "content-length" | "connection" | "upgrade"
        ) {
            continue;
        }
        headers.insert(name.clone(), value.clone());
    }
    if let Ok(value) = HeaderValue::from_str(&base) {
        headers.insert("origin", value);
    }
    if let Ok(value) = HeaderValue::from_str(&format!("{base}{path}")) {
        headers.insert("referer", value);
    }

    let mut builder = state.client.request(method, &url).headers(headers);
    if !body.is_empty() {
        builder = builder.body(body);
    }

    match builder.timeout(Duration::from_secs(60)).send().await {
        Ok(response) => {
            let status = response.status();
            let upstream_headers = response.headers().clone();
            let mut out = Response::new(Body::from_stream(response.bytes_stream()));
            *out.status_mut() = status;
            let target_headers = out.headers_mut();
            for (name, value) in &upstream_headers {
                let key = name.as_str();
                match key {
                    "set-cookie" => {
                        if let Ok(text) = value.to_str() {
                            if let Ok(header) = HeaderValue::from_str(&rewrite_set_cookie(text)) {
                                target_headers.append("set-cookie", header);
                            }
                        }
                    }
                    "location" => {
                        if let Ok(text) = value.to_str() {
                            if let Ok(header) =
                                HeaderValue::from_str(&rewrite_location(text, &base))
                            {
                                target_headers.append("location", header);
                            }
                        }
                    }
                    // 换源之后这些头要么失效要么会拦自己
                    "content-length"
                    | "connection"
                    | "keep-alive"
                    | "transfer-encoding"
                    | "content-security-policy"
                    | "content-security-policy-report-only"
                    | "strict-transport-security"
                    | "x-frame-options" => {}
                    _ => {
                        target_headers.append(name.clone(), value.clone());
                    }
                }
            }
            out
        }
        Err(error) => (
            StatusCode::BAD_GATEWAY,
            format!("工坊上游请求失败：{error}"),
        )
            .into_response(),
    }
}

async fn ws_handler(ws: WebSocketUpgrade, State(state): State<Arc<ServerState>>) -> Response {
    ws.on_upgrade(move |socket| handle_socket(socket, state))
}

async fn handle_socket(socket: WebSocket, state: Arc<ServerState>) {
    let (mut sender, mut receiver) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<String>();
    let session = Arc::new(WsSession {
        id: format!("{}", rand::thread_rng().gen::<u64>()),
        tx: tx.clone(),
        pending: Mutex::new(HashMap::new()),
        tools: Mutex::new(HashSet::new()),
        closed: AtomicBool::new(false),
        frames: state.frames.clone(),
    });
    state.ws.add(session.clone()).await;
    state.log("ws", &format!("会话建立 {}", session.id));

    let writer = tokio::spawn(async move {
        while let Some(text) = rx.recv().await {
            if sender.send(Message::Text(text.into())).await.is_err() {
                break;
            }
        }
    });

    while let Some(Ok(message)) = receiver.next().await {
        let Message::Text(text) = message else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let _ = session.frames.send(json!({
            "direction": "recv",
            "frame": value,
            "at": now_millis(),
        }));
        match value["type"].as_str().unwrap_or("") {
            "ping" => {
                let _ = tx.send(json!({ "type": "pong" }).to_string());
            }
            "hello" => {
                let tools: HashSet<String> = value["tools"]
                    .as_array()
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|tool| {
                                tool.pointer("/function/name").and_then(Value::as_str)
                            })
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                *session.tools.lock().await = tools;
                *state.page_session.write().await = Some(session.clone());
                state.log(
                    "ws",
                    &format!(
                        "hello {}（{} 个工具）",
                        session.id,
                        session.tools.lock().await.len()
                    ),
                );
                let state = state.clone();
                let session = session.clone();
                let session_id = session.id.clone();
                let tool_names: Vec<String> = session.tools.lock().await.iter().cloned().collect();
                // 只有真正的工具箱页面（有 script 工具）才算「页面就绪」：
                // 沉浸式外壳自己开的那条 WS 也会发 hello，它一触发插件同步就会
                // 因为「工具箱页面还没打开」白跑一轮。
                tokio::spawn(async move {
                    // 主题透传 + 沉浸式外壳还是启动器自己的事；插件业务走 onReady 事件。
                    apply_theme(&state, &session).await;
                    // 页面刚起时注入可能因为还在 hydration 而失败，重试几次，
                    // 否则插件永远不会收到 onReady（它只在注入成功后触发）。
                    let mut injected = false;
                    for attempt in 0..3 {
                        if attempt > 0 {
                            tokio::time::sleep(Duration::from_millis(1500)).await;
                            if session.closed.load(Ordering::SeqCst) {
                                return;
                            }
                        }
                        if inject_shell(state.clone(), session.clone()).await {
                            injected = true;
                            break;
                        }
                    }
                    // 注入成功 = 页面上的 script 工具确实可用，这时候再叫插件干活，
                    // 否则插件会因为「工具箱页面还没打开」白跑一轮。
                    if injected {
                        // 页面刚注入完往往还在 hydration / 重新挂载，立即调用可能撞上
                        // 「会话刚要关」的瞬间。先发一次，4 秒后再补一次，插件那侧还有
                        // 自己的重试兜底。
                        let launcher = launcher_snapshot(&state).await;
                        state.plugins.hello(json!({
                            "session": session_id,
                            "tools": tool_names,
                            "launcher": launcher,
                        }));
                        let retry_state = state.clone();
                        let retry_id = session.id.clone();
                        let retry_tools = tool_names.clone();
                        let retry_launcher = launcher;
                        tokio::spawn(async move {
                            tokio::time::sleep(Duration::from_secs(4)).await;
                            retry_state.plugins.hello(json!({
                                "session": retry_id,
                                "tools": retry_tools,
                                "launcher": retry_launcher,
                            }));
                        });
                    }
                });
            }
            "window" => {
                let reply = state.window_action(&value).await;
                let _ = tx.send(reply.to_string());
            }
            "raf" => {
                // 沉浸式外壳送来的一帧：分发给订阅了 requestAnimationFrame 的插件
                let ts = value["ts"].as_f64().unwrap_or(0.0);
                state.plugins.raf_tick(ts);
            }
            "result" => {
                if let Some(id) = value["id"].as_str() {
                    if let Some(tx) = session.pending.lock().await.remove(id) {
                        let _ = tx.send(value);
                    }
                }
            }
            _ => {}
        }
    }

    session.closed.store(true, Ordering::SeqCst);
    state.ws.remove(&session.id).await;
    state.log("ws", &format!("会话关闭 {}", session.id));
    // 页面会话真的结束了：插件该收拾浮层了。
    // 注意只对「有 script 工具的页面会话」派发一次，沉浸式外壳自己那条连接不算。
    {
        let mut slot = state.page_session.write().await;
        if slot.as_ref().map(|page| page.id.as_str()) == Some(session.id.as_str()) {
            *slot = None;
            drop(slot);
            state.plugins.bye(json!({ "session": session.id }));
        }
    }
    writer.abort();
}

/// 注入沉浸式外壳。返回是否注入成功——成功后页面上的 `script` 工具可用，
/// 插件同步才会被触发。
async fn inject_shell(state: Arc<ServerState>, session: Arc<WsSession>) -> bool {
    if !session.has_tool_async("script").await {
        return false;
    }
    match session
        .exec(
            "script",
            json!({ "action": "run", "code": SHELL_INJECT }),
            Duration::from_secs(20),
        )
        .await
    {
        Ok(value) => {
            let detail = value
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or("ok")
                .to_string();
            state.log("shell", &format!("沉浸式外壳注入完成：{detail}"));
            true
        }
        Err(error) => {
            state.log("shell", &format!("沉浸式外壳注入失败：{error}"));
            false
        }
    }
}

/// 给插件的只读启动器快照（onReady.info.launcher）。
async fn launcher_snapshot(state: &Arc<ServerState>) -> Value {
    let lang = state.lang().await.tag().to_string();
    let game_version = state.game.read().await.version.clone();
    let commit = state.commit.read().await.clone();
    let build = state.build.read().await.clone();
    let toolbox_version = if commit.trim().is_empty() {
        build.trim().to_string()
    } else {
        commit.trim().to_string()
    };
    json!({
        "lang": lang,
        "toolboxVersion": toolbox_version,
        "gameVersion": game_version,
    })
}

/// 主题透传：工具箱的 theme_mode 跟着启动器走（新版工具走 `manage_settings`）。
async fn apply_theme(state: &Arc<ServerState>, session: &Arc<WsSession>) {
    let theme = state.theme.read().await.clone();
    if theme.is_empty() {
        return;
    }
    if session.has_tool_async("manage_settings").await {
        let _ = session
            .exec(
                "manage_settings",
                json!({ "action": "set", "key": "theme_mode", "value": theme }),
                Duration::from_secs(10),
            )
            .await;
    }
}

async fn fetch_remote_json(client: &reqwest::Client, path: &str) -> Result<Value, String> {
    let url = format!("{API_UPSTREAM}{path}");
    let response = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| format!("请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|error| format!("响应不是 JSON：{error}"))
}

fn is_game_path(path: &str) -> bool {
    path == "game" || path.starts_with("game/")
}

/// 缓存键必须包含 query（`/api/game/batch-images?entity=...` 不能共用同一份）。
fn api_cache_key(path: &str, query: Option<&str>) -> String {
    match query.filter(|value| !value.is_empty()) {
        Some(value) => format!("/api/{path}?{value}"),
        None => format!("/api/{path}"),
    }
}

async fn fetch_game_json(client: &reqwest::Client, path: &str) -> Result<Value, String> {
    let url = format!("{GAME_API_UPSTREAM}{path}");
    let response = client
        .get(url)
        .timeout(Duration::from_secs(45))
        .send()
        .await
        .map_err(|error| format!("工坊请求失败：{error}"))?;
    if !response.status().is_success() {
        return Err(format!("工坊 HTTP {}", response.status()));
    }
    response
        .json::<Value>()
        .await
        .map_err(|error| format!("工坊数据解析失败：{error}"))
}

fn encode_name(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

fn list_names(value: &Value) -> Vec<String> {
    let items = value
        .get("items")
        .and_then(Value::as_array)
        .or_else(|| value.as_array());
    items
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// 给 panic hook 用的毫秒时间戳。
pub fn now_millis_public() -> u64 {
    now_millis()
}

fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

/// 插件宿主专用的 tokio runtime。
///
/// 插件线程是普通线程，不能借用启动器 / Tauri 的 runtime：那边是 current_thread
/// 或者拿不到 IO 驱动，future 一用到计时器就会 panic「there is no reactor running」。
/// 自己养一个 2 线程的 runtime，任务和连接都落在它上面。
pub(crate) fn bridge_runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("coconut-plugin-host")
            .build()
            .expect("创建插件宿主 runtime 失败")
    })
}

/// 在普通线程上阻塞等待一个 tokio future（future 必须在 runtime 内部创建）。
pub(crate) fn bridge_block_on<F, Fut>(build: F) -> Fut::Output
where
    F: FnOnce() -> Fut,
    Fut: std::future::Future,
{
    // 关键：`build()` 必须在 `block_on` 的 future 内部调用。
    // 写成 `block_on(build())` 会在进入 runtime 之前构造 future，
    // reqwest 这类在构造期取 `Handle::current()`，会直接 panic「no reactor running」。
    bridge_runtime().block_on(async move { build().await })
}

/// 插件宿主：把插件要的能力接到现有的 WS / reqwest / 磁盘上。
struct ServerBridge {
    state: std::sync::Weak<ServerState>,
    servers: Arc<crate::plugin_server::PluginServers>,
}

impl ServerBridge {
    fn state(&self) -> Result<Arc<ServerState>, String> {
        self.state
            .upgrade()
            .ok_or_else(|| "启动器正在退出".to_string())
    }

    /// 找一条支持该工具的最新的 WS 会话（一般就是工具箱页面自己）。
    fn session(&self, state: &Arc<ServerState>, tool: &str) -> Result<Arc<WsSession>, String> {
        let log_state = state.clone();
        // 先看 hub；hub 里没有（页面刚建 / 刚要关的瞬间）就退回「最后一次就绪的页面会话」。
        let remembered = bridge_block_on(|| {
            let state = state.clone();
            async move { state.page_session.read().await.clone() }
        });
        let snapshot = bridge_block_on(|| {
            let state = state.clone();
            async move { state.ws.snapshot().await }
        });
        let mut candidates: Vec<(Arc<WsSession>, HashSet<String>)> = Vec::new();
        for session in snapshot {
            let tools = bridge_block_on(|| {
                let session = session.clone();
                async move { session.tools.lock().await.clone() }
            });
            candidates.push((session, tools));
        }
        if let Some(session) = remembered {
            if !candidates.iter().any(|(hit, _)| Arc::ptr_eq(hit, &session)) {
                let tools = bridge_block_on(|| {
                    let session = session.clone();
                    async move { session.tools.lock().await.clone() }
                });
                candidates.push((session, tools));
            }
        }
        for (session, tools) in candidates.iter().rev() {
            // 只挑还活着的连接：页面刷新后旧会话会挂在这里，
            // 挑到它就会报「WS 连接已关闭」，插件还得再等一轮。
            if session.closed.load(Ordering::SeqCst) {
                continue;
            }
            if tools.contains(tool) {
                return Ok(session.clone());
            }
        }
        let report: Vec<String> = candidates
            .iter()
            .map(|(session, tools)| {
                format!(
                    "{}:closed={},tools={},has={}",
                    session.id,
                    session.closed.load(Ordering::SeqCst),
                    tools.len(),
                    tools.contains(tool)
                )
            })
            .collect();
        eprintln!(
            "[plugin] 找不到带 {tool} 的会话：{}",
            if report.is_empty() {
                "（没有任何 WS 会话）".to_string()
            } else {
                report.join(" ")
            }
        );
        log_state.log(
            "plugin-bridge",
            &format!(
                "找不到带 {tool} 的会话：{}",
                if report.is_empty() {
                    "（没有任何 WS 会话）".to_string()
                } else {
                    report.join(" ")
                }
            ),
        );
        Err("工具箱页面还没打开".to_string())
    }

    fn exec(&self, state: &Arc<ServerState>, tool: &str, args: Value) -> Result<Value, String> {
        let session = self.session(state, tool)?;
        bridge_block_on(|| session.exec(tool, args, Duration::from_secs(30)))
    }
}

/// 跑一段页面 JS，拿回 `script` 工具的 value（exec 给的是 {value, logs}）。
fn run_js_value(
    bridge: &ServerBridge,
    state: &Arc<ServerState>,
    script: &str,
) -> Result<Value, String> {
    let payload = bridge.exec(
        state,
        "script",
        json!({ "action": "run", "code": script }),
    )?;
    Ok(payload.get("value").cloned().unwrap_or(Value::Null))
}

impl PluginBridge for ServerBridge {
    fn log(&self, plugin: &str, level: &str, message: &str) {
        if let Ok(state) = self.state() {
            state.log(&format!("plugin:{plugin}"), &format!("[{level}] {message}"));
            state.plugins.push_log(format!("[{plugin}] {message}"));
        }
    }

    fn console_write(&self, plugin: &str, level: &str, message: &str) {
        if let Ok(state) = self.state() {
            state.console.push(plugin, level, message);
        }
    }

    fn console_clear(&self) {
        if let Ok(state) = self.state() {
            state.console.clear();
        }
    }

    /// `Coconut.page.run` 用：保留页面返回值的类型（字符串就是字符串，
    /// 数字就是数字），不再经过一次无差别字符串化。
    fn run_js_value(&self, _plugin: &str, code: &str) -> Result<Value, String> {
        let state = self.state()?;
        run_js_value(self, &state, code)
    }

    /// 关掉工具箱页面，回到启动器首页。
    fn toolbox_exit(&self, _plugin: &str) -> Result<(), String> {
        let state = self.state()?;
        let window = state
            .main_window()
            .ok_or_else(|| "找不到主窗口".to_string())?;
        let launcher = window
            .app_handle()
            .state::<crate::LauncherUrl>()
            .0
            .lock()
            .map(|url| url.clone())
            .unwrap_or_default();
        if launcher.is_empty() {
            return Err("还没有记录启动器首页地址".to_string());
        }
        let target =
            tauri::Url::parse(&launcher).map_err(|error| format!("启动器地址无效：{error}"))?;
        state.log("plugin", "回到启动器");
        window
            .navigate(target)
            .map_err(|error| format!("回到启动器失败：{error}"))
    }

    /// `Coconut.tools.call`：立刻返回，结果通过 `Plugins::tool_result` 送回插件线程。
    fn tool_call_begin(
        &self,
        plugin: &str,
        token: u64,
        tool: &str,
        args: &str,
    ) -> Result<(), String> {
        let state = self.state()?;
        let args = serde_json::from_str::<Value>(args).unwrap_or_else(|_| json!({}));
        let tool = tool.to_string();
        let plugin = plugin.to_string();
        bridge_runtime().spawn(async move {
            let session = state.page_session.read().await.clone();
            let result = match session {
                Some(session) => session.exec(&tool, args, Duration::from_secs(30)).await,
                None => Err("工具箱页面没有打开".to_string()),
            };
            let payload = match result {
                Ok(value) => json!({ "token": token, "ok": true, "result": value }),
                Err(error) => json!({ "token": token, "ok": false, "error": error }),
            };
            state.plugins.tool_result(&plugin, payload);
        });
        Ok(())
    }

    /// `Coconut.ui.requestAnimationFrame`：订阅数 0→1 时让页面开始跑 rAF 循环。
    fn raf_subscribe(&self, plugin: &str, on: bool) -> Result<usize, String> {
        let state = self.state()?;
        let count = self.servers.raf_subscribe(plugin, on);
        if count == 1 && on {
            // 页面还没打开时这里会失败：让插件看清错误（它在 onReady 里重试就行），
            // 而不是「订阅成功但永远收不到帧」。
            run_js_value(
                self,
                &state,
                "return globalThis.__coconutRafStart ? globalThis.__coconutRafStart(30) : false",
            )?;
        } else if count == 0 && !on {
            let _ = run_js_value(
                self,
                &state,
                "return globalThis.__coconutRafStop ? globalThis.__coconutRafStop() : false",
            );
        }
        Ok(count)
    }

    fn raf_tick(&self, ts: f64) {
        self.servers.raf_tick(ts);
    }

    fn fetch(&self, _plugin: &str, url: &str, opts: &str) -> Result<String, String> {
        let state = self.state()?;
        let opts = serde_json::from_str::<Value>(opts).unwrap_or_else(|_| json!({}));
        let method = opts["method"]
            .as_str()
            .unwrap_or("GET")
            .to_ascii_uppercase();
        let method = reqwest::Method::from_bytes(method.as_bytes())
            .map_err(|_| format!("非法的 HTTP 方法：{method}"))?;
        let mut request = state
            .client
            .request(method, url)
            .timeout(Duration::from_secs(120));
        if let Some(headers) = opts["headers"].as_object() {
            for (key, value) in headers {
                if let Some(value) = value.as_str() {
                    request = request.header(key.as_str(), value);
                }
            }
        }
        if let Some(body) = opts["body"].as_str() {
            request = request.body(body.to_string());
        } else if let Some(value) = opts.get("json") {
            if !value.is_null() {
                request = request.json(value);
            }
        }
        let response =
            bridge_block_on(|| request.send()).map_err(|error| format!("请求失败：{error}"))?;
        let status = response.status().as_u16();
        let ok = response.status().is_success();
        let headers: serde_json::Map<String, Value> = response
            .headers()
            .iter()
            .map(|(key, value)| {
                (
                    key.as_str().to_string(),
                    json!(value.to_str().unwrap_or("")),
                )
            })
            .collect();
        let body = bridge_block_on(|| response.text())
            .map_err(|error| format!("读取响应失败：{error}"))?;
        Ok(json!({
            "status": status,
            "ok": ok,
            "headers": Value::Object(headers),
            "body": body,
            "json": serde_json::from_str::<Value>(&body).unwrap_or(Value::Null),
        })
        .to_string())
    }

    fn ui_overlay(&self, plugin: &str, html: &str, css: &str, script: &str) -> Result<u32, String> {
        let state = self.state()?;
        // script 工具（action=run）的 code 是函数体：必须自己 return，工具箱才会把值带回来。
        let script = format!(
            "return globalThis.__coconutOverlayRegister ? globalThis.__coconutOverlayRegister({}, {}) : 0",
            json!(plugin),
            json!({ "html": html, "css": css, "script": script })
        );
        let value = run_js_value(self, &state, &script)?;
        let id = value
            .as_u64()
            .or_else(|| {
                value
                    .as_str()
                    .and_then(|raw| raw.trim().parse::<u64>().ok())
            })
            .ok_or_else(|| "浮层注册失败：工具箱页面没有返回 id".to_string())?;
        Ok(id as u32)
    }

    fn ui_overlay_visible(&self, plugin: &str, id: u32, visible: bool) -> Result<bool, String> {
        let state = self.state()?;
        let script = format!(
            "return globalThis.__coconutOverlayVisible ? globalThis.__coconutOverlayVisible({}, {}) : false",
            json!(id),
            json!(visible)
        );
        let _ = plugin;
        let value = run_js_value(self, &state, &script)?;
        Ok(value
            .as_bool()
            .or_else(|| value.as_str().map(|raw| raw.trim() == "true"))
            .unwrap_or(false))
    }

    fn ui_overlay_remove(&self, plugin: &str, id: u32) -> Result<bool, String> {
        let state = self.state()?;
        let script = format!(
            "return globalThis.__coconutOverlayRemove ? globalThis.__coconutOverlayRemove({}) : false",
            json!(id)
        );
        let _ = plugin;
        let value = run_js_value(self, &state, &script)?;
        Ok(value
            .as_bool()
            .or_else(|| value.as_str().map(|raw| raw.trim() == "true"))
            .unwrap_or(false))
    }

    fn ui_inject_css(&self, plugin: &str, id: &str, css: &str) -> Result<(), String> {
        let state = self.state()?;
        let script = format!(
            "globalThis.__coconutInjectCss && globalThis.__coconutInjectCss({}, {}, {})",
            json!(plugin),
            json!(id),
            json!(css)
        );
        self.exec(
            &state,
            "script",
            json!({ "action": "run", "code": format!("return {script}") }),
        )
        .map(|_| ())
    }

    fn launcher_info(&self) -> Result<Value, String> {
        let state = self.state()?;
        let snapshot = state.clone();
        let (lang, game_version) = bridge_block_on(move || async move {
            (
                snapshot.lang().await.tag().to_string(),
                snapshot.game.read().await.version.clone(),
            )
        });
        let commit = state
            .commit
            .try_read()
            .map(|value| value.clone())
            .unwrap_or_default();
        let build = state
            .build
            .try_read()
            .map(|value| value.clone())
            .unwrap_or_default();
        let toolbox_version = if commit.trim().is_empty() {
            build.trim().to_string()
        } else {
            commit.trim().to_string()
        };
        Ok(json!({
            "lang": lang,
            "toolboxVersion": toolbox_version,
            "gameVersion": game_version,
            "src": {
                "toolbox": {
                    "dir": state.static_dir.display().to_string(),
                    "url": format!("http://127.0.0.1:{TOOLBOX_PORT}/"),
                },
                "static": {
                    "dir": state.icons_dir.display().to_string(),
                    "url": format!("http://127.0.0.1:{TOOLBOX_PORT}/icons/"),
                },
            }
        }))
    }

    fn storage_get(&self, plugin: &str, key: &str) -> Result<String, String> {
        let state = self.state()?;
        Ok(state.plugins.storage_get(plugin, key))
    }

    fn storage_set(&self, plugin: &str, key: &str, value: &str) -> Result<(), String> {
        let state = self.state()?;
        state.plugins.storage_set(plugin, key, value);
        Ok(())
    }

    fn storage_delete(&self, plugin: &str, key: &str) -> Result<(), String> {
        let state = self.state()?;
        state.plugins.storage_delete(plugin, key);
        Ok(())
    }

    fn storage_all(&self, plugin: &str) -> Result<String, String> {
        let state = self.state()?;
        Ok(state.plugins.storage_all(plugin))
    }

    fn server_listen(&self, plugin: &str, host: &str, port: u16) -> Result<Value, String> {
        self.servers.listen(plugin, host, port)
    }

    fn server_close(&self, plugin: &str, id: u64) -> Result<(), String> {
        self.servers.close(plugin, id)
    }

    fn server_close_all(&self, plugin: &str) {
        self.servers.close_all(plugin);
        // 插件停用 / 重载：别再让页面为它空转
        self.servers.raf_clear(plugin);
    }

    fn server_respond(
        &self,
        plugin: &str,
        request: u64,
        status: u16,
        headers: &str,
        body: &str,
        end: bool,
    ) -> Result<bool, String> {
        self.servers
            .respond(plugin, request, status, headers, body, end)
    }

    fn server_ws_send(
        &self,
        plugin: &str,
        server: u64,
        connection: u64,
        text: &str,
    ) -> Result<bool, String> {
        self.servers.ws_send(plugin, server, connection, text)
    }

    fn server_ws_close(&self, plugin: &str, server: u64, connection: u64) -> Result<bool, String> {
        self.servers.ws_close(plugin, server, connection)
    }

    fn ws_client_connect(&self, plugin: &str, url: &str) -> Result<Value, String> {
        self.servers.client_connect(plugin, url)
    }

    fn ws_client_send(&self, plugin: &str, id: u64, text: &str) -> Result<bool, String> {
        self.servers.client_send(plugin, id, text)
    }

    fn ws_client_close(&self, plugin: &str, id: u64) -> Result<bool, String> {
        self.servers.client_close(plugin, id)
    }

    fn poll_events(&self, plugin: &str) -> Result<String, String> {
        Ok(self.servers.poll(plugin))
    }
}

pub async fn check_game_update(state: &ServerState) -> Result<Value, String> {
    let _activity = state.activity_guard();
    let token = state.cancel_token();
    let lang = state.lang().await;
    state
        .set_progress(tr!(
            lang,
            "正在检查游戏数据版本…",
            "正在檢查遊戲資料版本…",
            "ゲームデータ版を確認中…",
            "게임 데이터 버전 확인 중…",
            "Checking the game data version…"
        ))
        .await;
    let remote = tokio::select! {
        result = fetch_game_json(&state.client, "/version/available") => result?,
        _ = cancel_watch(state, token) => return Err(stopped(state).await),
    };
    let remote = remote
        .get("latest")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if remote.is_empty() {
        return Err("工坊没有返回游戏数据版本".into());
    }
    let local = state.game.read().await.version.clone();
    state
        .set_progress(if local == remote {
            format!(
                "{} · v{local}",
                tr!(
                    lang,
                    "游戏数据已是最新",
                    "遊戲資料已是最新",
                    "ゲームデータは最新です",
                    "게임 데이터가 최신입니다",
                    "Game data is up to date"
                )
            )
        } else {
            format!(
                "{} · v{remote}",
                tr!(
                    lang,
                    "发现游戏数据新版本",
                    "發現遊戲資料新版本",
                    "ゲームデータの新バージョン",
                    "게임 데이터 새 버전 발견",
                    "New game data version"
                )
            )
        })
        .await;
    Ok(json!({
        "available": local != remote,
        "local": local,
        "remote": remote,
    }))
}

/// 工坊缓存路径 → 工坊接口路径（列表与图标）。
const GAME_LIST_PATHS: &[(&str, &str)] = &[
    ("/api/game/list/character", "/list/character"),
    ("/api/game/list/weapon", "/list/weapon"),
    ("/api/game/list/echo", "/list/echo"),
    ("/api/game/list/echo-set", "/list/echo-set"),
    (
        "/api/game/batch-images?entity=character",
        "/batch-images?entity=character",
    ),
    (
        "/api/game/batch-images?entity=weapon",
        "/batch-images?entity=weapon",
    ),
    (
        "/api/game/batch-images?entity=echo",
        "/batch-images?entity=echo",
    ),
    (
        "/api/game/batch-images?entity=echo-set",
        "/batch-images?entity=echo-set",
    ),
];

fn is_entity_path(path: &str) -> bool {
    path.starts_with("/api/game/info/")
        || path.starts_with("/api/v1/info/")
        || path.starts_with("/api/v2/info/")
        || path.starts_with("/api/v3/info/")
        || path.starts_with("/api/v1/recommend-weapon/")
}

fn game_remote_path(cache_key: &str) -> Option<&str> {
    cache_key.strip_prefix("/api/game")
}

/// 由列表展开出需要逐条拉取的实体路径。
fn entity_paths(entries: &HashMap<String, Value>) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for (cache_key, _) in GAME_LIST_PATHS {
        if !cache_key.starts_with("/api/game/list/") {
            continue;
        }
        let Some(value) = entries.get(*cache_key) else {
            continue;
        };
        let entity = cache_key.rsplit('/').next().unwrap_or("");
        for name in list_names(value) {
            let encoded = encode_name(&name);
            let candidate = format!("/api/game/info/{entity}/{encoded}");
            if seen.insert(candidate.clone()) {
                paths.push(candidate);
            }
        }
    }
    paths
}

async fn fetch_game_lists(
    state: &Arc<ServerState>,
    token: usize,
) -> Result<(String, HashMap<String, Value>), String> {
    let lang = state.lang().await;
    state
        .set_progress(tr!(
            lang,
            "正在读取游戏数据版本…",
            "正在讀取遊戲資料版本…",
            "ゲームデータ版を読み込み中…",
            "게임 데이터 버전 읽는 중…",
            "Reading the game data version…"
        ))
        .await;
    let version_value = tokio::select! {
        result = fetch_game_json(&state.client, "/version/available") => result?,
        _ = cancel_watch(state, token) => return Err(stopped(state).await),
    };
    let version = version_value
        .get("latest")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    if version.is_empty() {
        return Err("工坊没有返回游戏数据版本".into());
    }

    let mut entries: HashMap<String, Value> = HashMap::new();
    entries.insert("/api/game/version/available".to_string(), version_value);

    state
        .set_progress(tr!(
            lang,
            "正在从工坊读取游戏数据…",
            "正在從工坊讀取遊戲資料…",
            "工房からゲームデータを読み込み中…",
            "공방에서 게임 데이터 읽는 중…",
            "Reading game data from the workshop…"
        ))
        .await;
    for (cache_key, remote_path) in GAME_LIST_PATHS {
        if state.is_cancelled(token) {
            return Err(stopped(state).await);
        }
        let mut value = tokio::select! {
            result = fetch_game_json(&state.client, remote_path) => result?,
            _ = cancel_watch(state, token) => return Err(stopped(state).await),
        };
        if remote_path.starts_with("/batch-images") {
            let entity = remote_path.rsplit("entity=").next().unwrap_or("");
            value = localize_icons(state, token, &value, entity).await?;
        }
        entries.insert((*cache_key).to_string(), value);
    }
    Ok((version, entries))
}

async fn fetch_entity_paths(
    state: &Arc<ServerState>,
    token: usize,
    paths: &[String],
    entries: &mut HashMap<String, Value>,
    label: &str,
) -> Result<(), String> {
    let total = paths.len();
    if total == 0 {
        return Ok(());
    }
    state.set_progress(format!("{label} 0/{total}…")).await;
    let done = Arc::new(AtomicUsize::new(0));
    let jobs = paths.iter().cloned().map(|path| {
        let client = state.client.clone();
        let state = state.clone();
        let done = done.clone();
        let label = label.to_string();
        async move {
            if state.is_cancelled(token) {
                return (path, Err(CANCELLED.to_string()));
            }
            let result = match game_remote_path(&path) {
                Some(remote) => fetch_game_json(&client, remote).await,
                None => fetch_remote_json(&client, &path).await,
            };
            let current = done.fetch_add(1, Ordering::SeqCst) + 1;
            if current == total || current % 12 == 0 {
                state
                    .set_progress(format!("{label} {current}/{total}…"))
                    .await;
            }
            (path, result)
        }
    });
    let results = futures_util::stream::iter(jobs)
        .buffer_unordered(8)
        .collect::<Vec<_>>()
        .await;
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }
    for (key, result) in results {
        if let Ok(value) = result {
            entries.insert(key, value);
        }
    }
    Ok(())
}

/// 图标本地化：下载 → 解码 → 重新编码成无损 webp 落盘，返回本地 URL。
fn hash_url(url: &str) -> String {
    // FNV-1a 64：稳定、无需额外依赖。
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in url.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn transcode_webp(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes)
        .map_err(|error| format!("图片解码失败：{error}"))?
        .to_rgba8();
    let (width, height) = image.dimensions();
    let mut out = Vec::new();
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .encode(
            image.as_raw(),
            width,
            height,
            image::ExtendedColorType::Rgba8,
        )
        .map_err(|error| format!("webp 编码失败：{error}"))?;
    Ok(out)
}

async fn ensure_icon(state: &Arc<ServerState>, token: usize, url: &str) -> Result<String, String> {
    if state.is_cancelled(token) {
        return Err(CANCELLED.to_string());
    }
    let name = format!("{}.webp", hash_url(url));
    let path = state.icons_dir.join(&name);
    let local = format!("http://127.0.0.1:{TOOLBOX_PORT}/icons/{name}");
    if std::fs::metadata(&path)
        .map(|meta| meta.len() > 0)
        .unwrap_or(false)
    {
        return Ok(local);
    }
    let response = tokio::select! {
        result = state.client.get(url).timeout(Duration::from_secs(30)).send() => {
            result.map_err(|error| format!("下载图标失败：{error}"))?
        }
        _ = cancel_watch(state, token) => return Err(CANCELLED.to_string()),
    };
    if !response.status().is_success() {
        return Err(format!("图标 HTTP {}", response.status()));
    }
    let bytes = tokio::select! {
        result = response.bytes() => result.map_err(|error| format!("读取图标失败：{error}"))?,
        _ = cancel_watch(state, token) => return Err(CANCELLED.to_string()),
    };
    if state.is_cancelled(token) {
        return Err(CANCELLED.to_string());
    }
    let webp = transcode_webp(&bytes)?;
    std::fs::create_dir_all(&state.icons_dir)
        .map_err(|error| format!("创建图标目录失败：{error}"))?;
    let tmp = path.with_extension("webp.tmp");
    std::fs::write(&tmp, &webp).map_err(|error| format!("写入图标失败：{error}"))?;
    std::fs::rename(&tmp, &path).map_err(|error| format!("替换图标失败：{error}"))?;
    Ok(local)
}

async fn localize_icons(
    state: &Arc<ServerState>,
    token: usize,
    value: &Value,
    entity: &str,
) -> Result<Value, String> {
    let wrapped = value.get("images").and_then(Value::as_object);
    let map = match wrapped {
        Some(images) => images
            .get(entity)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default(),
        None => value.as_object().cloned().unwrap_or_default(),
    };
    let pairs: Vec<(String, String)> = map
        .iter()
        .filter_map(|(name, url)| url.as_str().map(|url| (name.clone(), url.to_string())))
        .collect();
    let total = pairs.len();
    if total == 0 {
        return Ok(value.clone());
    }
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }
    let lang = state.lang().await;
    state
        .set_progress(format!(
            "{} 0/{total}…",
            tr!(
                lang,
                "正在缓存图标",
                "正在快取圖示",
                "アイコンをキャッシュ中",
                "아이콘 캐시 중",
                "Caching icons"
            )
        ))
        .await;
    let done = Arc::new(AtomicUsize::new(0));
    let tasks = pairs.into_iter().map(|(name, url)| {
        let state = state.clone();
        let done = done.clone();
        async move {
            let local = match ensure_icon(&state, token, &url).await {
                Ok(path) => Some(path),
                Err(error) if error == CANCELLED => return None,
                Err(error) => {
                    state.log(
                        "icons",
                        &format!("图标本地化失败：{url}（{error}），保留远程地址"),
                    );
                    Some(url.clone())
                }
            };
            let current = done.fetch_add(1, Ordering::SeqCst) + 1;
            if current == total || current % 20 == 0 {
                state
                    .set_progress(format!("正在缓存图标 {current}/{total}…"))
                    .await;
            }
            Some((name, Value::String(local.unwrap_or_else(|| url.clone()))))
        }
    });
    let results = futures_util::stream::iter(tasks)
        .buffer_unordered(6)
        .collect::<Vec<_>>()
        .await;
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }
    let mut localized = serde_json::Map::new();
    for (name, value) in results.into_iter().flatten() {
        localized.insert(name, value);
    }
    if wrapped.is_some() {
        let mut out = value.clone();
        out["images"][entity] = Value::Object(localized);
        Ok(out)
    } else {
        Ok(Value::Object(localized))
    }
}

fn stamp_now() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

async fn save_game_data(state: &Arc<ServerState>, data: &GameData) -> Result<(), String> {
    let lang = state.lang().await;
    state
        .set_progress(tr!(
            lang,
            "正在写入本地游戏数据…",
            "正在寫入本機遊戲資料…",
            "ゲームデータを保存中…",
            "게임 데이터 저장 중…",
            "Saving game data locally…"
        ))
        .await;
    let encoded = serde_json::to_vec(data).map_err(|error| error.to_string())?;
    let tmp = state.game_file.with_extension("json.tmp");
    tokio::fs::write(&tmp, encoded)
        .await
        .map_err(|error| format!("写入游戏数据失败：{error}"))?;
    if tokio::fs::try_exists(&state.game_file)
        .await
        .unwrap_or(false)
    {
        tokio::fs::remove_file(&state.game_file)
            .await
            .map_err(|error| format!("替换旧游戏数据失败：{error}"))?;
    }
    tokio::fs::rename(&tmp, &state.game_file)
        .await
        .map_err(|error| format!("替换游戏数据失败：{error}"))?;
    *state.game.write().await = data.clone();
    Ok(())
}

pub async fn update_game_data(state: &Arc<ServerState>) -> Result<Value, String> {
    let _activity = state.activity_guard();
    let token = state.cancel_token();
    state.crawling.store(true, Ordering::SeqCst);
    let result = update_game_data_inner(state, token).await;
    state.crawling.store(false, Ordering::SeqCst);
    result
}

/// 优先增量：版本没变就只补缺失实体；版本变了或缺缓存则全量。
async fn update_game_data_inner(state: &Arc<ServerState>, token: usize) -> Result<Value, String> {
    let lang = state.lang().await;
    let (version, mut entries) = fetch_game_lists(state, token).await?;
    let needed = entity_paths(&entries);
    let cache = state.game.read().await.clone();

    let mut mode = "full";
    let mut jobs = needed.clone();

    let legacy_cache = cache.entries.keys().any(|key| {
        key.starts_with("/api/v1/") || key.starts_with("/api/v2/") || key.starts_with("/api/v3/")
    });

    if !cache.entries.is_empty() && cache.version == version && !legacy_cache {
        mode = "incremental";
        let missing: Vec<String> = needed
            .iter()
            .filter(|path| !cache.entries.contains_key(path.as_str()))
            .cloned()
            .collect();
        // 先沿用已有的实体条目，只补缺口。
        for (key, value) in cache.entries.iter() {
            if is_entity_path(key) {
                entries.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
        jobs = missing;
        state
            .set_progress(format!(
                "{}（{} / {}）…",
                tr!(
                    lang,
                    "正在增量拉取游戏数据",
                    "正在增量拉取遊戲資料",
                    "不足分のゲームデータを取得中",
                    "누락된 게임 데이터 가져오는 중",
                    "Fetching missing game data"
                ),
                jobs.len(),
                needed.len()
            ))
            .await;
    } else if cache.entries.is_empty() {
        state
            .set_progress(format!(
                "{}（{}）…",
                tr!(
                    lang,
                    "正在全量拉取游戏数据",
                    "正在全量拉取遊戲資料",
                    "ゲームデータを全件取得中",
                    "게임 데이터 전체 가져오는 중",
                    "Fetching all game data"
                ),
                jobs.len()
            ))
            .await;
    } else {
        // 版本变化：实体数据可能整体变了，增量不足以保证一致 → 全量。
        state
            .set_progress(format!(
                "{} {} → {}（{}）…",
                tr!(lang, "版本", "版本", "バージョン", "버전", "Version"),
                cache.version,
                version,
                jobs.len()
            ))
            .await;
    }

    let label = if mode == "incremental" {
        tr!(
            lang,
            "正在拉取缺失游戏数据",
            "正在補齊遊戲資料",
            "不足分を取得中",
            "누락분 가져오는 중",
            "Fetching missing game data"
        )
    } else {
        tr!(
            lang,
            "正在拉取游戏数据",
            "正在拉取遊戲資料",
            "ゲームデータを取得中",
            "게임 데이터 가져오는 중",
            "Fetching game data"
        )
    };
    fetch_entity_paths(state, token, &jobs, &mut entries, label).await?;
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }

    let data = GameData {
        version: version.clone(),
        fetched_at: stamp_now(),
        entries,
    };
    save_game_data(state, &data).await?;
    state
        .set_progress(format!(
            "{} v{version} · {} {} / {}",
            tr!(
                lang,
                "游戏数据已更新到",
                "遊戲資料已更新到",
                "ゲームデータを更新しました",
                "게임 데이터 업데이트 완료",
                "Game data updated to"
            ),
            tr!(
                lang,
                if mode == "incremental" {
                    "增量"
                } else {
                    "全量"
                },
                if mode == "incremental" {
                    "增量"
                } else {
                    "全量"
                },
                if mode == "incremental" {
                    "差分"
                } else {
                    "全件"
                },
                if mode == "incremental" {
                    "증분"
                } else {
                    "전체"
                },
                if mode == "incremental" {
                    "incremental"
                } else {
                    "full"
                }
            ),
            jobs.len(),
            data.entries.len()
        ))
        .await;
    state.log(
        "game",
        &format!(
            "游戏数据更新完成：mode={mode} version={version} fetched={} entries={}",
            jobs.len(),
            data.entries.len()
        ),
    );
    Ok(json!({
        "mode": mode,
        "version": version,
        "entries": data.entries.len(),
        "fetched": jobs.len(),
        "fetchedAt": data.fetched_at,
    }))
}

pub async fn check_toolbox_update(state: &Arc<ServerState>) -> Result<Value, String> {
    let _activity = state.activity_guard();
    let token = state.cancel_token();
    let lang = state.lang().await;
    state
        .set_progress(tr!(
            lang,
            "正在读取 Release 清单…",
            "正在讀取 Release 清單…",
            "Release マニフェストを読み込み中…",
            "Release 매니페스트 읽는 중…",
            "Reading the Release manifest…"
        ))
        .await;
    let bytes = fetch_manifest(state, token, false).await?;
    let manifest: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("GitHub manifest 不是 JSON：{error}"))?;
    let remote = manifest["commit"].as_str().unwrap_or("").to_string();
    let version = manifest["version"].as_str().unwrap_or("").to_string();
    if remote.is_empty() {
        return Err("GitHub manifest 缺少 commit".into());
    }
    let local = state.commit.read().await.clone();
    state
        .set_progress(if local == remote {
            format!(
                "{} · {local}",
                tr!(
                    lang,
                    "工具箱已是最新",
                    "工具箱已是最新",
                    "ツールボックスは最新です",
                    "툴박스가 최신입니다",
                    "Toolbox is up to date"
                )
            )
        } else {
            format!(
                "{} · {remote}",
                tr!(
                    lang,
                    "发现工具箱新版本",
                    "發現工具箱新版本",
                    "ツールボックスの新バージョン",
                    "툴박스 새 버전 발견",
                    "New toolbox version"
                )
            )
        })
        .await;
    Ok(json!({
        "available": local != remote,
        "local": local,
        "remote": remote,
        "version": version,
    }))
}

/// 清单也走镜像：检查版本期间同样可以「切换镜像」。
/// `quiet = true` 时不写启动页进度（启动时的自动更新不想在界面上刷一堆文字）。
async fn fetch_manifest(
    state: &Arc<ServerState>,
    token: usize,
    quiet: bool,
) -> Result<Bytes, String> {
    let lang = state.lang().await;
    let mut failures: Vec<String> = Vec::new();
    let mut switches = 0usize;

    'rounds: loop {
        if state.is_cancelled(token) {
            return Err(stopped(state).await);
        }
        let generation = state.mirror_gen.load(Ordering::SeqCst);
        let start = state.mirror_index.load(Ordering::SeqCst);
        for (index, prefix) in rotated_bases(start) {
            if state.is_cancelled(token) {
                return Err(stopped(state).await);
            }
            let label = mirror_label(lang, index);
            let url = format!("{prefix}{DIST_MANIFEST_URL}");
            if !quiet {
                state
                    .set_progress(format!(
                        "{}（{label}）…",
                        tr!(
                            lang,
                            "正在读取 Release 清单",
                            "正在讀取 Release 清單",
                            "Release マニフェストを読み込み中",
                            "Release 매니페스트 읽는 중",
                            "Reading the Release manifest"
                        )
                    ))
                    .await;
            }
            match read_manifest_source(state, &url, generation, token).await {
                Ok(bytes) => {
                    state.log("update", &format!("{label} 读取清单成功"));
                    return Ok(bytes);
                }
                Err(error) if error == CANCELLED => return Err(error),
                Err(error) if error == MIRROR_SWITCHED => {
                    switches += 1;
                    if switches > 8 {
                        return Err("镜像切换过于频繁，已停止检查".into());
                    }
                    state
                        .set_progress(tr!(
                            lang,
                            "已切换镜像，正在重新连接…",
                            "已切換鏡像，正在重新連線…",
                            "ミラーを切り替えました。再接続中…",
                            "미러를 전환했습니다. 다시 연결 중…",
                            "Mirror switched, reconnecting…"
                        ))
                        .await;
                    continue 'rounds;
                }
                Err(error) => {
                    state.log("update", &format!("{label} 读取清单失败：{error}"));
                    let item = format!("{label}：{error}");
                    if !failures.contains(&item) {
                        failures.push(item);
                    }
                }
            }
        }
        return Err(format!(
            "读取清单失败（已尝试直连和 {} 个镜像）：{}",
            DIST_ARCHIVE_MIRRORS.len(),
            failures.join("；")
        ));
    }
}

async fn read_manifest_source(
    state: &Arc<ServerState>,
    url: &str,
    generation: usize,
    token: usize,
) -> Result<Bytes, String> {
    if state.mirror_gen.load(Ordering::SeqCst) != generation {
        return Err(MIRROR_SWITCHED.into());
    }
    let response = tokio::select! {
        result = state.client.get(url).timeout(Duration::from_secs(20)).send() => {
            result.map_err(|error| format!("连接失败：{error}"))?
        }
        _ = cancel_watch(state, token) => return Err(stopped(state).await),
    };
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }
    let mut stream = response.bytes_stream();
    let mut data = Vec::new();
    loop {
        let chunk = match tokio::select! {
            _ = cancel_watch(state, token) => return Err(stopped(state).await),
            next = tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()) => next,
        } {
            Ok(Some(chunk)) => chunk.map_err(|error| format!("传输中断：{error}"))?,
            Ok(None) => break,
            Err(_) => return Err("读取清单超时（30 秒没有收到数据）".into()),
        };
        if state.mirror_gen.load(Ordering::SeqCst) != generation {
            return Err(MIRROR_SWITCHED.into());
        }
        data.extend_from_slice(&chunk);
        if data.len() > 1024 * 1024 {
            return Err("manifest 体积异常".into());
        }
    }
    if data.is_empty() {
        return Err("响应为空".into());
    }
    Ok(Bytes::from(data))
}

fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.1} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

async fn download_archive_source(
    state: &Arc<ServerState>,
    label: &str,
    url: &str,
    generation: usize,
    token: usize,
) -> Result<Bytes, String> {
    let lang = state.lang().await;
    if state.mirror_gen.load(Ordering::SeqCst) != generation {
        return Err(MIRROR_SWITCHED.into());
    }
    let response = tokio::select! {
        result = state
            .client
            .get(url)
            .timeout(Duration::from_secs(180))
            .header("accept", "application/octet-stream")
            .send() => result.map_err(|error| format!("连接失败：{error}"))?,
        _ = cancel_watch(state, token) => return Err(stopped(state).await),
    };
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status()));
    }

    let total = response.content_length();
    let mut downloaded = 0u64;
    let mut data = Vec::with_capacity(total.unwrap_or(0) as usize);
    let mut stream = response.bytes_stream();
    loop {
        // 只给「多久没收到数据」设上限：整体超时会让慢速但活着的下载被误杀，
        // 而没有上限时（直连 GitHub 资产经常挂在半路）会一直卡住，自动更新永远完不成。
        let chunk = match tokio::select! {
            _ = cancel_watch(state, token) => return Err(stopped(state).await),
            next = tokio::time::timeout(STREAM_IDLE_TIMEOUT, stream.next()) => next,
        } {
            Ok(Some(chunk)) => chunk.map_err(|error| format!("传输中断：{error}"))?,
            Ok(None) => break,
            Err(_) => {
                return Err(format!(
                    "{} 秒没有收到数据，已放弃",
                    STREAM_IDLE_TIMEOUT.as_secs()
                ))
            }
        };
        if state.mirror_gen.load(Ordering::SeqCst) != generation {
            return Err(MIRROR_SWITCHED.into());
        }
        downloaded += chunk.len() as u64;
        data.extend_from_slice(&chunk);
        let prefix = format!(
            "{}（{label}）",
            tr!(
                lang,
                "正在下载静态包",
                "正在下載靜態包",
                "静的パッケージをダウンロード中",
                "정적 패키지 다운로드 중",
                "Downloading the package"
            )
        );
        let text = match total {
            Some(total) if total > 0 => format!(
                "{prefix} {} / {} · {:.0}%",
                human_size(downloaded),
                human_size(total),
                downloaded as f64 * 100.0 / total as f64
            ),
            _ => format!("{prefix} {}…", human_size(downloaded)),
        };
        state.set_progress(text).await;
    }
    if data.is_empty() {
        return Err("下载内容为空".into());
    }
    Ok(Bytes::from(data))
}

async fn download_toolbox_archive(state: &Arc<ServerState>, token: usize) -> Result<Bytes, String> {
    let lang = state.lang().await;
    let mut failures: Vec<String> = Vec::new();
    let mut switches = 0usize;

    'rounds: loop {
        if state.is_cancelled(token) {
            return Err(stopped(state).await);
        }
        let generation = state.mirror_gen.load(Ordering::SeqCst);
        let start = state.mirror_index.load(Ordering::SeqCst);
        let sources = rotated_sources(start);
        for (step, (index, url)) in sources.iter().enumerate() {
            if state.is_cancelled(token) {
                return Err(stopped(state).await);
            }
            let label = mirror_label(lang, *index);
            state
                .set_progress(format!(
                    "{}（{label}）…",
                    tr!(
                        lang,
                        "正在下载静态包",
                        "正在下載靜態包",
                        "静的パッケージをダウンロード中",
                        "정적 패키지 다운로드 중",
                        "Downloading the package"
                    )
                ))
                .await;
            state.log("update", &format!("尝试 {label} 下载：{url}"));
            match download_archive_source(state, &label, url, generation, token).await {
                Ok(bytes) => {
                    state.log(
                        "update",
                        &format!("{label} 下载成功：{}", human_size(bytes.len() as u64)),
                    );
                    return Ok(bytes);
                }
                Err(error) if error == CANCELLED => return Err(error),
                Err(error) if error == MIRROR_SWITCHED => {
                    // 用户手动切换镜像：丢掉当前连接，用新镜像重来。
                    switches += 1;
                    if switches > 8 {
                        return Err("镜像切换过于频繁，已停止下载".into());
                    }
                    state
                        .set_progress(tr!(
                            lang,
                            "已切换镜像，正在重新连接…",
                            "已切換鏡像，正在重新連線…",
                            "ミラーを切り替えました。再接続中…",
                            "미러를 전환했습니다. 다시 연결 중…",
                            "Mirror switched, reconnecting…"
                        ))
                        .await;
                    continue 'rounds;
                }
                Err(error) => {
                    state.log("update", &format!("{label} 下载失败：{error}"));
                    if !failures
                        .iter()
                        .any(|item| item == &format!("{label}：{error}"))
                    {
                        failures.push(format!("{label}：{error}"));
                    }
                    if step + 1 < sources.len() {
                        state
                            .set_progress(format!(
                                "{}（{label}）…",
                                tr!(
                                    lang,
                                    "下载失败，正在切换镜像",
                                    "下載失敗，正在切換鏡像",
                                    "ダウンロード失敗。ミラーを切り替え中",
                                    "다운로드 실패. 미러 전환 중",
                                    "Download failed, switching mirror"
                                )
                            ))
                            .await;
                    }
                }
            }
        }
        return Err(format!(
            "静态包下载失败（已尝试直连和 {} 个镜像）：{}",
            DIST_ARCHIVE_MIRRORS.len(),
            failures.join("；")
        ));
    }
}

/// 把 tar 条目路径规整成安全相对路径：丢掉前导 `.`，拒绝 `..` 与绝对路径。
/// GitHub 发布的包是 `./index.html`，本地 build.rs 打的包是 `index.html`，两种都要吃下。
fn safe_relative_path(path: &std::path::Path) -> Option<PathBuf> {
    let mut relative = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => continue,
            std::path::Component::ParentDir | std::path::Component::RootDir => return None,
            other => relative.push(other.as_os_str()),
        }
    }
    if relative.as_os_str().is_empty() {
        None
    } else {
        Some(relative)
    }
}

/// 解开 toolbox.tar.gz 到目标目录（拒绝 `..` 与符号链接），返回文件数。
/// 升级流程与「解出编译进 exe 的内置包」共用。
pub fn extract_static_archive(bytes: &[u8], target: &std::path::Path) -> Result<usize, String> {
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| format!("读取静态包失败：{error}"))?;
    std::fs::create_dir_all(target).map_err(|error| format!("创建静态目录失败：{error}"))?;
    let mut count = 0usize;
    for entry in entries {
        let mut entry = entry.map_err(|error| format!("读取静态条目失败：{error}"))?;
        let entry_type = entry.header().entry_type();
        if entry_type.is_symlink() || entry_type.is_dir() {
            // 目录不单独落盘：解文件时按需 create_dir_all
            continue;
        }
        let path = entry
            .path()
            .map_err(|error| format!("读取静态路径失败：{error}"))?
            .to_path_buf();
        let Some(relative) = safe_relative_path(&path) else {
            continue;
        };
        if let Some(parent) = target.join(&relative).parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建解压目录失败：{error}"))?;
        }
        entry
            .unpack(target.join(relative))
            .map_err(|error| format!("解压静态文件失败：{error}"))?;
        count += 1;
    }
    Ok(count)
}

/// 启动时的自动更新：有新版本就后台下载并替换静态包，用户不用点「检查更新」。
///
/// 返回 `Ok(Some(commit))` = 真的更新到了这个 commit；`Ok(None)` = 已是最新；
/// `Err(_)` = 网络 / 解压失败（静默跳过，启动页仍可手动更新）。
pub async fn auto_update_toolbox(
    state: &Arc<ServerState>,
    token: usize,
) -> Result<Option<String>, String> {
    let _activity = state.activity_guard();
    let bytes = fetch_manifest(state, token, true).await?;
    let manifest: Value = serde_json::from_slice(&bytes)
        .map_err(|error| format!("GitHub manifest 不是 JSON：{error}"))?;
    let remote = manifest["commit"].as_str().unwrap_or("").to_string();
    if remote.is_empty() {
        return Err("GitHub manifest 缺少 commit".into());
    }
    let local = state.commit.read().await.clone();
    if local == remote {
        state.log(
            "update",
            &format!("启动时检查工具箱版本：已是最新 · {local}"),
        );
        return Ok(None);
    }
    let lang = state.lang().await;
    state
        .set_progress(format!(
            "{} {remote}…",
            tr!(
                lang,
                "发现工具箱新版本，正在自动更新",
                "發現工具箱新版本，正在自動更新",
                "ツールボックスの新バージョンを検出。自動更新中",
                "툴박스 새 버전 발견. 자동 업데이트 중",
                "New toolbox version found, auto-updating"
            )
        ))
        .await;
    let result = update_toolbox_with_token(state, token).await?;
    let commit = result["commit"].as_str().unwrap_or(&remote).to_string();
    state.log(
        "update",
        &format!("启动时自动更新工具箱：{local} → {commit}"),
    );
    Ok(Some(commit))
}

pub async fn update_toolbox(state: &Arc<ServerState>) -> Result<Value, String> {
    let _activity = state.activity_guard();
    let token = state.cancel_token();
    update_toolbox_with_token(state, token).await
}

async fn update_toolbox_with_token(
    state: &Arc<ServerState>,
    token: usize,
) -> Result<Value, String> {
    // 自动更新和手动「更新」互斥：同时替换同一个目录会把静态文件搅烂。
    if state
        .updating
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("工具箱正在更新中，请稍候".into());
    }
    let result = update_toolbox_inner(state, token).await;
    state.updating.store(false, Ordering::SeqCst);
    result
}

async fn update_toolbox_inner(state: &Arc<ServerState>, token: usize) -> Result<Value, String> {
    let lang = state.lang().await;
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }
    state
        .set_progress(tr!(
            lang,
            "正在获取工具箱更新…",
            "正在取得工具箱更新…",
            "ツールボックスの更新を取得中…",
            "툴박스 업데이트 받는 중…",
            "Fetching the toolbox update…"
        ))
        .await;
    let bytes = download_toolbox_archive(state, token).await?;
    if state.is_cancelled(token) {
        return Err(stopped(state).await);
    }
    state
        .set_progress(tr!(
            lang,
            "静态包下载完成，正在解压…",
            "靜態包下載完成，正在解壓…",
            "パッケージの取得完了。展開中…",
            "패키지 다운로드 완료. 압축 해제 중…",
            "Package downloaded, extracting…"
        ))
        .await;

    let temp = state.static_dir.with_extension("new");
    let backup = state.static_dir.with_extension("bak");
    let _ = std::fs::remove_dir_all(&temp);
    let _ = std::fs::remove_dir_all(&backup);
    std::fs::create_dir_all(&temp).map_err(|error| format!("创建临时目录失败：{error}"))?;

    let count = {
        state
            .set_progress(tr!(
                lang,
                "正在解压静态包…",
                "正在解壓靜態包…",
                "パッケージを展開中…",
                "패키지 압축 해제 중…",
                "Extracting the package…"
            ))
            .await;
        extract_static_archive(bytes.as_ref(), &temp)?
    };

    if !temp.join("index.html").is_file() {
        return Err("静态包缺少 index.html".into());
    }
    let manifest = std::fs::read_to_string(temp.join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let commit = manifest["commit"].as_str().unwrap_or("").to_string();
    let build = manifest["builtAt"].as_str().unwrap_or("").to_string();

    if state.is_cancelled(token) {
        let _ = std::fs::remove_dir_all(&temp);
        return Err(stopped(state).await);
    }
    state
        .set_progress(tr!(
            lang,
            "正在替换静态文件…",
            "正在替換靜態檔案…",
            "静的ファイルを置き換え中…",
            "정적 파일 교체 중…",
            "Replacing static files…"
        ))
        .await;
    std::fs::rename(&state.static_dir, &backup)
        .map_err(|error| format!("备份旧静态目录失败：{error}"))?;
    if let Err(error) = std::fs::rename(&temp, &state.static_dir) {
        let _ = std::fs::rename(&backup, &state.static_dir);
        return Err(format!("替换静态目录失败：{error}"));
    }
    let _ = std::fs::remove_dir_all(&backup);
    *state.commit.write().await = commit.clone();
    *state.build.write().await = build.clone();
    state
        .set_progress(format!(
            "{} {}",
            tr!(
                lang,
                "工具箱已更新到",
                "工具箱已更新到",
                "ツールボックスを更新しました",
                "툴박스 업데이트 완료",
                "Toolbox updated to"
            ),
            if commit.is_empty() {
                tr!(
                    lang,
                    "最新版本",
                    "最新版本",
                    "最新版",
                    "최신 버전",
                    "the latest version"
                )
            } else {
                &commit
            }
        ))
        .await;
    state.log(
        "update",
        &format!("工具箱静态包更新完成：commit={commit} build={build} files={count}"),
    );
    Ok(json!({
        "commit": commit,
        "build": build,
    }))
}

pub async fn start(static_dir: PathBuf, data_dir: PathBuf) -> Result<Arc<ServerState>, String> {
    let client = reqwest::Client::builder()
        .user_agent("coconut-app/0.2.0")
        .timeout(Duration::from_secs(180))
        .build()
        .map_err(|error| error.to_string())?;

    let manifest = std::fs::read_to_string(static_dir.join("manifest.json"))
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .unwrap_or(Value::Null);
    let commit = manifest["commit"].as_str().unwrap_or("").to_string();
    let build = manifest["builtAt"].as_str().unwrap_or("").to_string();
    let game_file = data_dir.join("game-data.json");
    let icons_dir = data_dir.join("icons");
    let settings_file = data_dir.join("settings.json");
    let settings = read_settings(&settings_file);
    let language = Lang::from_tag(&settings.language);
    let theme = if settings.theme == "dark" {
        "dark"
    } else {
        "light"
    };
    let plugins = Plugins::new(&data_dir);
    let (frames, _) = tokio::sync::broadcast::channel::<Value>(512);
    let game = std::fs::read_to_string(&game_file)
        .ok()
        .and_then(|text| serde_json::from_str::<GameData>(&text).ok())
        .unwrap_or_default();

    let state = Arc::new(ServerState {
        static_dir: static_dir.clone(),
        data_dir,
        game_file,
        icons_dir,
        game: RwLock::new(game),
        client,
        mirror_index: AtomicUsize::new(0),
        mirror_gen: AtomicUsize::new(0),
        theme: RwLock::new(theme.to_string()),
        commit: RwLock::new(commit),
        build: RwLock::new(build),
        progress: RwLock::new(String::new()),
        ready: AtomicBool::new(false),
        error: RwLock::new(String::new()),
        ws: WsHub::new(),
        app: RwLock::new(None),
        zoom: AtomicU64::new(1.0f64.to_bits()),
        crawling: AtomicBool::new(false),
        workshop_target: RwLock::new(None),
        updating: AtomicBool::new(false),
        cancel_gen: AtomicUsize::new(0),
        activity: AtomicUsize::new(0),
        plugins,
        console: crate::console_bus::ConsoleBus::default(),
        lang: RwLock::new(language),
        frames: frames.clone(),
        page_session: RwLock::new(None),
        settings_file,
    });
    let serve_dir =
        ServeDir::new(&static_dir).not_found_service(ServeFile::new(static_dir.join("200.html")));
    let app = Router::new()
        .route("/debug/console", get(console_handler))
        .route("/api/{*path}", any(api_proxy))
        // `/icons/*` 同时承载「本地化的游戏图标」和「工具箱自带的静态图标」，
        // 必须走同一个处理器：直接 nest 游戏图标目录会把工具箱的 icons/ 整个遮蔽。
        .route("/icons/{*path}", get(icons_handler))
        // 工具箱的 PWA Service Worker 会把旧版本页面缓存住（见 SW_KILL）。
        .route("/sw.js", get(sw_handler))
        .route("/registerSW.js", get(sw_handler))
        .fallback_service(serve_dir)
        .layer(axum::middleware::from_fn(cache_control))
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        )
        .layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .with_state(state.clone());

    let ws_app = Router::new()
        .route("/", get(ws_handler))
        .with_state(state.clone());

    let http_listener = TcpListener::bind(("127.0.0.1", TOOLBOX_PORT))
        .await
        .map_err(|error| format!("无法监听工具箱端口 {TOOLBOX_PORT}: {error}"))?;
    let ws_listener = TcpListener::bind(("127.0.0.1", WS_PORT))
        .await
        .map_err(|error| format!("无法监听 WS 端口 {WS_PORT}: {error}"))?;
    // 工坊反代端口：被占用时只记日志，不影响启动器主功能
    let workshop_listener = match TcpListener::bind(("127.0.0.1", WORKSHOP_PORT)).await {
        Ok(listener) => Some(listener),
        Err(error) => {
            state.log(
                "workshop",
                &format!("无法监听工坊反代端口 {WORKSHOP_PORT}：{error}"),
            );
            None
        }
    };

    state.ready.store(true, Ordering::SeqCst);

    tokio::spawn(async move {
        let _ = axum::serve(http_listener, app).await;
    });
    tokio::spawn(async move {
        let _ = axum::serve(ws_listener, ws_app).await;
    });
    if let Some(listener) = workshop_listener {
        let workshop_app = Router::new()
            .fallback(workshop_proxy)
            .with_state(state.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, workshop_app).await;
        });
    }
    // 插件：桥接宿主能力后启动所有启用中的插件，再把 WS 帧泵起来。
    {
        let bridge = Arc::new(ServerBridge {
            state: Arc::downgrade(&state),
            servers: Arc::new(crate::plugin_server::PluginServers::new()),
        });
        state.plugins.attach_bridge(bridge);
        state.plugins.start_all();
    }
    {
        let frame_state = state.clone();
        let mut frame_rx = frames.subscribe();
        tokio::spawn(async move {
            loop {
                let Ok(record) = frame_rx.recv().await else {
                    break;
                };
                let outgoing = record["direction"].as_str() == Some("send");
                let frame = record["frame"].clone();
                frame_state.plugins.debug_frame(frame.clone(), outgoing);
            }
        });
    }

    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_rotation_wraps_to_first_source() {
        let count = 1 + DIST_ARCHIVE_MIRRORS.len();
        // 镜像标签按序号 + 当前语言生成
        assert_eq!(mirror_label(Lang::ZhCn, 0), "直连");
        assert_eq!(mirror_label(Lang::ZhCn, 1), "镜像 1");
        assert_eq!(mirror_label(Lang::En, 0), "Direct");
        assert_eq!(mirror_label(Lang::En, 2), "Mirror 2");
        assert_eq!(mirror_label(Lang::Ja, 1), "ミラー 1");

        // 从「最后一个镜像」再切换一次，回到最开始的直连地址。
        let rotated = rotated_sources(count - 1);
        assert_eq!(rotated[0].0, count - 1);
        assert_eq!(rotated[1].0, 0);
        assert_eq!(rotated[1].1, DIST_ARCHIVE_URL);

        // 越界索引安全取模。
        assert_eq!(rotated_sources(count).first().map(|item| item.0), Some(0));
    }

    #[test]
    fn entity_paths_expand_character_lists() {
        let mut entries = HashMap::new();
        entries.insert(
            "/api/game/list/character".to_string(),
            json!({ "items": [{ "name": "今汐" }] }),
        );
        let paths = entity_paths(&entries);
        assert_eq!(paths.len(), 1);
        assert_eq!(paths[0], "/api/game/info/character/%E4%BB%8A%E6%B1%90");
    }

    #[test]
    fn api_cache_key_keeps_entity_query() {
        assert_eq!(
            api_cache_key("game/batch-images", Some("entity=character")),
            "/api/game/batch-images?entity=character"
        );
        assert_eq!(
            api_cache_key("game/list/character", None),
            "/api/game/list/character"
        );
    }

    #[test]
    fn icon_hash_is_stable() {
        assert_eq!(
            hash_url("https://static/a.webp"),
            hash_url("https://static/a.webp")
        );
        assert_ne!(
            hash_url("https://static/a.webp"),
            hash_url("https://static/b.webp")
        );
        assert_eq!(hash_url("x").len(), 16);
    }

    #[test]
    fn archive_paths_handle_both_layouts() {
        use std::path::Path;
        assert_eq!(
            safe_relative_path(Path::new("./index.html")),
            Some(PathBuf::from("index.html"))
        );
        assert_eq!(
            safe_relative_path(Path::new("index.html")),
            Some(PathBuf::from("index.html"))
        );
        assert_eq!(
            safe_relative_path(Path::new("./_app/immutable/a.js")),
            Some(PathBuf::from("_app/immutable/a.js"))
        );
        assert_eq!(safe_relative_path(Path::new("../escape.txt")), None);
        assert_eq!(safe_relative_path(Path::new("/abs.txt")), None);
        assert_eq!(safe_relative_path(Path::new("./")), None);
    }

    #[test]
    fn static_archive_roundtrip() {
        // 造一个和 build.rs 产出一致的包：条目不带 "./" 前缀
        let root = std::env::temp_dir().join("coconut-archive-test");
        let source = root.join("source");
        let target = root.join("target");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(source.join("_app")).expect("mkdir");
        std::fs::write(source.join("index.html"), b"<html></html>").expect("write html");
        std::fs::write(source.join("_app/app.js"), b"console.log(1)").expect("write js");
        std::fs::write(source.join("manifest.json"), b"{\"commit\":\"abc\"}")
            .expect("write manifest");

        let mut archive = Vec::new();
        {
            let encoder = flate2::write::GzEncoder::new(&mut archive, flate2::Compression::fast());
            let mut builder = tar::Builder::new(encoder);
            builder.append_dir_all(".", &source).expect("tar");
            let encoder = builder.into_inner().expect("tar finish");
            encoder.finish().expect("gz finish");
        }

        let count = extract_static_archive(&archive, &target).expect("extract");
        assert_eq!(count, 3);
        assert!(target.join("index.html").is_file());
        assert!(target.join("_app/app.js").is_file());
        assert_eq!(
            std::fs::read_to_string(target.join("manifest.json")).expect("read"),
            "{\"commit\":\"abc\"}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn static_cache_policy_keeps_html_fresh() {
        // 页面入口必须回源校验，否则更新后 WebView2 还是旧页面
        assert_eq!(static_cache_value("/"), Some("no-cache"));
        assert_eq!(static_cache_value("/200.html"), Some("no-cache"));
        assert_eq!(static_cache_value("/manifest.json"), Some("no-cache"));
        assert_eq!(static_cache_value("/sw.js"), Some("no-cache"));
        // 带内容哈希的资源可以长缓存
        assert_eq!(
            static_cache_value("/_app/immutable/chunks/BDPPuBhx.js"),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(
            static_cache_value("/icons/abc123.webp"),
            Some("public, max-age=31536000, immutable")
        );
        // 代理接口不动缓存头
        assert_eq!(static_cache_value("/api/v1/characters"), None);
        assert_eq!(static_cache_value("/v1/models"), None);
    }

    #[test]
    fn service_worker_shim_drops_workbox_precache() {
        // 空壳 SW 不能注册 fetch 处理器（否则还会拦请求、继续喂缓存）
        assert!(!SW_KILL.contains("addEventListener('fetch'"));
        assert!(SW_KILL.contains("caches.delete"));
        assert!(SW_KILL.contains("self.skipWaiting()"));
        // 只清 Workbox 预缓存，业务自己的图片缓存（data-cdn）要留着
        assert!(SW_KILL.contains("/workbox|precache/i"));
        assert!(!SW_KILL.contains("data-cdn"));
    }

    #[test]
    fn workshop_cookie_and_location_rewrite() {
        // 去掉 Domain，其余属性原样保留
        assert_eq!(
            rewrite_set_cookie("sid=abc; Domain=.wuwa-afyg-share.200503.xyz; Path=/; HttpOnly; Secure; SameSite=Lax"),
            "sid=abc; Path=/; HttpOnly; Secure; SameSite=Lax"
        );
        assert_eq!(
            rewrite_set_cookie("a=1; Path=/; SameSite=None; Secure"),
            "a=1; Path=/; SameSite=None; Secure"
        );
        // Location：上游域换成本机反代
        assert_eq!(
            rewrite_location(
                "https://wuwa-afyg-share.200503.xyz/login?next=%2F",
                "https://wuwa-afyg-share.200503.xyz"
            ),
            "http://127.0.0.1:47822/login?next=%2F"
        );
        // 不是上游域就不动
        assert_eq!(
            rewrite_location("/buff-sets", "https://wuwa-afyg-share.200503.xyz"),
            "/buff-sets"
        );
    }

    #[test]
    fn icon_resolution_prefers_local_then_static() {
        let root = std::env::temp_dir().join("coconut-icons-test");
        let icons = root.join("icons");
        let static_dir = root.join("static");
        let static_icons = static_dir.join("icons");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&static_icons).expect("mkdir static");
        std::fs::create_dir_all(&icons).expect("mkdir icons");
        std::fs::write(static_icons.join("placeholder.svg"), b"<svg/>").expect("write static");
        std::fs::write(icons.join("abc123.webp"), b"webp").expect("write local");

        // 本地游戏图标
        let local = resolve_icon(&icons, &static_dir, "abc123.webp").expect("local icon");
        assert_eq!(local, icons.join("abc123.webp"));
        // 工具箱自带图标（同一路径前缀，不能被遮蔽）
        let bundled = resolve_icon(&icons, &static_dir, "placeholder.svg").expect("bundled icon");
        assert_eq!(bundled, static_icons.join("placeholder.svg"));
        // 目录穿越与不存在的文件
        assert!(resolve_icon(&icons, &static_dir, "../secret.txt").is_none());
        assert!(resolve_icon(&icons, &static_dir, "missing.webp").is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn icons_route_serves_local_and_static_icons() {
        use axum::http::Request;
        use tower::ServiceExt;

        let root = std::env::temp_dir().join("coconut-icons-route-test");
        let icons = root.join("icons");
        let static_dir = root.join("static");
        let static_icons = static_dir.join("icons").join("weapon-type");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&static_icons).expect("mkdir static icons");
        std::fs::create_dir_all(&icons).expect("mkdir local icons");
        std::fs::write(static_icons.join("长刃.webp"), b"bundled").expect("write bundled");
        std::fs::write(icons.join("abc123.webp"), b"local").expect("write local");

        let state = Arc::new(ServerState {
            static_dir: static_dir.clone(),
            data_dir: root.clone(),
            game_file: root.join("game-data.json"),
            icons_dir: icons.clone(),
            game: RwLock::new(GameData::default()),
            client: reqwest::Client::new(),
            mirror_index: AtomicUsize::new(0),
            mirror_gen: AtomicUsize::new(0),
            theme: RwLock::new("light".into()),
            commit: RwLock::new(String::new()),
            build: RwLock::new(String::new()),
            progress: RwLock::new(String::new()),
            ready: AtomicBool::new(true),
            error: RwLock::new(String::new()),
            ws: WsHub::new(),
            app: RwLock::new(None),
            zoom: AtomicU64::new(1.0f64.to_bits()),
            crawling: AtomicBool::new(false),
            workshop_target: RwLock::new(None),
            updating: AtomicBool::new(false),
            cancel_gen: AtomicUsize::new(0),
            activity: AtomicUsize::new(0),
            plugins: Plugins::new(&root),
            console: crate::console_bus::ConsoleBus::default(),
            lang: RwLock::new(Lang::En),
            frames: tokio::sync::broadcast::channel(8).0,
            page_session: RwLock::new(None),
            settings_file: root.join("settings.json"),
        });
        let app = Router::new()
            .route("/icons/{*path}", get(icons_handler))
            .with_state(state);

        let fetch = |uri: &'static str| {
            let app = app.clone();
            async move {
                let response = app
                    .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                    .await
                    .expect("router");
                let status = response.status();
                let body = axum::body::to_bytes(response.into_body(), 64 * 1024)
                    .await
                    .expect("body");
                (status, body)
            }
        };

        let (status, body) = fetch("/icons/abc123.webp").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&body[..], b"local");

        // 工具箱自带图标不会被游戏图标目录遮蔽（含中文文件名）
        let (status, body) = fetch("/icons/weapon-type/%E9%95%BF%E5%88%83.webp").await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(&body[..], b"bundled");

        let (status, _) = fetch("/icons/missing.webp").await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn transcode_reencodes_as_webp() {
        use image::ImageEncoder;
        let mut png = Vec::new();
        {
            let image = image::RgbaImage::from_pixel(8, 4, image::Rgba([10, 20, 30, 255]));
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(image.as_raw(), 8, 4, image::ExtendedColorType::Rgba8)
                .expect("png encode");
        }
        let webp = transcode_webp(&png).expect("transcode");
        assert_eq!(&webp[..4], b"RIFF");
        assert_eq!(&webp[8..12], b"WEBP");
        let decoded = image::load_from_memory(&webp).expect("decode webp");
        assert_eq!((decoded.width(), decoded.height()), (8, 4));
        assert_eq!(decoded.to_rgba8().get_pixel(3, 2).0, [10, 20, 30, 255]);
    }
}
