# CEF P5：随包 Release、升级回滚与资源基线 Implementation Plan

> **状态：已被 [`2026-12-08-cef-remaining.md`](2026-12-08-cef-remaining.md) 取代，保留作历史记录。** 本文件里的复选框没有随进度勾选，**不代表进度**；现行状态和证据看 `remaining.md` 与验收记录。

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 让 CEF 随包 Release 可验证地「离线可启动、可重定位、资源齐全、升级不丢登录」，并产出 A10 所需的资源对照数据（T0 基线）与 CEF 更新流程；Developer ID 公证按 A18 裁决保持「永久阻塞，只交付 ad-hoc 候选」。

**Architecture:** 现有构建入口是 `scripts/build-macos-app.sh`（`DOZER_CEF=1` 装配 Framework 与五类 helper，`DOZER_SKIP_BUMP=1` 不 bump 版本，`CEF_DIR` 指 SDK）与 `scripts/cef/{fetch-cef.sh,runtime-manifest.json}`。本计划不改装配语义，增加**可重跑的校验脚本**把「应该成立的事」变成断言（manifest 失败路径、bundle 内容、重定位启动、资源采集），再补一个 profile 格式版本标记以支持升级/回滚判定。

**Tech Stack:** bash、Python 3（仅脚本，不进产品依赖）、`codesign`/`otool`/`plutil`、Rust（仅 profile 版本标记）。

**Spec:** `docs/superpowers/specs/2026-11-16-dozer-cef-browser-use-design.md`（§6 profile、§11 macOS 分发与维护、A08/A09/A10）；总览计划 T0/T9。

## Global Constraints

- **不公证、不分发、不申请 Developer ID**（A18 裁决）：产物是 ad-hoc 候选包，`CODESIGN_IDENTITY` 缺省 `-`，`--timestamp=none`。「正式签名状态准确」= 报告里如实写 ad-hoc 与不可公证原因。
- 运行时不得依赖 SDK 缓存、外部 Chrome、Node、Python；最终包不含 SDK headers、debug symbols、示例程序。
- 构建验证一律 `DOZER_SKIP_BUMP=1`；**不自动 bump 版本、不发布 tag、不替换 `/Applications`**。
- 旧版本包必须在**独立 `CARGO_TARGET_DIR`** 构建并做产物特征校验（2026-12-04 教训：共用 target 目录产出过 Info.plist 与代码不一致的混合包，靠 `strings` 才发现）。
- 对比测量必须同机、同构建配置、同口径；用 worktree 取其他 commit，不用 `git stash`，不动用户工作区。
- 日志/资源数据不得包含用户真实 profile 或凭据；测量使用 `DOZER_STATE_DIR` 隔离与临时 `HOME`。

## Review Focus

- 安装路径含空格与中文（如 `/tmp/Dozer 测试/Dozer AI Coder.app`）：helper 分流与 Framework 定位必须成功。
- 缓存损坏/半下载的 CEF 归档：必须校验失败并重下，不能拿半个包装配。
- 新包读到旧 profile：必须识别格式并保留；新包写过的 profile 被旧包打开：必须拒绝写入而不是静默降级/损坏。
- 退出后残留 helper 进程：任何一轮测量后都不应有。
- 把 SDK 绝对路径写进 bundle（`otool -L`/`strings`）：必须被校验脚本抓到。

---

## 文件结构

| 文件 | 责任 |
|---|---|
| `scripts/tests/test_cef_fetch.py`（新） | `fetch-cef.sh` 失败路径测试（用本地假归档，不联网） |
| `scripts/cef/verify-bundle.sh`（新） | bundle 内容/路径/签名断言 |
| `scripts/cef/run-relocation-check.sh`（新） | 搬到含空格/中文路径后启动、MCP、退出 |
| `scripts/cef/measure-resources.py`（新） | A10 数据采集 |
| `crates/dozer-app/src/browser_native/`（profile 标记） | profile 格式版本文件的读写与判定 |
| `docs/cef-update-process.md`（新） | CEF 升级流程 |
| `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md`（新） | T9/T10 汇总（总览计划已规划此文件名） |

---

### Task 1: manifest/下载失败路径可测

**Files:**
- Create: `scripts/tests/test_cef_fetch.py`
- Modify（仅在测试暴露缺陷时）: `scripts/cef/fetch-cef.sh`

**Interfaces:**
- 现状（已核实）：`fetch-cef.sh` 读 `runtime-manifest.json`，sha256 不符会把缓存挪开重下并对新下载再校验（`error: sha256 mismatch`），并写 `archive.json` 供 `cef-dll-sys`。
- Produces: 测试通过环境变量注入的本地 `file://` 假 manifest/假归档运行脚本（脚本若不支持覆盖 URL/缓存目录，则先加 `CEF_MANIFEST`、`CEF_CACHE_DIR`、`CEF_BASE_URL` 三个可选覆盖，缺省行为不变）。

- [ ] **Step 1: 写失败测试**（`unittest`，仿 `scripts/tests/test_host_deps.py`）：`test_sha256_mismatch_fails_nonzero`、`test_corrupt_cache_is_moved_aside_and_redownloaded`、`test_truncated_download_is_rejected`、`test_wrong_arch_manifest_is_rejected`、`test_api_hash_mismatch_is_reported`（若脚本当前不校验 api_hash，则此项先作为期望失败并在 Step 3 实现校验：比对 manifest 的 `api_hash_macosarm64` 与解压后 `include/cef_api_hash.h`）。
- [ ] **Step 2: 运行确认失败** `python3 -m unittest scripts/tests/test_cef_fetch.py -v`，预期 FAIL（覆盖变量不存在或校验缺失）。
- [ ] **Step 3: 最小实现**：补覆盖变量与缺失的校验；所有失败给出可读的单行错误并非 0 退出。
- [ ] **Step 4: 运行确认通过**，同命令 PASS；再跑 `bash -n scripts/cef/fetch-cef.sh`。
- [ ] **Step 5: 提交** `test(cef): cover fetch-cef failure paths`。

---

### Task 2: bundle 内容与签名断言 `verify-bundle.sh`

**Files:**
- Create: `scripts/cef/verify-bundle.sh`
- Test: 对一个真实 dev bundle 运行；加一个注入缺陷的负例（复制 bundle 后塞入假 `include/` 目录）确认脚本能抓到

**Interfaces:**
- Produces: `scripts/cef/verify-bundle.sh <path/to/Dozer AI Coder.app>`，输出每项 `ok:`/`FAIL:`，任一 FAIL 退出非 0。断言：
  1. `Contents/Frameworks/Chromium Embedded Framework.framework` 存在；五类 helper（Generic/Alerts/GPU/Plugin/Renderer）存在且各自 `codesign --verify --strict` 通过、entitlements 与角色相符（GPU/Renderer/Plugin 用 `cef-helper-jit.entitlements`，其余用 `cef-helper.entitlements`，以 `build-macos-app.sh` 的实际规则为准）。
  2. 不含：`include/`（SDK headers）、`*.dSYM`、`*.debug`、`cefsimple*`/`cefclient*` 示例、重复的 Framework 副本。
  3. 不含开发机绝对路径：对 `dozer`、`dozer-cef-helper`、`Info.plist` 与 helper plist 做 `strings | grep -E '/Users/|/private/tmp/|cef_macos_aarch64'`，不允许命中（允许列表需显式写在脚本里并注明理由）。
  4. 保留原有资源：`tabular-host`、`plantuml-viewer`、`dozerd`、`dozer-hook`、`dozer-mcp` 及 wry 内容路径所需资源仍在。
  5. 许可：包内含 CEF/Chromium 第三方许可文件（若缺，登记为失败并补装配，见 Step 4）。
  6. 如实输出签名状态：`codesign -dv` 的 `Signature=adhoc`、`TeamIdentifier=not set` 逐字写入报告，**不判失败**，但脚本末尾打印「NOT NOTARIZABLE: ad-hoc, no timestamp」。
- [ ] **Step 1: 写脚本骨架与负例**：先写断言 2 与 3，对「注入了 `include/` 与含 `/Users/` 字符串的 bundle」运行，预期 FAIL 被抓到；对干净 bundle 预期通过。
- [ ] **Step 2: 补齐断言 1、4、5、6**。
- [ ] **Step 3: 在真实 bundle 上跑**：`DOZER_SKIP_BUMP=1 DOZER_CEF=1 scripts/build-macos-app.sh release` 后运行；每个 FAIL 判定是脚本误报还是真缺陷。
- [ ] **Step 4: 修真实缺陷**（如缺许可文件则在 `build-macos-app.sh` 的 CEF 装配段补拷贝；不得删除看似「旧 WebKit」的资源）。
- [ ] **Step 5: 提交** `test(cef): add bundle content and signing verification`。

---

### Task 3: 重定位与离线启动验证（A08）

**Files:** Create `scripts/cef/run-relocation-check.sh`；记录进 release-validation 报告。

**Interfaces:**
- Produces: `run-relocation-check.sh <App.app>`：①复制到 `/private/tmp/dozer 重定位测试/Dozer AI Coder.app`；②隐藏 SDK 缓存（`CEF_PATH`/`CEF_DIR` 置空，并确认 `~/.cache` 下 CEF 目录在本次进程不可见）；③以隔离 `DOZER_STATE_DIR` 与临时 `HOME` 启动；④用 loopback fixture 服务验证首页导航成功；⑤`dozer-mcp` 做一次 `browser_v2_targets`；⑥正常退出后调用 `scripts/cef/check-exit-residue.sh`（P1 Task 2 产出；若 P1 未先落地，则本脚本内联同样的 `pgrep` 检查）。
- 「离线」做法：优先 `sandbox-exec` 用 `(deny network-outbound (remote ip))` 并放行 loopback 启动；若 CEF 自身沙箱与 `sandbox-exec` 冲突导致无法启动，**记录该冲突**并降级为：启动期间用 `nettop -P -L 1 -p <pid>`/`lsof -i` 采样，断言无非 loopback 连接；报告中写清用的是哪一种，不把降级说成强隔离。

- [ ] **Step 1: 写脚本**，先只做①③④⑥，在已有 dev bundle 上跑通。
- [ ] **Step 2: 加②与⑤**，并故意破坏一次（移除 Framework）确认得到**可读的缺资源故障**（面板显示不可用状态，而不是崩溃/白屏；该 UI 来自 P1 Task 3，若未落地则记为依赖项，仅断言进程不崩溃且日志有明确错误）。
- [ ] **Step 3: 离线验证**，按上面的优先/降级策略执行并记录。
- [ ] **Step 4: 把结果写入 release-validation 报告**（环境、命令、通过/失败、日期、commit）。
- [ ] **Step 5: 提交** `test(cef): add relocation and offline launch check`。

---

### Task 4: profile 格式版本标记与升级/回滚（A09）

**背景（已核实）：** 当前代码里没有 profile schema/format 版本标记（`browser_native` 中无相关常量）。总览 T9 要求「CEF 升级不清 profile、回滚只恢复兼容快照、不强开旧 CEF 去写新 profile」，没有标记就无法判定。

**Files:**
- Modify: `crates/dozer-app/src/browser_native/cef.rs`（或其 profile 路径模块，Step 1 定位）
- Test: 同文件 `#[cfg(test)]`

**Interfaces:**
- Produces: profile 根下 `profiles/.dozer-profile.json`：`{ "format": 1, "cef_version": "156.0.30", "written_by": "<dozer 版本>" }`。
  - `fn check_profile_root(root: &Path, running_cef: &str) -> ProfileCheck`，`enum ProfileCheck { Fresh, Compatible, UpgradedFrom(String), IncompatibleNewer { found_format: u32 } }`。
  - 行为：`Fresh` 写标记；`Compatible`/`UpgradedFrom` 更新 `cef_version` 与 `written_by` 并**先备份**旧标记到 `.dozer-profile.json.bak`；`IncompatibleNewer`（`format` 大于本程序支持）**拒绝写入**，面板显示不可用状态与原因（复用 P1 Task 3 的不可用状态；未落地时只报错日志 + 返回 `ProviderUnavailable`）。

- [ ] **Step 1: 定位 profile 根的创建点**（`profiles/project-<key>` 的上层），确认标记文件放在 `profiles/` 直接子级且**不会被 CEF 当作 profile 目录**（CLAUDE/总览已记录：scope 根必须是 `profiles/` 的直接子目录，多余的一层嵌套会被 CEF 拒绝并退回 off-the-record——本标记是文件不是目录，仍需用真机确认不触发该问题）。
- [ ] **Step 2: 写失败单测**：`fresh_root_writes_marker`、`same_version_is_compatible`、`older_cef_version_is_upgraded_and_backed_up`、`newer_format_is_refused_and_not_written`、`corrupt_marker_is_treated_as_incompatible_not_overwritten`；跑 `cargo test -p dozer-app --features cef-browser profile_` 预期 FAIL。
- [ ] **Step 3: 实现并让单测通过**。
- [ ] **Step 4: 真机验证**：用 B12 脚本跑一轮确认 profile 仍被正确使用（标记文件不使 CEF 退回 off-the-record：断言 `profiles/project-p1/Cookies` 仍生成、日志无 `Cannot create profile at path`）。
- [ ] **Step 5: 旧包→新包登录验证**：在**独立 target 目录**构建旧包（取总览计划记录的 0.5.374 对应 commit `1e016580`，用 `git worktree add` 取出，构建后 `strings` 校验含旧版本特征且 `Info.plist` 与代码一致），用 `--use-mock-keychain` 登录保护页 fixture→退出→换新包启动→仍登录；再反向（新→旧）断言旧包因没有标记逻辑无法被保护——**记录为已知限制**：回滚只能靠恢复备份快照，不能靠旧包识别；因此在文档里写明回滚流程为「恢复升级前 profile 备份」。
- [ ] **Step 6: 提交** `feat(browser): profile format marker for upgrade and rollback`。

---

### Task 5: 资源基线与对照（T0/A10）

**Files:**
- Create: `scripts/cef/measure-resources.py`
- Modify: `docs/superpowers/reviews/2026-11-16-dozer-cef-baseline.md`（补采集结果）、release-validation 报告

**Interfaces:**
- Produces: `measure-resources.py --app <App.app> --label <cef|webkit> --out <json>`，在隔离状态根与临时 HOME 下采集并输出 JSON：`bundle_bytes`、`zip_bytes`（`ditto -c -k`）、`cef_bytes`（Framework 目录占比）、`cold_start_ms`（进程启动到首页首个页面 `Navigation` 完成，用 MCP `browser_v2_observe` 轮询判定）、`warm_start_ms`（立即第二次）、`rss_mb`/`cpu_idle_pct`（1 tab 与 5 tab 稳定 30s 后，对 GUI 主进程及全部 helper 求和，`ps -o rss,%cpu`）、`process_count`、`exit_ms`、`residue`（退出后 `check-exit-residue` 结果）、`profile_bytes_initial`/`profile_bytes_after_login`。5 个 tab 用 loopback fixture 的不同页面，避免真实站点波动。
- Consumes: 两份同机、同配置 bundle：`cef`＝当前 HEAD `DOZER_CEF=1`；`webkit`＝**同一 HEAD、不设 `DOZER_CEF`** 的构建（同代码、浏览器走 WebKit 路径，保证只变一个变量）。两者都用 `DOZER_SKIP_BUMP=1 release`，**各用独立 `CARGO_TARGET_DIR`**。

- [ ] **Step 1: 写脚本的离线自检** `--self-check`：对一个假进程树（`sleep` 子进程）验证 RSS/CPU 求和与 residue 判定逻辑；运行预期先 FAIL 再 PASS。
- [ ] **Step 2: 构建两份 bundle** 并记录各自 commit、`git_dirty`、产物路径、构建耗时（这同时给出「打包耗时」数据）。
- [ ] **Step 3: 各跑 3 次**，取中位数，原始 JSON 保留在证据目录（不提交大文件；汇总表进文档）。
- [ ] **Step 4: 写对照表**（CEF vs WebKit）：压缩体积、安装体积、CEF 占比与增量、首启/暖启、1/5 tab 内存、空闲 CPU、进程数、退出耗时与残留、profile 大小；明确回答规格里「约 300 MB」量级与实际差别。**若某项资源明显失控（如空闲 CPU 持续 >5% 或退出有残留），先开缺陷再标记，不在报告里粉饰。**
- [ ] **Step 5: 提交** `docs(cef): record the CEF vs WebKit resource comparison`。

---

### Task 6: CEF 更新流程与出口报告

**Files:**
- Create: `docs/cef-update-process.md`
- Modify: `docs/superpowers/reviews/2026-11-16-dozer-cef-release-validation.md`（新建并汇总）、`docs/superpowers/plans/2026-11-16-dozer-cef-browser-use.md` 顶部状态

**Interfaces:** `cef-update-process.md` 必含：①评估新 stable/security 版本（来源、版本选择规则）；②更新 `scripts/cef/runtime-manifest.json`（版本、sha256/sha1、api_hash、`binding` 的 cef-rs 版本）与重新 `fetch-cef.sh`；③ABI/bridge 检查（cef-rs 与 `cef-dll-sys` 版本是否匹配）；④必跑回归清单（`run-blocker-acceptance.py`、B07–B12 脚本、P2 的 locators 脚本、本计划的 verify/relocation/profile 检查）；⑤OOPIF 状态复核（接 P2 Task 5）；⑥许可与第三方声明同步；⑦升级前 profile 备份与回滚步骤（与 Task 4 一致）；⑧每次升级必须新建 release-validation 小节。

- [ ] **Step 1: 写文档**，每条给出具体命令或脚本路径；不引用不存在的脚本。
- [ ] **Step 2: 汇总报告**：Task 1–5 的证据（通过数/命令/日期/commit/`git_dirty`）；**签名状态节**逐字写入 `codesign -dv` 输出与「ad-hoc，不可公证，A18 裁决」；列出所有未测项。
- [ ] **Step 3: 门禁**：`cargo fmt --check`、`cargo test -p dozer-app --features cef-browser`、`bash scripts/check-log-scope.sh`、`bash scripts/check-host-deps.sh`、`python3 -m unittest scripts/tests/test_cef_fetch.py` 全绿。
- [ ] **Step 4: 回填总览计划**：T9 中除「Developer ID/公证」外的子项在有证据后逐项勾选；G4 仅在「离线启动 + 不依赖 SDK/Chrome/Node/Python + 签名状态准确」三项都有证据时勾，公证项保持注明「永久阻塞」。
- [ ] **Step 5: 提交** `docs(cef): record the release validation and update process`。

**出口条件：** G4 通过（按 A18 口径）；A08 有证据；A10 的对照表完成；A09 的升级/回滚流程有实测与明确的已知限制。
