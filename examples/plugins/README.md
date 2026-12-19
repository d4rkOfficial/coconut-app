# examples/plugins · 最小 V2 插件包示例

这里只放**最小、可直接拖进插件目录**的 V2 插件包示例（一个目录 = `manifest.json` + `index.js`）：

- `eye-care/`：注入页面 CSS + 右下角浮层，`Coconut.define({ onReady, onStop })` 注册与收尾。

正式写插件请去插件开发 SDK 仓库：
[`coconut-app-plugin-sdk`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk)

SDK 的 `examples/` 有更完整的真实插件（模块化 + `page/*.dom.js` 页面脚本 + 打包 / 热部署 / 测试）。
V1 的单文件示例归档在 [`examples-legacy/plugins/`](../examples-legacy/plugins/)，不参与当前构建，也不能直接在新启动器里运行。

插件规范（钩子、权限、运行时边界）见 SDK 仓库的
[`AGENTS.md`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk/blob/main/AGENTS.md) 与
[`docs/plugin-api.md`](https://github.com/d4rkOfficial/coconut-app-plugin-sdk/blob/main/docs/plugin-api.md)。
