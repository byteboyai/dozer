# CEF 收口全量门禁记录（P6 任务 1）

- 日期：2026-12-06
- `git_commit`：`5b50f59af534ad799798a0c2ef1e87427e3d4bbf`（main）
- `git_dirty`：false（跑门禁前 `git status` 为空）
- 方式：在当前 checkout 里用独立 `CARGO_TARGET_DIR`（不是仓库的 `target/`）顺序运行。

## 门禁结果

| 门禁 | 命令 | 结果 | 通过/失败 | 归类 |
|---|---|---|---|---|
| fmt | `cargo fmt --check` | 通过 | - | - |
| clippy | `cargo clippy --all-targets` | 通过（退出 0，141 条告警，全是 warning） | - | 见下「clippy 告警」 |
| clippy（cef-browser） | `cargo clippy --all-targets -p dozer-app --features cef-browser` | 通过（退出 0，122 条告警） | - | 见下「clippy 告警」 |
| 核心 crate 测试 | `cargo test -p dozer-browser-use -p dozer-core -p dozer-client -p dozer-mcp -p dozer-panel-browser -p dozerd` | 首跑失败，已排除（见下） | 首跑 1115 过 / 5 失败；补跑 `product_isolation` 5/5 通过 | 环境（非产品缺陷） |
| dozer-app 测试 | `cargo test -p dozer-app` | 通过 | 1144 / 0 | - |
| dozer-app 测试（cef-browser） | `cargo test -p dozer-app --features cef-browser` | 通过 | 1209 / 0 | - |
| i18n | `bash scripts/check-i18n.sh` | 通过 | - | - |
| 面板边界 | `python3 scripts/audit/check_panel_boundary.py` | 通过（205 refs / 5 files，基线未放宽） | - | - |
| 共享依赖 | `bash scripts/check-shared-deps.sh --offline` | 通过（0 阻断，0 警告） | - | 有一条 INFO：本地 main 领先 origin/main 158 个提交 |
| 日志来源 | `bash scripts/check-log-scope.sh` | 通过 | - | - |
| CEF 下载脚本 | `python3 -m unittest scripts/tests/test_cef_fetch.py` | 通过 | 8 / 0 | - |

## 失败分类：`dozerd` 的 `product_isolation`

首跑里 5 个用例失败，全部在 `crates/dozerd/tests/product_isolation.rs`：

- `sigterm_and_sigint_reap_sessions_and_release_socket_lock`
- `second_daemon_on_the_same_root_exits_without_touching_data`
- `app_host_is_unavailable_when_the_feature_is_off`
- `isolated_roots_sockets_and_dbs_do_not_overlap`
- `events_do_not_cross_between_two_daemons`

原因：这组测试按固定位置 `<仓库根>/target/{debug,aarch64-apple-darwin/debug}/examples/product_daemon` 找示例二进制；本次用了独立 `CARGO_TARGET_DIR`，那里没有这个二进制，所以 panic「找不到 product_daemon 示例二进制」。这是环境问题，不是代码缺陷。

验证：在同一个独立目录里 `cargo build -p dozerd --example product_daemon`，再用 `CARGO_BIN_EXE_product_daemon` 指向 `target/aarch64-apple-darwin/debug/examples/product_daemon` 重跑 `cargo test -p dozerd --test product_isolation`，5/5 通过。

后续建议（未做）：测试里的二进制查找没有读 `CARGO_TARGET_DIR`，用独立 target 目录的人会反复踩到。是否改，另行决定。

## clippy 告警

本次没有找到「最近一次已知基线」的告警数，所以没法判断有没有新增。计划要求「新增的逐条说明」这一步没有做完。

- 默认 feature：141 条告警，其中 `dozer-app` bin 69 条、`dozerd` lib 17 条、`dozer-store-project` 8 条。
- `cef-browser`：122 条告警，其中 `dozer-app` bin 96 条。

需要基线数字，或在上一已知好提交上跑一遍做对照，才能判定新增。

## 依赖闭包检查

`cargo tree -p <crate> -e normal | grep -i -E "cef|bytehost-browser-cef"`：

| crate / 配置 | 结果 |
|---|---|
| `dozer-core` | 无输出（符合预期） |
| `dozerd` | 无输出（符合预期） |
| `dozer-mcp` | 无输出（符合预期） |
| `dozer-browser-use` | 无输出（符合预期） |
| `dozer-client` | 无输出（符合预期） |
| `dozer-panel-browser` | 无输出（符合预期） |
| `dozer-app` 默认 feature | 无输出（符合预期） |
| `dozer-app --features cef-browser` | 出现 `bytehost-browser-cef v0.1.0`（bytehost `v0.4.33`）及 `cef v156.6.0+156.0.30`、`cef-dll-sys`（符合预期：只有该 feature 才引入） |

## 结论

- 全部门禁通过，唯一一次失败（`product_isolation`）已确认是独立 target 目录造成的环境问题，补跑通过。
- 未完成项：clippy 告警与基线的对照（缺基线）。
