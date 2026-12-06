# CEF 更新流程

适用：把随包 CEF 从当前钉死的版本（见 `scripts/cef/runtime-manifest.json`，现为 156.0.30 / Chromium 156.0.8078.96）升级到新版本，或为安全修复做补丁升级。规格依据：`docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md` §11 与 A08/A09/A10。

**不在本流程内：** Developer ID 签名与公证。A18 裁决其永久阻塞，升级产物仍是 ad-hoc 候选包，不分发；`verify-bundle.sh` 会如实打印 `NOT NOTARIZABLE`。

下面每一步都给出命令。所有会启动真实 CEF GUI 的脚本（`run-relocation-check.sh`、`measure-resources.py`、`run-*-acceptance.py`）全机同一时间只允许一个：先 `mkdir /private/tmp/dozer-cef-gui.lock`（失败则等待），结束后（含失败）`rmdir`。它们都用隔离的 `DOZER_STATE_DIR` 与临时 `HOME`，不会碰真实 profile。

## 1. 评估新版本

- 来源：`https://cef-builds.spotifycdn.com/index.json`（`macosarm64` 的 `minimal` 分发）。**注意归档格式**：不同版本可能是 `.tar.bz2` 或 `.tar.xz`（156.0.34 是 `.tar.xz`），而 `fetch-cef.sh` 目前只处理 `.tar.bz2`（`tar -xjf`）；遇到 xz 先改脚本并补 `test_cef_fetch.py` 用例。
- **先查绑定**：crates.io 上的 `cef` 版本串形如 `<cef-rs>+<CEF 版本>`，不是每个 CEF 补丁版都有对应绑定（2026-12-06 时 156 线最新只到 `156.7.0+156.0.31`，158 线只有 `158.0.0+158.0.6`）。没有绑定就需要先在 bytehost 侧处理，见 §3。
- 选择规则：只取 `stable` 通道；优先跟随与当前 Chromium 同主线的安全补丁版本，跨主版本（如 156 → 15x）当作迁移而不是补丁，需要重新过一遍下面 §4 的全部回归。
- 记录：新版 `cef_version`、`chromium_version`、`api_version`（`include/cef_api_versions.h` 的 `CEF_API_VERSION_<n>`）、macOS 的 `api_hash`、归档的 `size`/`sha1`/`sha256`、发布说明里与 frame/OOPIF、cookie 加密、sandbox 相关的条目。

## 2. 更新 manifest 并取回 SDK

1. 编辑 `scripts/cef/runtime-manifest.json`：`cef_version`、`cache_version`、`cef_version_parts`、`chromium_version`、`api_version`、`api_hash_macosarm64`、`archives.macosarm64_minimal` 的 `name`/`url`/`size`/`sha1`/`sha256`，以及 `binding`（见 §3）。`sha256` 自己对下载的归档算一遍，不要抄第三方页面。
2. `scripts/cef/fetch-cef.sh` 下载、校验并展开到 `~/Library/Caches/dozer/cef-sdk/<cache_version>/cef_macos_aarch64`。它会：sha256/size 不符就拒绝（半个包或损坏缓存会被挪开重下，不会拿来装配）；manifest 平台不是 `macosarm64` 就拒绝；展开后比对 `include/cef_api_versions.h` 里 macOS 的 `CEF_API_HASH_<api_version>` 与 manifest，不符就报 `api hash mismatch`。
3. 跑 `python3 -m unittest scripts/tests/test_cef_fetch.py -v`，确认这些失败路径仍被覆盖。
4. `scripts/build-macos-app.sh` 的 `CEF_DIR` 回退写死了 `156.0.30`（`${CEF_PATH}/156.0.30/cef_macos_aarch64`）；升级时同步改这一处，或构建时显式传 `CEF_DIR`。

## 3. ABI / 绑定检查

- 绑定是 `cef` 与 `cef-dll-sys` 两个 crate（cef-rs），版本号形如 `<cef-rs>+<CEF 版本>`，必须与 manifest 的 `binding.version`/`binding.sys_version` 以及新 SDK 的 `<cache_version>` 一致。它们由 bytehost 仓库的 `bytehost-browser-cef` 引入，dozer 只在根 `Cargo.toml` 钉 bytehost 的 tag：先在 bytehost 仓库升级并发版，再改 dozer 的 tag 与 `Cargo.lock`。
- 本地补丁在 `scripts/cef/patches/`（对 bytehost 的 `.patch`）；升级后确认它们是否已被上游吸收或需要重打，不要悄悄丢弃。
- 确认 `cef-dll-sys` 接受 SDK：`<CEF_DIR>/archive.json` 存在且名字与 manifest 一致（`fetch-cef.sh` 会写）。
- 构建：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 CEF_DIR=<上面的目录> CARGO_TARGET_DIR=<独立目录> scripts/build-macos-app.sh release`。必须用独立 `CARGO_TARGET_DIR`：共用 target 目录产出过 Info.plist 与代码不一致的混合包（2026-12-04）。构建后用 `strings`/`verify-bundle.sh` 确认产物确实是这次的版本。

## 4. 必跑回归

对 §3 产出的包依次运行（都是仓库里已有的脚本）：

| 检查 | 命令 | 说明 |
|---|---|---|
| 包内容与签名 | `scripts/cef/verify-bundle.sh "<App.app>"` | Framework/五类 helper、entitlements、无 SDK headers/符号/示例、无开发机路径、资源齐全、许可文件、签名状态。先用 `--self-test` 确认脚本本身仍能抓到注入的缺陷 |
| 重定位与离线启动 | `scripts/cef/run-relocation-check.sh "<App.app>"`，再跑 `--break-framework` | 含空格与中文的路径、隐藏 SDK 缓存、离线、MCP、退出无残留；缺 Framework 的行为 |
| 资源对照 | `python3 scripts/cef/measure-resources.py --app "<App.app>" --label cef --out run.json`（3 次后 `--aggregate`） | 与 WebKit 对照包同机同口径，见 release-validation 报告 |
| blocker 验收 | `python3 scripts/cef/run-blocker-acceptance.py` | 需要在普通桌面终端运行 |
| B09 下载取消 | `python3 scripts/cef/run-b09-download-cancel-acceptance.py` | |
| B12 park / scope | `python3 scripts/cef/run-b12-park-scope-acceptance.py` | 脚本默认给 GUI 传 `--use-mock-keychain`（`DOZER_B12_APP_ARGS` 可覆盖）；真实 Keychain 复测需人工放行 |
| locators / v2 | `python3 scripts/cef/run-v2-locators-acceptance.py` | |
| fetch 失败路径 | `python3 -m unittest scripts/tests/test_cef_fetch.py -v` | |
| 仓库门禁 | `cargo fmt --check`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-log-scope.sh`、`bash scripts/check-host-deps.sh` | |

B07、B08、B10、B11 目前没有独立的自动化脚本，其证据在 `docs/superpowers/reviews/2026-11-16-dozer-cef-browser-use-acceptance.md`；升级后需按该矩阵对应行人工或用 MCP 复测，不能引用旧结论。

## 5. OOPIF 状态复核

OOPIF（跨源 iframe 的 DOM/AX/输入）是 CEF flat session auto-attach 的平台限制。每次升级都要：读新版发布说明/issue 是否提到相关修复；若有可能的修复，按 P2 Task 5 的口径在验收文档 B03 一节追加「日期 + CEF 版本 + 仍被阻塞 / 已解除」。没有证据不得改写为已解除。

## 6. 许可与第三方声明

- `scripts/build-macos-app.sh` 把 SDK 的 `CREDITS.html` 装进 `Contents/Resources/CEF-CREDITS.html`；升级后确认新版本的该文件非空且含 Chromium 条目（`verify-bundle.sh` 检查）。
- 若新版本新增了需要单独署名的第三方组件，更新对外的许可说明后再发布。

## 7. 升级前备份与回滚

profile 位于应用数据根下的 `browser/cef/profiles/`（项目 scope 在其直接子目录）。**回滚靠备份，不靠旧包识别新 profile**：标记落地前发布的旧包没有 profile 格式标记逻辑，无法拒绝被新包写过的 profile。

- 升级前：先完整退出 Dozer（等 CEF 刷盘），复制整个 `browser/cef/` 到带日期的备份目录（`ditto`，保留属性）。
- 升级后发现问题：退出新版，把 `browser/cef/` 换回备份，再安装旧包。
- 不要让旧 CEF 去打开被新 CEF 写过的 profile：Chromium 的 profile 格式只保证向前升级，反向可能损坏 Cookie/IndexedDB。
- profile 格式版本标记已落地（`profiles/.dozer-profile.json`：`format`、`cef_version`、`written_by`；新格式会被旧版本拒绝），验证见 release-validation 报告 D3 一节（`run-profile-upgrade-acceptance.py` 17/17）。旧版本（无标记逻辑）不受保护，回滚仍只靠备份。

## 8. 记录

每次升级都在 `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md` 新增一个以日期和 CEF 版本命名的小节：manifest 差异、各回归的命令/结果/commit/`git_dirty`、资源对照表的变化、OOPIF 状态、与上一版相比的已知变化。没有这一小节的升级视为未完成。
