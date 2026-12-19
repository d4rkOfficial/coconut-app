# builtin/ · 内置插件源码

启动器自带的插件包。Rust 用 `include_str!` 把每个目录的 `manifest.json` 与 `index.js` 编进 exe，首次运行导出到 `%APPDATA%\com.coconut.launcher\plugins\<id>/`；之后只从插件目录加载，用户改过 / 删过都以目录文件为准，文件缺失时才重新导出。

写普通插件请去 [`coconut-app-plugin-sdk`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk)：那里有 manifest、类型声明、热部署、自查、测试与示例。

## 当前内置插件

```text
builtin/
  debug-terminal/
    manifest.json    插件清单（apiVersion=2，permissions=["all"]）
    index.js         可读写调试终端（插件层 / 页面层 REPL、console 输出）
  build.mjs          把内置包打包到 builtin/out/（验证用，运行时直接 include_str! 源码）
```

## 硬规则

1. 一个插件一个目录：`manifest.json` + 入口 `index.js`，UTF-8 无 BOM。
2. 入口最终必须是单文件、无 `import` / `require`；生命周期用 `Coconut.define({...})` 注册。
3. 注入页面的代码写成完全自包含的函数（只靠参数和页面全局），用 `Coconut.page.run(fn, ...args)` 调用。
4. 修改内置源码不会覆盖用户已经改过的同名插件文件。

## 调试终端

- `console.*` 只进终端；`Coconut.log` 才写 `logs/plugins.log`。
- `console.clear()` 清空终端。
- 终端从 `http://127.0.0.1:47821/debug/console` 轮询 console 环形缓冲，这是启动器内部通道，不是公开插件 API。
- 输入框回车：括号闭合则运行，未闭合则换行；`Tab` 在插件层 / 页面层之间切换。
- `Ctrl+T` / `` Ctrl+` `` 开关终端，`Esc` 关闭。
