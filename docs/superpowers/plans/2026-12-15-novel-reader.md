# Novel Fish Implementation Plan

> **For agentic workers:** Execute inline, task by task, in the user-provided workspace. Steps use checkbox syntax for tracking.

**Goal:** 交付能导入 TXT、配置字体、Vim 导航、整行滚动并跨重启续读的 OpenIDEA 侧栏插件。

**Architecture:** 静态 ES module 阅读界面与 Rust Views 消息协议协作。正文仅导入时分块缓存，字符锚点和设置独立持久化。

**Tech Stack:** Rust 2024, openidea-plugin v0.1.60, serde, vanilla JavaScript/CSS, Node 20+, Playwright。

**Spec:** ../specs/2026-12-15-novel-reader-design.md

## Global Constraints

- SDK v0.1.60，API ^1.23，仅 storage 权限。
- 解码正文最多 8 MiB；Unicode 字素不拆分。
- j 下滚、k 上滚、h 上一章、l 下一章。
- 阅读位置使用 UTF-16 字符偏移；上下边界只出现完整行。
- 直接完成已授权首版，保留可审阅工作区修改。

## Task 1: 宿主消息和持久化

Files: plugin.toml, Cargo.toml, src/lib.rs, src/state.rs。

Interfaces: JSON requests {id,op,...}; replies {id,ok,data?,error?}。ready 返回设置、最近书 metadata；import-start/chunk/finish 更新最近书；book-chunk 分块恢复；progress/settings 写入独立键。Rust action 消息供 IDE 命令导航。

- [x] 定义设置、书籍、进度及分块消息的严格类型和长度检查。
- [x] MockHost 验证重新创建 Main 后 ready 仍返回书籍及进度。
- [x] 测试两本书各自断点、错误分块顺序、损坏记录和无效范围。
- [x] 实现 Views 与声明的 IDE 命令，运行 cargo test。

## Task 2: 排版和阅读界面

Files: web/core.js, web/bridge.js, web/reader.js, web/index.html, web/styles.css, tests/core.test.mjs。

Interfaces: parseChapters(text) -> chapters，layoutText(text,width,measure,options) -> Promise<lines>，lineAtOffset(lines,offset) -> index；Bridge.request(op,data) -> Promise<response>，Bridge.onAction(callback)。

- [x] Node assert 验证章节起点、空行、Unicode 字素和整段折行不丢字。
- [x] 实现编码识别、稳定书籍指纹和带取消的分批排版。
- [x] 实现阅读区、字体设置、可搜索目录、完整行滚动条和 Vim 操作。
- [x] 通过宿主确认显示保存状态，初始化恢复最近书，运行 npm test。

## Task 3: 浏览器与可安装产物

Files: package.json, tools/serve.mjs, tests/reader.browser.mjs, README.md。

- [x] Chromium 导入 TXT，验证 j/k/h/l、滚轮、翻页和输入不触发导航。
- [x] 字体/尺寸变化后检查每行矩形完整位于阅读窗内。
- [x] 重载和重新选择文件验证进度及字体恢复。
- [x] cargo fmt --check、cargo test、cargo clippy -- -D warnings、openidea-plugin build/check。
- [x] 中文 README 说明安装、快捷键、编码和断点行为。
