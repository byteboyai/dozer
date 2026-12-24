# Git 提交详情网页化实现计划(Todo #306)

依据:`docs/superpowers/specs/2026-12-23-git-commit-detail-web-design.md`。
前置已完成:`bytegit` v0.10.0 已推送。在当前工作区实现,不提交。

每步做完跑对应测试再进下一步。

1. **升级依赖**:根 `Cargo.toml` 的 `bytegit` 钉到 `v0.10.0`。验证:`cargo test --workspace`。
2. **数据与协议**(`extensions/git_log/detail.rs`,新):`commit_detail` 改用 `commit_summary` +
   `refs_containing` + `commit_diff`;定义序列化给页面的载荷与页面事件解析(只接受当前提交号、
   清单内的路径)。测试:改名、合并提交、超限、事件校验。
3. **网页**(`web/git-commit-content`):页面结构、并排/内嵌、文件清单定位、展开与继续加载、
   全文只读视图、多语言。测试:并排配对、头像哈希、文本转义;`tsc`、`npm test`、`npm run build`。
4. **宿主接入**:`assets.rs` 路由与产物齐全/CSP 测试、Surface、IPC 分发、整列几何、
   打包脚本拷贝。测试:几何、路由、陈旧事件丢弃。
5. **删旧实现**:原生文件列表、筛选页签、CodeMirror diff、上下分割线;`selection` 改取点击的卡片。
6. **总验证**:工作区测试、`cef-browser` 测试与两套 clippy、fmt、i18n、日志门禁;
   无头浏览器跑页面(含恶意文件名/内容、超大提交)。

留给实机验收:浮层(分支下拉、右键菜单)不被网页盖住、指针与文字选择、分栏拖动、大提交流畅度。
