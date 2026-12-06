# 椰果工具箱启动器 · coconut-app

Tauri 桌面启动器：本地打开椰果工具箱，并自动接管 AI 助手配置。

现在**运行时不再依赖 Node、git、pnpm**：

- 工具箱静态产物由 <code>adapter-static</code> 构建；
- Tauri 的 Rust 进程直接启动静态文件服务、API 反向代理和 WebSocket 接管服务；
- 只有构建工具箱静态产物时才需要 Node/pnpm，打包后的启动器不需要它们。

## 相关仓库

- [`wuwa-afyg-tool`](https://github.com/d4rkOfficial/wuwa-afyg-tool) — 工具箱本体（SvelteKit）
- [`wuwa-afyg-share`](https://github.com/d4rkOfficial/wuwa-afyg-share) — 椰果工坊：分享站 +
  [启动器下载页](https://wuwa-afyg-share.200503.xyz/launcher)
- [`coconut-app-plugin-sdk`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk) — 插件开发 SDK
  （示例 + 打包 / 热部署 / 自查 / 测试）

写插件请用 SDK：里面已有完整示例、类型声明和一键热重载，不必照着本文件手写单文件。

---

## 当前架构

~~~text
┌────────────────────────────────────┐
│ Tauri 窗口 / Rust 进程               │
│                                    │
│  ┌─ 47821 ──────────────────────┐  │
│  │ 工具箱静态文件                 │  │
│  │ /api/game/* -> 工坊；其余 -> 官方 API │  │
│  └───────────────────────────────┘  │
│  ┌─ 8765 ───────────────────────┐  │
│  │ WS 接管 / 插件宿主 / 浮层宿主   │  │
│  └───────────────────────────────┘  │
└────────────────────────────────────┘
               │
               ▼
    工具箱子页面（WebView2）
    http://127.0.0.1:47821/#websocket=127.0.0.1:8765
~~~

所有服务都在 Rust 进程内：

- 静态文件服务
- SvelteKit <code>/api/*</code> 反向代理
- WebSocket 接管
- AI 配置文件同步、主题透传、默认配置清理
- 窗口卸载 / 浏览器数据清理

---

## 静态产物与 GitHub Release

静态产物不再单独维护 <code>coconut-toolbox-dist</code> 仓库，全部在工具箱源码仓库完成：

~~~text
https://github.com/d4rkOfficial/wuwa-afyg-tool
~~~

push 到 <code>main</code> 后，<code>.github/workflows/release-toolbox.yml</code> 会：

1. 用 <code>DEPLOY_TARGET=static</code> 构建 adapter-static 产物；
2. 生成 <code>build/manifest.json</code>（version / commit / builtAt）；
3. 打包 <code>toolbox.tar.gz</code>；
4. 创建 <code>toolbox-&lt;sha&gt;</code> Release，并上传：

   - <code>manifest.json</code>
   - <code>toolbox.tar.gz</code>

5. 默认保留最近 3 个 Release，更旧的 Release 连同 git tag 自动删除。

启动器检查更新时读取：

~~~text
https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download/manifest.json
https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download/toolbox.tar.gz
~~~

> 首次启用时，在仓库 <code>Settings → Actions → General → Workflow permissions</code> 选择 <code>Read and write permissions</code>，否则 workflow 创建 Release 会 403。

启动器构建时会内置一份静态产物：

~~~text
coconut-app\src-tauri\toolbox-static     不入库，构建前由 GitHub Actions 从最新 Release 拉取
~~~

发布流程：<code>release-app.yml</code> 在每次构建前下载 <code>wuwa-afyg-tool</code> 的
<code>toolbox.tar.gz</code> + <code>manifest.json</code> 解压到 <code>src-tauri/toolbox-static/</code>，
再由 <code>build.rs</code> 打进 exe。所以每个椰果启动器版本内置的都是**构建时最新的工具箱**，
仓库里不再维护这份 8 MB 的静态目录（已加入 <code>.gitignore</code>）。

本地构建时如果想复现 CI 行为，先手工执行：

~~~bash
BASE="https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download"
curl -fsSL -o toolbox.tar.gz "$BASE/toolbox.tar.gz"
curl -fsSL -o manifest.json "$BASE/manifest.json"
mkdir -p src-tauri/toolbox-static
tar -xzf toolbox.tar.gz -C src-tauri/toolbox-static
cp manifest.json src-tauri/toolbox-static/manifest.json
~~~

<code>dist\</code> 里只有 <code>coconut-app.exe</code> 一个文件（15.69 MB），不再复制一份
<code>toolbox-static</code> —— 静态产物已经内嵌在 exe 里（见「单文件便携」）。
如果确实想在 exe 同级放一份可热替换的静态目录，仍然会被优先使用。

> <code>manifest.json</code> 里存的是**短 sha**：检查更新时是拿它和 GitHub Release 的
> <code>manifest.json</code> 逐字比较的，写全 40 位会让启动器永远认为「有新版本」。

便携版仍可直接替换 <code>dist/toolbox-static</code>，无需重新编译 Rust。

---

## 启动页

- 黑白灰现代工具风格，红黄绿仅作为状态点 / 细节点缀。
- **沉浸式标题栏**：窗口无系统装饰（<code>decorations: false</code>），没有左上角标题；
  顶部 38px 是拖动区，右上角是绿（最小化）/ 黄（缩放）/ 红（关闭）三个圆点。
- 全局禁用文本选中（<code>user-select: none</code>），输入框单独放开。
- 右侧展示 <code>icon.svg</code> 椰果图标（纯装饰，不再有任何长按交互）。
- 顶部：<code>Wuthering Waves Coconut Toolbox</code> / <code>Vol. 1 — 排轴 / 拉表 / 配装 / 计算</code>。
- 底部：<code>鸣潮社区公益工具</code>。
- 主按钮：启动工具箱。
- **检查 / 更新期间主按钮变红，文案是「停止更新」**：点它立刻停止当前的检查或下载
  （手动检查、手动更新、游戏数据拉取、启动时的自动更新都算），停止后按钮恢复「启动工具箱」。
- **工具箱页面有下载行为时自动打开系统下载目录**：在工具箱里导出工程、下载文件等，
  启动器会立刻弹出系统「下载」文件夹（Windows 资源管理器 / macOS Finder / Linux 文件管理器），
  多条下载在 1.2 秒内只弹一次。
- 两个检查按钮：检查工具箱版本更新、检查游戏数据版本更新。
  检查结果 3 秒后恢复默认文案，且两个按钮文案不同：
  「工具箱已是最新版本」/「游戏数据已是最新版本」。
- 主页的游戏数据版本号与左侧「游戏数据版本」文字等大、按基线对齐。
- 工具箱「检查版本」与「下载更新」两个阶段都带「太慢了？切换镜像」链接：
  点击后显示「已切换」并禁用，1 秒后恢复；镜像按 直连 → 镜像 1 → 镜像 2 → 直连 轮换。
- **右下角**两个按钮：「插件」+「卸载并删除本地数据」。
  - 「插件」打开插件弹窗（列表 / 启停 / 重载 / 打开目录 / 重新扫描），
    见「插件」一节；免费模型是 SDK 示例插件，开关也在那个弹窗里；
  - 按钮文案固定是「插件」，状态只看小圆点：默认黄灯（正常），有插件报错时转红灯；
  - 卸载按钮点击后弹出分步卸载弹窗。
- 跟随系统昼夜主题，并通过 WS 把 <code>theme_mode</code> 透传到工具箱。
- **标题栏左侧的太阳 / 月亮按钮**可以手动切换昼夜：点过之后就不再跟随系统，
  选择会写进 <code>settings.json</code> 的 <code>theme</code>，下次启动照旧，
  并且会通过 WS 的 <code>set_setting theme_mode</code> 同步进工具箱。
- **界面语言跟随操作系统**：简体中文 / 繁體中文 / 日本語 / 한국어，其它语言一律英文。
  判定用 <code>navigator.languages</code>（WebView2 直接给系统语言列表），
  <code>zh-Hant / zh-HK / zh-MO</code>（以及旧的 <code>zh-TW</code>）走繁体，其余 <code>zh-*</code> 走简体；语言标签统一用 <code>zh-Hans</code> / <code>zh-Hant</code>。
  Rust 侧的进度行、卸载步骤也用同一语言（前端 <code>set_language</code> 告诉后端）。
- 弹窗遮罩跟着主题走：**白天白色、夜间黑色**（<code>--overlay</code> 变量）。
- **滚动条**：WebView2 里 <code>::-webkit-scrollbar</code> 不生效、标准 <code>scrollbar-color</code>
  又会带出箭头和轨道，所以原生滚动条整体隐藏（<code>scrollbar-width: none</code>），
  滑块由前端自绘（<code>.scroll-thumb</code>）：5px 圆角、没有轨道和端点，
  指针进入容器 / 焦点落进去 / 正在滚动时才出现，离开 0.9 秒淡出。

固定端口：

| 端口 | 用途 |
| --- | --- |
| 47821 | 工具箱 + API 代理 + `/icons` |
| 8765 | WS 接管 |
| 47822 | 椰果工坊同站反代（见「工坊反代」） |

固定 47821 是为了让 WebView2 的 localStorage / IndexedDB origin 稳定。

---

## 工具箱沉浸式外壳

工具箱窗口同样没有系统标题栏。「启动工具箱」后，工具箱的 WS 首次握手（<code>hello</code>）
会让启动器调用 <code>run_js</code> 把 <code>src-tauri/src/shell_inject.js</code> 注入页面
（幂等，重连 / 刷新会重新挂载）：

- sidebar 直接顶到窗口边缘，沉浸式全高；
- welcome 页顶部留出一段 padding，高度 = 活动工程顶部工具栏高度
  （<code>--coconut-titlebar-h</code>，实测工具栏实际高度）；
- 这段 padding 与活动工程的顶部工具栏都可以拖动窗口；
- 拖动区只覆盖 sidebar 右侧的内容区：**sidebar 顶部（logo / 回主页入口）不参与拖动**，
  点击照常交给工具箱；
- 顶部工具栏里的「WS 远程接管」「使用帮助」按钮隐藏（启动器已常驻接管）；
- **WS 接管被强制开启、且用户关不掉**：
  - 注入时把 <code>localStorage</code> 的 <code>wuwa-afyg:ws-prefs:enabled</code>
    写成 <code>1</code>、<code>wuwa-afyg:ws-prefs:url</code> 补成 <code>127.0.0.1:8765</code>，
    这样以后刷新 / 重进都会自动重连（不只靠 <code>#websocket=</code> hash）；
  - 设置 → 连接配置 里「WS 远程接管」整块（开关 + 地址 + 状态）被隐藏，用户点不到；
  - 还有一层看门狗：每 0.8 秒检查一次那个开关，一旦被改成 <code>0</code>（别的入口改的、
    旧版本残留、或者用户在设置里抢在隐藏生效前点掉），立刻写回 <code>1</code>
    并把 <code>#websocket=127.0.0.1:8765</code> 重新挂上——工具箱监听 <code>hashchange</code>，
    会当场重连。启动器的日志里能看到重连后的 <code>hello</code>。
- 拖动区右侧只有三个窗口按钮：<code>最小化</code> · <code>缩放窗口</code> · <code>关闭</code>；
- 整体缩放改用快捷键 **<code>Ctrl</code> + <code>-</code> / <code>=</code>**：单击一次 5%，
  按住 0.42 秒后每 110ms 连调（线性），范围 **90% – 120%**；注入脚本在捕获阶段拦截，
  不会透传给工具箱；
- 图标用 <code>mix-blend-mode: difference</code> + 白色描边，自动与下方背景反色；
- 数据上游文案改写：工具箱里写死的 <code>Nanoka (nanoka.cc)</code> / <code>nanoka</code>
  一律显示为 <code>local</code>（数据由启动器本地兜底）；
- Toast 位置改写：设置里是 <code>top-right</code>（或默认）时，强制成 <code>bottom-left</code>
  （右上角会压住窗口控制区），并写回 <code>wuwa-afyg:interaction-prefs:toast-position</code>；
  用户之后自己改成别的值就立即让位；
- 屏蔽「缓存清理」入口：设置 → 数据 里的「缓存清理」导航按钮隐藏（「全部清理 / 清理本类」也一并隐藏）。
  注意这只挡 UI，工具箱内置 AI 仍可用 <code>set_setting clear_cache</code>；
- 图标缓存预热：打开工具箱后读本机 <code>/api/game/batch-images?entity=*</code>，把这些
  <code>/icons/*.webp</code> 塞进工具箱自己的 CacheStorage <code>data-cdn</code>，
  避免它再为同一批图发请求（每次会话只做一次，记在 <code>sessionStorage</code>）；
- AI 助手悬浮窗（<code>.ai-assistant</code>）让出标题栏：工具箱全尺寸时高度按
  <code>window.innerHeight - 24</code> 算、位置还能拖到 y≈12，会压住我们的标题栏。
  注入脚本给它加 <code>max-height: calc(100dvh - var(--coconut-titlebar-h) - 16px)</code>，
  并把 <code>top</code> 顶到标题栏下方 8px。
- **不再自动打开 AI 悬浮窗**：以前每次 WS 握手都会 <code>btn.click()</code> 把它展开。
  现在只有在确认工具箱里的 AI 助手是开启状态（或第一次使用）时才打开；
  用户关了 AI 助手，注入脚本连 <code>.ai-assistant</code> 节点都不会去点（此时它压根不渲染）。

> 工具箱的 JSON 缓存（IndexedDB <code>wuwa-afyg-cache</code> / store <code>kv</code>，
> key 形如 <code>wuwa-afyg:v2:list:character</code>）存的是**它自己的数据源**
> <code>https://static.nanoka.cc/ww/&lt;version&gt;/*.json</code> 的原始结构；
> 启动器下载的 <code>/api/v1/*</code> 是另一套结构，直接写进那些 key 会被当成 nanoka 数据解析，
> 所以没有做「把 game-data.json 写进工具箱缓存」。

控制簇通过一条独立 WS 连接向启动器发 <code>{"type":"window","action":...}</code>：

| action | 行为 |
| --- | --- |
| <code>drag</code> | 系统级拖动（<code>start_dragging</code>） |
| <code>zoom-set</code> | 设置整体缩放，启动器夹到 90% – 120% |
| <code>minimize</code> / <code>maximize-toggle</code> / <code>close</code> | 窗口控制 |
| <code>state</code> | 返回当前缩放，页面重载后恢复档位 |

### 工坊反代（47822）

工具箱的「椰果工坊」是一个 <code>&lt;iframe title="椰果工坊"&gt;</code>，指向外站
（默认 <code>https://wuwa-afyg-share.200503.xyz</code>，用户也可以填任意工坊地址）。

直接嵌入时 iframe 的文档是**外站**，而外层页面是 <code>http://127.0.0.1:47821</code>：
两者不同站，外站下发的 <code>SameSite=Lax/Strict</code> 会话 cookie 在 iframe 里
会被浏览器丢掉，于是每刷新一次工坊就退出登录。

启动器在 **47822** 起一条同站反代（同主机、仅端口不同 → **同 site**，cookie 照常生效）：

~~~text
iframe src = http://127.0.0.1:47822/<原 path>?<原 query>&__coconut_target=<原 origin>
~~~

- 注入脚本 <code>rewriteWorkshop()</code> 扫描 <code>iframe[title="椰果工坊"]</code>，
  把任意 <code>http(s)://</code> 外站 src 改写成上面的形式（已是 47822 / 本地地址的跳过，幂等）；
- 反代用 <code>?__coconut_target=</code> 记住上游 origin（<code>state.workshop_target</code>），
  之后该 iframe 发出的绝对路径请求（<code>/login</code>、静态资源、XHR）都沿用它；
- 请求头 <code>origin</code> / <code>referer</code> 改写成上游自己的 origin，
  避免上游 CSRF 校验失败；<code>host</code> 交给 reqwest 按 URL 重算；
- 响应：<code>set-cookie</code> 去掉 <code>Domain=</code> 之后原样转发（<code>Secure</code> 保留，
  127.0.0.1 属于 trustworthy origin），<code>location</code> 里的上游 origin 换回
  <code>http://127.0.0.1:47822</code>，并剥掉 <code>content-length</code> / CSP /
  <code>strict-transport-security</code> / <code>x-frame-options</code>，body 以流式转发；
- 不依赖工坊源码，工坊作者发版不用同步改启动器。

> 端口被占用时启动不会失败，只在日志里提示「无法监听工坊反代端口 47822」，
> 此时工坊退回直连（登录态可能丢失，其余功能正常）。

---

## 运行

~~~text
dist\coconut-app.exe
~~~

需要：

- Windows WebView2 Runtime
- 无需 Node / git / pnpm
- 游戏数据未缓存时，<code>/api/game/*</code> 反代到工坊游戏数据接口，其它 <code>/api/*</code> 仍反代官方 API，需要网络
- 点「检查游戏数据版本更新」可把 API 数据与图标拉到本地（先增量后全量），之后优先读本地文件
- 拉取期间主按钮是红色的「停止更新」，点它随时停止；停止后即可正常启动工具箱
- 免费模型和 AI 助手仍然需要网络

### 工具箱下载 → 弹出系统下载目录

主窗口改成在 Rust 里用 <code>WebviewWindowBuilder::from_config</code> 创建
（<code>tauri.conf.json</code> 的窗口加 <code>"create": false</code>），这样才能挂上
<code>on_download</code>：工具箱页面（例如导出工程）一旦发起下载，启动器就用系统命令
把下载目录弹出来。

| 平台 | 命令 | 下载目录 |
| --- | --- | --- |
| Windows | <code>explorer.exe &lt;dir&gt;</code> | <code>PathResolver::download_dir()</code>（Known Folder） |
| macOS | <code>open &lt;dir&gt;</code> | <code>~/Downloads</code> |
| Linux | <code>xdg-open &lt;dir&gt;</code> | XDG <code>DOWNLOAD</code>，取不到就 <code>~/Downloads</code> |

下载事件在 UI 线程同步回调，处理器里**只读启动器自己的状态**，不调用任何会 dispatch
回主线程的 webview API（否则死锁）；1.2 秒内的多条下载只弹一次窗口。
下载本身仍然走 WebView 的默认保存位置，启动器只负责打开目录。

### 单文件便携

<code>coconut-app.exe</code> 把工具箱静态产物（<code>toolbox.tar.gz</code>）**编进了二进制**：
<code>build.rs</code> 在构建时把 <code>toolbox-static/</code> 打成一个 gzip 包放进 <code>OUT_DIR</code>，
运行时用 <code>include_bytes!</code> 读取。exe 因此从 ~6 MB 变成 ~16 MB。

首次启动时静态目录按这个顺序准备（任何一步成功就停）：

1. <code>%APPDATA%\com.coconut.launcher\toolbox-static\index.html</code> 已存在 → 直接用；
2. 安装版：<code>resource_dir()/toolbox-static</code> 或 <code>exe 同级\toolbox-static</code>
   （MSI 安装、便携目录都走这里）；
3. 单文件：把内嵌的压缩包解到数据目录；
4. 以上都不行 → 建一个空目录，**启动页提示「本地缺少工具箱静态文件，请点「检查更新」下载」**，
   不再在 setup 阶段 panic 闪退。

> 0.1.0 的旧构建在第 4 步是直接 <code>return Err</code>，Tauri 会把 setup 失败升级成
> <code>panic → 0xC0000409</code> 直接退出，用户连报错窗口都看不到（单文件运行时 100% 复现）。
> 现在这条路径改成降级提示，且 <code>release</code> 构建不再把开发机的
> <code>CARGO_MANIFEST_DIR\toolbox-static</code> 当兜底。

### MSI 体积

静态产物只存一份（内嵌在 exe 里），所以 <code>tauri.conf.json</code> 的
<code>bundle.resources</code> **去掉了** <code>toolbox-static/**/*</code>：

| 配置 | MSI 大小 |
| --- | --- |
| 内嵌 + <code>resources</code> 再装一份（重复） | 12.52 MiB |
| 只有内嵌（当前） | **7.92 MiB** |

MSI 里现在只有一个文件条目（<code>coconut-app.exe</code>）；首次启动时由 exe 自己把
内嵌的静态包解到 <code>%APPDATA%</code>。代价是安装目录里没有可热替换的
<code>toolbox-static</code>（需要时手动放一个同目录即可，优先级高于内嵌）。

---

## 构建

前端启动页是原生 HTML/CSS/JS，无需构建。Rust/Tauri：

~~~bash
pnpm install
node node_modules/@tauri-apps/cli/tauri.js build
~~~

如果使用 <code>pnpm dev</code> 遇到 Tauri CLI 参数错误，直接使用上面的 <code>node ... tauri.js</code>。

### 启动页截图 / 立绘处理

两个 npm task（都要先 <code>npm i --no-save sharp</code>，sharp 不进 devDependencies，免得拖慢 CI）：

~~~bash
npm run shot     # 跑启动器首页截图：亮色 / 暗色各一张 -> dist/preview-light.png / preview-dark.png
npm run frames   # assets/coconut/{open,blink}.png 对齐裁切 -> ui/coconut-{open,blink}.webp
~~~

- <code>npm run shot</code> 会临时改写 <code>settings.json</code> 的 <code>theme</code>（跑完还原），
  启动 <code>dist/coconut-app.exe</code>，等「启动时检查工具箱版本」写进 <code>service.log</code>
  且左下角状态区连续两帧不变才截图，所以不会截到「检查中 / 更新中」；
  连拍三帧挑最稳的一帧，避开偶发的闭眼帧；
- 产物是窗口本身：圆角、背景全透明、四周不加留白，直接贴落地页就能用；
- <code>npm run frames</code> 按 alpha 包围盒把睁眼 / 闭眼两帧等比缩放到同一画布，
  头顶对齐、水平居中——两帧必须像素同框，否则眨眼会「跳位 + 重影」。

### 三平台自动构建（GitHub Actions）

<code>.github/workflows/release-app.yml</code>：push 到 <code>main</code>、push <code>v*</code> tag
（或 Actions 页面手动 <code>workflow_dispatch</code>）会跑四路构建：

| Runner | 目标 | 产物 |
| --- | --- | --- |
| windows-latest | x86_64-pc-windows-msvc | MSI 安装包 + 单文件便携 exe |
| macos-latest | aarch64-apple-darwin | .app / .dmg（未签名） |
| macos-15-intel | x86_64-apple-darwin | .app / .dmg（未签名） |
| ubuntu-22.04 | x86_64-unknown-linux-gnu | .deb + .AppImage |

- Release 资产统一用固定 ASCII 文件名，方便分享站写死直链：

  | 资产名 | 平台 |
  | --- | --- |
  | <code>coconut-app-windows-x64.msi</code> / <code>coconut-app-windows-x64.exe</code> | Windows x64 |
  | <code>coconut-app-macos-aarch64.dmg</code> / <code>coconut-app-macos-x64.dmg</code> | macOS |
  | <code>coconut-app-linux-x64.deb</code> / <code>coconut-app-linux-x64.AppImage</code> | Linux x64 |

- **push 到 main 就会自动发版**：<code>prepare</code> job 读 <code>package.json</code> 的版本号凑成
  <code>v&lt;版本&gt;</code>，这个 tag 还没有 Release 才继续四路构建并发版；
  版本号没动（Release 已存在）就整体跳过，不会重复发；
- 仍然可以直接 push <code>v0.4.0</code> 这种 tag 发版（tag 名优先于 package.json）；
- 手动 <code>workflow_dispatch</code> 只构建并上传 workflow artifact，不发版；
- 构建前会先跑 <code>npm run builtin</code> 打包内置插件（现在 builtin/ 下没有子目录时自动跳过）；
- 发版流程：改 <code>package.json</code> / <code>src-tauri/tauri.conf.json</code> /
  <code>src-tauri/Cargo.toml</code> 三处版本号 → 提交并 push 到 <code>main</code> 即可；
  想跳过版本号直接重发某个版本时，才手动打 tag：
  <code>git tag v0.4.0 &amp;&amp; git push origin v0.4.0</code>；
- 仓库 <code>Settings → Actions → General → Workflow permissions</code> 需要选
  <code>Read and write permissions</code>，否则创建 Release 会 403。

### MSI 安装包外观

安装界面用了自定义位图（WiX 标准尺寸，24 位 BMP）：

| 文件 | 尺寸 | 用在哪 |
| --- | --- | --- |
| <code>assets/msi/banner.bmp</code> | 493 × 58 | 各安装页顶部的横幅 |
| <code>assets/msi/dialog.bmp</code> | 493 × 312 | 欢迎页 / 完成页 / 准备页的整块背景 |
| <code>assets/msi/render/</code> | — | 两张图的 HTML/CSS 源，改完重新渲染即可 |

**排版必须避开 WiX 自己画的文字**（MSI 控件几何，1 unit = 1/72 inch，96 DPI 下 ×4/3）：

- 横幅 370 × 44 units = 493 × 58 px；页面标题在左侧 <code>x 15..215 units（20..287 px）</code>，
  所以**品牌只能放右侧**，左侧留空；
- 侧图 370 × 234 units = 493 × 312 px；欢迎页 / 完成页的标题与说明从
  <code>x = 135 units（180 px）</code> 开始，所以**品牌只能放左侧 176 px 的竖栏**。

第一版没注意这两点，结果横幅的 logo 被页面标题压住、侧图的大标题跟安装程序正文重叠。

渲染 → 转 BMP：

~~~powershell
# 无头 Edge 按精确像素渲染（否则视口比图矮会裁掉底部）
msedge --headless --force-device-scale-factor=1 --remote-debugging-port=9223 --window-size=700,500 "^
  file:///<repo>/assets/msi/render/banner.html"
# CDP: Emulation.setDeviceMetricsOverride(493x58 / 493x312) → Page.captureScreenshot
# 再用 System.Drawing 以 Format24bppRgb 存成 .bmp
~~~

在 <code>tauri.conf.json</code> 里接上：

~~~json
"bundle": {
  "publisher": "椰果工具箱",
  "copyright": "© 2026 椰果工具箱 · 鸣潮社区公益工具",
  "windows": {
    "wix": {
      "language": "zh-Hans",
      "bannerPath": "../assets/msi/banner.bmp",
      "dialogImagePath": "../assets/msi/dialog.bmp"
    }
  }
}
~~~

图是先在无头 Edge 里按精确像素渲染 PNG，再转成 24bpp BMP 的（细节见上一节）。

> <code>publisher</code> 不设时默认取 identifier 的第二段（<code>coconut</code>），
> 「应用和功能」里会很难看，所以显式写成「椰果工具箱」。

<code>productName</code> 也改成了「椰果工具箱」：它决定「应用和功能」里的显示名、
安装目录（<code>INSTALLDIR = 椰果工具箱</code>）和 MSI 文件名；exe 仍是
<code>coconut-app.exe</code>（由 Cargo 包名决定），所以 <code>dist</code> 的便携部署方式不受影响。

产物：

~~~text
src-tauri\target\release\bundle\msi\椰果工具箱_<版本>_x64_zh-CN.msi
~~~


工具箱静态产物在 <code>wuwa-afyg-tool</code> 仓库构建并自动发布 Release：

~~~bash
DEPLOY_TARGET=static pnpm run build
node scripts/write-static-manifest.mjs
tar -czf toolbox.tar.gz -C build .
~~~

push 到 <code>main</code> 后由 <code>.github/workflows/release-toolbox.yml</code> 自动完成，无需再同步到独立仓库。
椰果启动器的 <code>release-app.yml</code> 会在构建前自动拉取该 Release 的最新静态包，
本地目录 <code>src-tauri/toolbox-static/</code> 是构建产物，不提交到 Git。

如果要更新启动器内置的兜底产物，不需要手动改本仓库文件：重新打 tag 触发 release-app.yml 即可。

---

## 本地数据

工具箱固定运行在：

~~~text
http://127.0.0.1:47821
~~~

WebView2 数据位于：

~~~text
%LOCALAPPDATA%\com.coconut.launcher\EBWebView\
  Default\Local Storage\
  Default\IndexedDB\http_127.0.0.1_47821.indexeddb.leveldb\
  Default\Service Worker\
~~~

启动器配置 / 日志位于：

~~~text
%APPDATA%\com.coconut.launcher\
  game-data.json           本地游戏数据缓存
  settings.json            启动器自己的开关（language / theme）
  toolbox-static\          工具箱静态产物（自动更新会替换这里）
  icons\                   本地化后的游戏图标（webp）
  service.log              启动器运行日志
  logs\plugins.log         插件日志（每次打开工具箱都会换新的一份）
  logs\plugins-<时间>.log   上一次工具箱会话的日志备份（只留最近 10 份）
~~~

<code>settings.json</code> 内容示例：

~~~json
{
  "language": "zh-Hans",
  "theme": "dark"
}
~~~

- <code>language</code>：启动页语言（<code>zh-Hans</code> / <code>zh-Hant</code> / <code>ja</code> / <code>ko</code> / <code>en</code>，旧的 <code>zh-CN</code> / <code>zh-TW</code> 仍识别）；
- <code>theme</code>：昼夜主题（<code>light</code> / <code>dark</code>），空串表示还没选过；
- 免费模型的启用状态、以及「是否已写过一次」都在插件体系里
  （<code>plugins/state.json</code> 与 <code>plugins/storage/free-models.json</code>）。

右下角「卸载并删除本地数据」会打开分步弹窗，逐步显示并执行：

1. **停止本地服务** —— 断开 WS 接管，停止静态服务与 API 代理；
2. **清除浏览器存储** —— localStorage / IndexedDB / Service Worker；
3. **删除工具箱静态文件** —— <code>toolbox-static</code>；
4. **删除游戏数据缓存** —— <code>game-data.json</code>；
5. **清理旧版免费模型缓存** —— 删除遗留的 <code>free-models.json</code> / <code>opencode-key.json</code>；
6. **删除 WebView2 用户数据** —— <code>%LOCALAPPDATA%</code> 下的缓存 / Cookie /
   Local Storage / IndexedDB / Crashpad；
7. **退出启动器 / 手动卸载** —— 清理完成后不会立刻退出：
   - 便携版：显示剩余时间与「退出启动器」按钮，点按钮立即退出；不理它则静默等待 **5 分钟**后自动退出；
   - MSI 安装版：启动器检测到当前目录有 <code>uninstall.exe</code> 时，按钮改为
     「打开安装目录」，并提示用户手动运行 <code>uninstall.exe</code> 完成系统卸载；
     不会自动退出，旁边仍提供「退出启动器」。
   退出时才挂上脱离父进程的 Powershell 清理任务，等 WebView2 释放
   <code>lockfile</code> 后再重试删除，最多 30 秒。

弹窗底部是红黄绿渐变的进度条，全部完成时显示 100%。

> WebView2 在进程运行期间会锁住 <code>EBWebView</code>，所以真正的彻底删除只能在
> 退出之后完成；任务管理器里若残留 <code>msedgewebview2.exe</code>，清理任务会等到
> 它们退出为止。安装版（MSI）卸载还需要走系统「应用和功能」或手动运行安装目录里的
> <code>uninstall.exe</code>，启动器内按钮只负责清理本地数据并打开该目录。

> 工具键盘数据、工程数据、AI 配置都保存在浏览器 IndexedDB / localStorage 中，卸载不可恢复。

---

## 插件

内置插件和用户插件走同一套 API。内置插件源码用 `include_str!` 编进 exe，启动时**导出到插件目录**，
之后只从插件目录加载：用户改过 / 删过都以目录里的文件为准，只有文件缺失时才重新导出。
插件系统在启动器进程内用 [rquickjs](https://github.com/DelSkayn/rquickjs)（QuickJS）跑 JS，
插件通过 <code>Coconut.runJs</code> / <code>Coconut.callTool</code> 操作工具箱页面。

### 放哪、长什么样

~~~text
%APPDATA%\com.coconut.launcher\plugins\
  eye-care.js          用户插件：拖一个 .js 进来就能用
  state.json           每个插件的 enabled / errors / lastError
  storage\<id>.json    插件私有 KV（Coconut.storage）
~~~

插件类型声明（`coconut-plugin.d.ts` + 生成好的 `tools.d.ts`）和 `generate-tools.mjs` **不在本仓库**，
统一放在插件开发 SDK 里：

- 仓库：[`coconut-app-plugin-sdk`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk)
- 类型与生成脚本：SDK 的 `plugin-api/`
- 开发规则 / API 原文：SDK 的 `AGENTS.md` / `docs/plugin-api.md`

`tools.d.ts` 是**根据工具箱包体生成**的工具表（143 个工具的名字 + 入参 JSON Schema），
`deno check` 时 `Coconut.callTool` 能补全工具名、校验参数。工具箱更新后在 SDK 仓库里重新生成：

~~~text
deno task tools
~~~

> 写插件请直接用 [SDK 仓库](https://github.com/d4rkOfficial/coconut-app-plugin-sdk)：类型声明、esbuild
> 打包、热部署、自查与示例都已配好（`deno task dev <插件id>`）。

一个插件就是一个文件，开头用注释声明元数据：

~~~js
// @name        护眼滤镜
// @version     1.0.0
// @description 给工具箱加一层暖色滤镜，并显示一个小浮层
// @permissions dom, ui
// @mount       overlay

async function onHello() {
  Coconut.ui.injectCss('eye-care', 'html { filter: sepia(0.22) !important; }');
  const id = Coconut.ui.overlay({ html: '<b>滤镜已启用</b>' });
  await Coconut.sleep(3000);
  Coconut.ui.hide(id);
}
~~~

- <code>@mount</code>：<code>overlay</code> = 用启动器提供的浮层容器；
  <code>none</code> = 只自己写 DOM；
- 目录里以 <code>_</code> 开头的文件会被跳过（用来放模板）；
- 文件带 BOM 也没关系（会先剥掉）；拖进目录最多 3 秒自动加载。

### 权限

| 权限 | 提供什么 | 说明 |
| --- | --- | --- |
| <code>dom</code> | <code>Coconut.runJs</code> | 在工具箱页面里执行 JS 并等返回值 |
| <code>toolbox</code> | <code>Coconut.callTool</code> | 调用工具箱任意 WS 工具（<code>manage_ai_profile</code> 等） |
| <code>network</code> | <code>Coconut.fetch</code> | 走启动器 reqwest 发 HTTP，不限域名 |
| <code>storage</code> | <code>Coconut.storage</code> | 插件私有 KV，落盘在 <code>plugins/storage/&lt;id&gt;.json</code> |
| <code>ui</code> | <code>Coconut.ui</code> | 浮层（注册 / 显隐 / 移除）+ 页面 CSS 注入（需要同时有 <code>dom</code>） |
| <code>server</code> | <code>Coconut.http</code> | 开本地 HTTP / WebSocket 服务（事件对象） |
| <code>debug</code> | <code>onEvent</code> 里的原始帧 | 只读订阅 WS 收发帧（调试用） |
| <code>all</code> | 以上全部 | 一次拿到全部权限（内置调试终端用的就是它） |

权限在 Rust 侧强制：没声明的 API 直接抛错，不是靠文档约束。启动页「插件」弹窗里
每个插件都会列出它要的权限。

### 生命周期与 API

| 钩子 | 时机 |
| --- | --- |
| <code>onStart()</code> | 插件线程起来（工具箱页面可能还没打开） |
| <code>onHello(info)</code> | 工具箱页面就绪（<code>info.session</code> / <code>info.tools</code>） |
| <code>onEvent(event)</code> | 结构化事件（<code>resync</code>、<code>debug</code> 下的原始帧） |
| <code>onStop()</code> | 停用 / 重载 / 退出 |

钩子可以写成 <code>async function</code>；<code>await</code> 一个同步 API 也没问题
（宿主调用是同步的，只多走一次微任务）。可用 API：

~~~js
Coconut.plugin            // { id, name, version, mount, permissions }
Coconut.addEventListener('hello', handler) / removeEventListener
Coconut.runJs(code)       // 代码是「函数体」（工具箱自己会包 async IIFE，别再套 IIFE）
Coconut.callTool(name, args)
Coconut.fetch(url, { method, headers, body | json })
Coconut.http.createServer({ host, port })  // 事件对象：request / connection
Coconut.webSocket(url)    // 事件对象：open / message / close
Coconut.storage.get(key, fallback) / .set(key, value) / .delete(key) / .all()
Coconut.ui.overlay({ html, css })  // → 浮层 id（引擎分配 z-index，后注册的在上）
Coconut.ui.visible(id, true|false) / .show(id) / .hide(id) / .remove(id)
Coconut.ui.injectCss(id, css)
Coconut.launcher                  // { lang, toolboxVersion, gameVersion }
Coconut.src.toolbox / .static     // { dir（本地路径）, url（本地服务地址） }
Coconut.sleep(ms)                 // await Coconut.sleep(500)
Coconut.log(...args)      // 写到 logs\plugins.log；console.* 只进内置调试终端
Coconut.setTimeout / Coconut.setInterval / Coconut.clearTimeout / Coconut.clearInterval
~~~

- 单个钩子超过 **10 秒**会被中断（QuickJS interrupt handler）；
- 连续 **3 次**抛错自动停用，列表里标红并显示最后一次错误，用户可手动重新启用；
- 插件线程互不影响：某个插件死循环不会拖住启动器（release 构建已改成
  <code>panic = "unwind"</code>，并把 panic 位置写进
  <code>%APPDATA%\com.coconut.launcher\panic.log</code>）。

### 启动页「插件」弹窗

右下角「插件」按钮打开，右上角 ✕ / `Esc` 关闭：

- 标题栏：插件数 + 启用数（有报错转红），滚动时固定在顶部；右侧是添加插件 / 打开目录 / 重新扫描；
- **添加插件**：展开安装抽屉，三种安装方式：
  - **本地文件**：弹出系统文件管理器选择 `.js`（可多选），选完立即安装并启用；
  - **远程链接**：粘贴指向 `.js` 文件的直链（GitHub Raw / Release 均可），
    启动器 reqwest 下载后写入插件目录；文件名取自链接末段或 `Content-Disposition`；
  - **拖拽**：把 `.js` 文件直接拖进弹窗（WebView 拖放事件）；
  - 安装 = 校验文件名白名单（`<名字>.js`）→ 写入插件目录 → 立即重载，
    权限仍然由 Rust 侧按插件头部声明强制；
- 工具条：按名称 / id / 描述 / 权限搜索，按「全部 / 已启用 / 已停用 / 异常」筛选（带数量），
  一键全部启用 / 停用；「清理死数据」会删除目录里已经不存在的插件留下的
  <code>state.json</code> 条目与 <code>storage/&lt;id&gt;.json</code>；
- 每行：状态点 + 名称 / 版本 / 徽标 + 描述 + 权限标签 + 错误信息（悬停看全），
  右侧是启用开关与重载；
- **启动器里不提供删除**（手动进插件目录删；内置插件也导出成文件，删掉后下次启动会重新导出）；
  日志在 `logs/plugins.log`，弹窗内没有日志入口；`Ctrl+T` 是调试终端，`console.*` 只进终端。
- 插件「免费模型」的开关就是它的启用状态（来自 SDK `examples/free-models`，不再内置）。

### 内置插件：调试终端

```text
builtin/
  debug-terminal.js        可读写调试终端源码（启动时导出到 plugins/）
```

- 权限是 `@permissions all`（全部权限：dom / toolbox / network / storage / ui / server / debug）。
- 首次启动导出到 `plugins/debug-terminal.js`，之后以插件目录文件为准；用户可改 / 可删（删了下次启动会再导出）。
- `Ctrl+T` / `Ctrl+\`` 开关，`Esc` 关闭。
- 输入框支持插件层与 DOM 层 JS，`Tab` 切换层级；括号闭合回车运行，括号未闭合回车换行。
- `console.*` 只进终端，`console.clear()` 清空终端；只有 `Coconut.log` 写 `logs/plugins.log`。
- 终端通过启动器内部 `/debug/console` 轮询 console 环形缓冲，不新增公开插件 API。

> 免费模型已经迁到插件 SDK 的 `examples/free-models`：插件用 `Coconut.http` 自己开
> `/v1/models` 与 `/v1/chat/completions`，启动器不再内置 Rust 免费模型代理。

---

## 游戏数据本地化

「检查游戏数据版本更新」按钮：

1. 请求工坊 <code>/api/game/version/available</code> 的 <code>latest</code>，与本地缓存的版本比较；
2. 发现新版本时按钮变为 <code>更新到 4.0.0+2</code>；
3. 再次点击开始拉取，**优先增量、再做全量**：

   - 先拉「清单类」：<code>version/available</code>、character / weapon / echo / echo-set 列表、
     <code>batch-images?entity=*</code>；
   - 版本与本地一致 → **增量**：只补本地缺失的实体路径
     （<code>/api/game/info/…</code>），已有条目直接沿用；缺口为 0 时一条都不拉；
   - 版本变化或本地无缓存 / 旧版 <code>/api/v1</code> 缓存 → **全量**：重新拉取所有实体条目；
4. 图标本地化：把 <code>batch-images</code> 响应里的远程图片下载下来，解码后**重新编码成
   无损 webp** 落盘，再把 JSON 里的地址改成本机
   <code>http://127.0.0.1:47821/icons/&lt;hash&gt;.webp</code>（已存在则跳过下载）；
5. 写入：

~~~text
%APPDATA%\com.coconut.launcher\game-data.json    API JSON 缓存
%APPDATA%\com.coconut.launcher\icons\*.webp      本地图标
~~~

之后本地 Rust 服务的 <code>/api/game/*</code> 优先返回本地条目，<code>/icons/*</code> 直接读磁盘，
本地没有的 <code>/api/game/*</code> 路径才回源工坊；其它 <code>/api/*</code> 仍回源工具箱官方 API。

> 拉取期间主按钮会变成红色的「停止更新」：点它立刻停止拉取，不会写入半截数据；
> 想进工具箱就先停止，再点「启动工具箱」。

---

## 检查更新

### 工具箱版本

**启动器一启动就会自动检查并更新工具箱**（启动 1.5 秒后后台开始）：

- 有新版本 → 自动下载、替换本地静态产物，启动页进度行照常显示下载进度；
- 已是最新 → 什么都不做，只写一行日志；
- 网络不可用 / 下载失败 → 静默跳过（日志里记一条），启动页仍可手动「检查更新」；
- 替换完成后如果工具箱页面已经打开，会直接 <code>location.reload()</code> 刷新，
  用户不用按 Ctrl+Shift+R；
- 自动更新和手动更新互斥（同一个静态目录不能同时替换两次），重复触发会返回
  「工具箱正在更新中」。

**自动检查 / 更新同样可以停止**：只要后端还在跑（`get_state.activity` 为真），
启动页主按钮就显示红色的「停止更新」，点它把取消令牌 +1；清单读取、静态包下载、
游戏数据拉取都会在下个检查点退出，进度行写「已停止更新」，不会留下半截数据。

手动点「检查工具箱版本更新」时会读取工具箱仓库最新 Release 的 <code>manifest.json</code>：

~~~text
https://github.com/d4rkOfficial/wuwa-afyg-tool/releases/latest/download/manifest.json
~~~

- 本地 commit 与远端 commit 相同：按钮显示「工具箱已是最新版本」3 秒；
- 不同：按钮显示「更新到 &lt;commit&gt;」；
- 再次点击下载同一 Release 的 <code>toolbox.tar.gz</code>，解压替换本地静态产物；
- **检查阶段和下载阶段**的进度行都带「太慢了？切换镜像」链接，点击立刻放弃当前连接、
  改用下一个源（直连 → 镜像 1 → 镜像 2 → 直连），检查时清单同样走镜像前缀；
- 下载只设「30 秒收不到数据就换源」的空闲超时（整体超时会把慢速但活着的下载误杀，
  而不设上限时直连 GitHub 资产经常挂在半路，自动更新就永远完不成）；
- 检查失败 / 下载失败 / GitHub 不可达 / 尚无 Release：按钮显示「检查失败」3 秒。

### 为什么不用 Ctrl+Shift+R

工具箱是 PWA，自带 Workbox Service Worker（<code>sw.js</code>），会预缓存
<code>/</code> 和 <code>_app</code> 资源。静态包更新了，页面还是被 SW 喂旧版本，
所以以前必须硬刷新。启动器现在从两端一起治：

- **缓存头**（47821 静态服务）：<code>_app/immutable/*</code> 和 <code>/icons/*</code>
  文件名带哈希 → <code>public, max-age=31536000, immutable</code>；
  其余（<code>index.html</code> / <code>200.html</code> / <code>manifest.json</code>…）
  一律 <code>no-cache</code>，每次进工具箱都回源校验；
- **<code>sw.js</code> 空壳**：启动器接管工具箱的 <code>/sw.js</code> 与
  <code>/registerSW.js</code>，返回一个不注册 fetch 处理器的空壳 SW：
  activate 时清掉所有 Workbox 预缓存（保留工具箱自己的图片缓存 <code>data-cdn</code>），
  只有真的清到了旧缓存才 <code>client.navigate()</code> 触发一次自动刷新。
  静态文件本来就在本机，SW 在这里只剩「缓存旧版本」这一个作用。

> Release 由 <code>wuwa-afyg-tool</code> 的 <code>release-toolbox.yml</code> 自动创建，不再需要独立的静态产物仓库。仓库 owner/name 变化时修改 <code>src-tauri/src/server.rs</code> 里的 DIST 常量。

### 游戏数据版本

按钮状态：

- 检查中：<code>检查游戏数据版本更新中...</code>
- 失败：<code>检查失败</code>（3 秒后恢复）
- 已最新：<code>游戏数据已是最新版本</code>（3 秒后恢复）
- 可更新：<code>更新到 v3.7</code>
- 更新中：<code>游戏数据更新中...</code>

更新流程会先停止刷新主页状态，避免按钮文字被轮询覆盖。

---

## 目录

~~~text
coconut-app/
  assets/icon.svg
  assets/msi/               安装界面位图（banner/dialog）+ render 源
  ui/                       启动页（i18n.js 跟随系统语言）
  dist/                     便携发布目录
    coconut-app.exe         单文件即可运行（静态产物内嵌）
  src-tauri/
    src/main.rs             Tauri 壳 / 命令 / 生命周期
    src/server.rs           Rust 静态服务 + 本地游戏数据 + WS + 更新 + 插件宿主桥
    src/i18n.rs             启动页文案本地化（5 种语言）
    src/plugin.rs           插件元数据解析 / 状态落盘
    src/plugin_rt.rs        QuickJS 运行时（钩子 / 超时 / 定时器 / 宿主 API）
    src/plugin_host.rs      插件管理器（目录扫描 / 启停 / 日志 / 错误停用）
    src/plugin_server.rs    插件 HTTP / WebSocket 服务与 WebSocket 客户端
    src/console_bus.rs      插件 console.* 的环形缓冲（调试终端轮询）
    builtin/debug-terminal.js  内置调试终端源码（导出到插件目录）
    src/shell_inject.js     沉浸式外壳 + 插件浮层宿主
    build.rs                把 toolbox-static 打成内嵌压缩包
    toolbox-static/         构建时从 wuwa-afyg-tool 最新 Release 拉取（不入 Git）
    tauri.conf.json
    Cargo.toml
  examples/plugins/eye-care.js    插件示例（护眼滤镜）
  package.json
  README.md

wuwa-afyg-tool/
  .github/workflows/release-toolbox.yml
  scripts/write-static-manifest.mjs
  build/                     DEPLOY_TARGET=static 产物
~~~

---

## 依赖

运行：WebView2。

构建 Rust：Rust stable、Visual Studio Build Tools、WebView2 SDK（Tauri 自动处理）。

构建静态工具箱：Node/pnpm（只在发布静态产物时使用，不进入最终启动器）。
