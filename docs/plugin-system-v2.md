# 插件系统 V2 与插件 SDK V2

本文是 coconut-app（启动器）与 coconut-app-plugin-sdk
的共同契约。实现与文档都以本文为准；类型声明、运行时预置脚本、测试桩、示例必须一致。

## 1. 插件包

插件是 `plugins/` 下的一个目录，目录名即插件 id：

```text
plugins/
  my-plugin/
    manifest.json
    index.js
  state.json
  storage/
    my-plugin.json
```

`manifest.json`：

```json
{
    "apiVersion": 2,
    "id": "my-plugin",
    "name": "我的插件",
    "version": "1.0.0",
    "description": "一句话说明",
    "author": "",
    "entry": "index.js",
    "permissions": ["toolbox", "page", "ui"]
}
```

校验规则：

| 字段                     | 规则                                                                    |
| ------------------------ | ----------------------------------------------------------------------- |
| `apiVersion`             | 必填，必须等于 `2`                                                      |
| `id`                     | 可选；出现时必须等于目录名；`[A-Za-z0-9][A-Za-z0-9_-]{0,63}`            |
| `name`                   | 必填，非空                                                              |
| `version`                | 可选，默认 `0.0.0`                                                      |
| `description` / `author` | 可选                                                                    |
| `entry`                  | 可选，默认 `index.js`；必须是包内相对路径，不得跳出包目录，文件必须存在 |
| `permissions`            | 可选数组；只接受下面七个名字，`all` 展开为全部；未知权限直接报错        |

不再读取 `// @name` 头部注释；旧单文件 `.js` 插件不加载。`entry`
必须是启动器可直接执行的单文件脚本：运行时没有 `import` / `export` / `require`，由 SDK 打包。

## 2. 权限

| 权限      | 解锁                                                           |
| --------- | -------------------------------------------------------------- |
| `toolbox` | `Coconut.tools.call`、`Coconut.toolbox.exit`                   |
| `page`    | `Coconut.page.run`、浮层 `script`、浮层显隐 / CSS 注入         |
| `network` | `Coconut.net.fetch`、`Coconut.net.webSocket`                   |
| `storage` | `Coconut.storage`                                              |
| `ui`      | `Coconut.ui`（浮层、CSS 注入、rAF）                            |
| `server`  | `Coconut.http.createServer`                                    |
| `events`  | 原始 WS 帧（`onEvent` 的 `frame` 事件、`Coconut.on('frame')`） |

权限由启动器 Rust 侧强制；没声明的 API 调用直接抛错。

## 3. 生命周期

插件入口通过 `Coconut.define({...})` 注册钩子；不再使用 `globalThis.onStart` 等全局钩子，也不使用
`Coconut.addEventListener`。

```js
Coconut.define({
    onStart() {},
    onReady(info) {},
    onEvent(event) {},
    onBye(info) {},
    onStop() {},
})
```

| 钩子      | 时机                                         | 参数                           |
| --------- | -------------------------------------------- | ------------------------------ |
| `onStart` | 插件线程启动后，工具箱页面可能还没打开       | 无                             |
| `onReady` | 工具箱页面就绪（刷新 / 重连后再次触发）      | `{ session, tools, launcher }` |
| `onEvent` | 启动器发给插件的结构化事件；目前只有 `frame` | `{ type, ... }`                |
| `onBye`   | 工具箱页面会话结束                           | `{ session }`                  |
| `onStop`  | 停用 / 重载 / 退出                           | 无                             |

- 钩子可为 `async`；单个钩子 10 秒上限；连续 3 次抛错自动停用。
- `onReady` 每次页面就绪都会触发，必须可重复执行。
- `Coconut.on(event, handler)` / `Coconut.off(event, handler)` 用于事件订阅，返回取消函数：
  - `frame`：需要 `events`，参数同 `onEvent` 的 frame 事件。
  - `tool:result`：`{ id, tool, args, result, ms }`。
  - `tool:error`：`{ id, tool, args, error, aborted?, ms }`。

## 4. `Coconut` API

| 成员                                                                                               | 说明                                                                       |
| -------------------------------------------------------------------------------------------------- | -------------------------------------------------------------------------- |
| `Coconut.define(definition)`                                                                       | 注册生命周期钩子                                                           |
| `Coconut.on(event, handler)` / `Coconut.off(event, handler)`                                       | 订阅 / 取消事件；`on` 返回取消函数                                         |
| `Coconut.plugin`                                                                                   | 只读 `{ id, name, version, description, author, apiVersion, permissions }` |
| `Coconut.launcher`                                                                                 | `{ lang, toolboxVersion, gameVersion }`                                    |
| `Coconut.src`                                                                                      | `toolbox.{dir,url}`、`static.{dir,url}`                                    |
| `Coconut.tools.call(name, args?, { signal }?)`                                                     | 异步调用工具箱工具，返回 `Promise<data>`；失败 reject                      |
| `Coconut.tools.list()` / `.has(name)`                                                              | 最近一次 `onReady` 上报的工具名                                            |
| `Coconut.tools` 事件                                                                               | 通过 `Coconut.on('tool:result' / 'tool:error')` 订阅                       |
| `Coconut.page.run(fnOrCode, ...args)`                                                              | 在工具箱页面执行自包含同步函数（或函数体字符串），返回真实值；需要 `page`  |
| `Coconut.toolbox.exit()`                                                                           | 回到启动器首页；需要 `toolbox`                                             |
| `Coconut.net.fetch(url, opts?)`                                                                    | `{ status, ok, headers, body, json }`；需要 `network`                      |
| `Coconut.net.webSocket(url)`                                                                       | 事件 Socket：`.on('open'                                                   |
| `Coconut.http.createServer({ host, port })`                                                        | 本地 HTTP / WebSocket 服务；需要 `server`                                  |
| `Coconut.storage.get/set/delete/all`                                                               | 私有 KV；需要 `storage`                                                    |
| `Coconut.ui.overlay/show/hide/visible/remove/injectCss/requestAnimationFrame/cancelAnimationFrame` | 浮层与样式；需要 `ui`（见权限表）                                          |
| `Coconut.log(...)`                                                                                 | 写 `logs/plugins.log`                                                      |
| `console.*`                                                                                        | 只进内置调试终端                                                           |
| `Coconut.sleep(ms)`、`Coconut.setTimeout` / `setInterval` / `clearTimeout` / `clearInterval`       | 定时器；回调不带参数                                                       |

已移除：`Coconut.runJs`、`Coconut.callTool`、`Coconut.toolbox.runJs`、`Coconut.fetch`、`Coconut.webSocket`、`Coconut.addEventListener`、`Coconut.Event`
/ `EventTarget`、全局 `onStart` / `onHello` / `onEvent` / `onBye` / `onStop`。

### 4.1 `Coconut.page.run`

- 传函数：取函数源码送到页面执行，后面的参数 JSON 序列化后传入；函数必须完全自包含（不引用模块作用域
  / `import`）。
- 传字符串：作为函数体，必须自己 `return`。
- 只支持同步函数；传 `async` 函数直接抛 `TypeError`。需要异步请用 `Coconut.tools.call`
  或页面侧自行处理。
- 返回值必须 JSON 可序列化；页面返回什么，插件侧拿到什么。
- 工具箱实现上走新版 `script` 工具（`action: "run"`）的真 window 路径。

### 4.2 `Coconut.net.webSocket(url)`

返回对象：

| 成员                     | 说明                                                |
| ------------------------ | --------------------------------------------------- |
| `.on('open', fn)`        | 连接建立（实现上连接已建立，注册后立即回调一次）    |
| `.on('message', fn)`     | `fn(data: string)`                                  |
| `.on('close', fn)`       | `fn({ code, reason, wasClean })`                    |
| `.send(data)`            | 发送文本                                            |
| `.close(code?, reason?)` | 关闭连接                                            |
| `.readyState`            | 0/1/2/3；常量 `Coconut.net.WebSocket.CONNECTING` 等 |

### 4.3 `Coconut.http.createServer`

`Coconut.http.createServer({ host = '127.0.0.1', port = 0 })` 返回：

| 成员                                       | 说明                                               |
| ------------------------------------------ | -------------------------------------------------- |
| `port`                                     | 实际监听端口                                       |
| `.on('request', (request, response) => …)` | `request = { method, path, query, headers, body }` |
| `.on('connection', (socket) => …)`         | WebSocket 升级连接                                 |
| `.close()`                                 | 关闭服务                                           |

`response`：`.status(code)`、`.header(name, value)`、`.write(chunk)`、`.end(body?)`、`.send(body)`、`.json(value)`，可链式。\
`socket`：`.id`、`.path`、`.on('message', fn)`、`.on('close', fn)`、`.send(data)`、`.close()`。

### 4.4 浮层

`Coconut.ui.overlay({ html, css, script })`：

- `html` / `css` 是数据，启动器净化 HTML（去 script / iframe / on* 属性 / `javascript:` URL）。
- `script`
  可以是函数或字符串；函数会被序列化并在页面里以浮层根节点为参数调用，返回函数作为销毁回调。需要
  `page`。
- 返回浮层 id；层级由引擎分配，后注册的在上。
- `show/hide/visible/remove` 与 `injectCss` 需要同时具备 `ui` 和 `page`。
- `requestAnimationFrame` / `cancelAnimationFrame` 需要 `ui`；页面 `bye` 后回调清空。

## 5. SDK V2

| 项     | 规则                                                                                                    |
| ------ | ------------------------------------------------------------------------------------------------------- |
| 源码   | `dev/<id>/manifest.json` + `index.js` + 可拆分模块；页面脚本 `page/*.dom.js`；JSX `*.jsx`               |
| 产物   | `dist/<id>/manifest.json` + `dist/<id>/index.js`                                                        |
| 打包   | esbuild `bundle + iife + es2020 + platform:neutral`；`minify` 默认开启；不再有头部 banner               |
| 部署   | 复制 `dist/<id>/` 到启动器 `plugins/<id>/`；`--dir` / `COCONUT_PLUGINS_DIR` 覆盖插件目录                |
| 控制台 | 不再有 `// @name` 元数据；manifest 是唯一元数据来源                                                     |
| 类型   | `plugin-api/coconut-plugin.d.ts` 提供 V2 API 类型；`tools.d.ts` 由新版工具箱包体生成                    |
| 测试   | `tests/harness.ts` 提供假宿主（`define`、`on`、`page.run`、`net.fetch`、`ui`、`storage`、`tools.call`） |

官方示例以 V2 为准：至少保留并迁移 `cjk-scramble`、`tool-tester`，新增或迁移 `free-models` 使用新版
`manage_settings` 提供商动作（`ai_profiles` / `ai_profile_add` / `ai_profile_update` /
`ai_profile_switch` / `ai_profile_delete`）。不兼容旧工具的示例移入 `examples-legacy/`，不参与 build
/ check / test。

## 6. 启动器适配新版工具箱

| 旧用法                                           | 新用法                                                           |
| ------------------------------------------------ | ---------------------------------------------------------------- |
| `run_js` 工具注入页面脚本                        | `script` 工具 `{ action: "run", code }`（WS 上下文走真 window）  |
| `set_setting` 透传主题                           | `manage_settings` `{ action: "set", key: "theme_mode", value }`  |
| 页面就绪判断：hello 工具含 `run_js`              | hello 工具含 `script`                                            |
| `get_ai_profiles` / `manage_ai_profile` 等旧工具 | 已移除；插件改用 `manage_settings` 的 `ai_profile_*` 相关 action |
| 旧插件单文件 `.js` + 头部注释                    | 目录包 `manifest.json` + `index.js`                              |
