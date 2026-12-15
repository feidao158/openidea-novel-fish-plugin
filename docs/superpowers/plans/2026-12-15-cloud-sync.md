# 云端对象存储同步实施计划

> **For agentic workers:** 使用 executing-plans 在当前会话顺序执行和验证；本项目没有初始提交，保留当前工作区，不创建提交或派生工作树。

**Goal:** 可选直连阿里云 OSS、腾讯云 COS 和通用 S3，自动同步小说、书架、排版及断点；密钥在本机保存一次即可。

**Architecture:** Rust 负责连接配置、签名、HTTPS 与持久化；每台设备发布独立的版本化状态，正文按哈希分块上传。宿主定时任务与网页协同驱动分步同步并显示状态，每次网络操作有超时，网络失败不影响本地保存。

**Tech Stack:** Rust/WASM、SDK v0.1.60、HMAC/SHA-256/SHA-1、XML 列举对象解析、原生 JS/CSS、MockHost 和 Playwright。

**Spec:** `docs/cloud-sync-feasibility.md`，凭据方案已按用户确认改为本地私有存储明文保存。

## Global Constraints

- API 1.23，保持现有本地数据兼容与整行滚动行为。
- 云同步默认关闭；未配置或网络失败时继续本地阅读。
- 云密钥不回填网页、不输出日志、不包含在云端阅读状态中。
- 网络仅访问用户配置的 HTTPS Endpoint，凭据只签名，不发送 Secret 明文。
- 正文 <= 8 MiB，本地总存储 64 MiB，逐块传输与校验后提交。
- 不提交、发布或连接真实账户；打包并报告真实云端尚未联调。

### Task 1: 对象存储协议与配置

Files: `src/cloud/store.rs`, `src/cloud/mod.rs`, `Cargo.toml`, `plugin.toml`。

- [x] 测试 Endpoint 校验、OSS/COS/S3 签名固定向量、编码、列举分页及鉴权错误脱敏。
- [x] 实现 `Store::get(key)`, `Store::put(key, bytes)`, `Store::list(prefix, continuation)`；每次 HTTPS 操作限时 12 秒。
- [x] 实现配置保存与公开配置输出：`Config` 保留 Secret；`Config::public()` 移除 Secret/Token，只返回是否配置。
- [x] 声明可选 `net:*.aliyuncs.com`, `net:*.myqcloud.com`, `net:ask` 与用途。

### Task 2: 设备状态、合并和持久化同步

Files: `src/cloud/model.rs`, `src/cloud/engine.rs`, `src/state.rs`, `src/lib.rs`, `src/tests.rs`。

- [x] 增加本地变更版本及每字段混合时间版本；旧数据第一次同步生成基线，不改变已有正文。
- [x] 测试设备独立上传、首次合并、回读进度、并发冲突、失败重试、错误数据及本地写入失败。
- [x] 新增 `cloud-status`, `cloud-config`, `cloud-test`, `cloud-start`, `cloud-step`, `cloud-forget` 请求。
- [x] 分步列举与拉取设备状态，上传完整小说块后发布设备状态；下载缺失正文并校验再提交本地书架。
- [x] 同步完成时重读最新本地状态，合并期间阅读操作产生的变更；变更继续留为待同步。

### Task 3: 同步设置和自动调度

Files: `web/cloud.js`, `web/index.html`, `web/styles.css`, `web/bridge.js`, `web/reader.js`, `tests/reader.browser.mjs`。

- [x] 增加同步选项卡、厂商预设、密码输入、已配置提示、自动同步开关、连接测试、立即同步、清除连接与错误状态。
- [x] 本地写入成功触发最多每 15 秒一次自动同步；启动、联网与恢复焦点时尝试同步；失败退避并提供手动重试。
- [x] 同步恢复书架与排版，按用户后续无感要求自动合并、保留有限历史；启动恢复位置，阅读期间不突跳。
- [x] 浏览器预览不持久化云端密钥或伪装真实云连接。
- [x] 浏览器验证配置遮罩、开关、同步状态、错误恢复、新设备恢复及整行渲染回归。

### Task 4: 验证与交付

Files: `README.md`, `docs/cloud-sync-feasibility.md`, `dist/`。

- [x] 说明本地明文凭据、新设备引导、权限、私有 Bucket、前缀、费用和真实云端验证范围。
- [x] `cargo fmt --check`、`cargo test`、`cargo clippy --all-targets -- -D warnings`。
- [x] `npm test`、Node 22 执行 Playwright、检查同步页截图。
- [x] `openidea-plugin build`、`pack`、`check` 并交付本地安装包。


验证完成：24 项 Rust 测试、11 项 JS 核心测试、24 项浏览器检查通过；fmt、clippy、WASM build、pack、安装包 check 通过。真实云账户尚未联调。
