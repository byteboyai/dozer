# T4 审核问题修复记录

日期：2026-11-17  
对应：[审核报告](2026-11-17-dozer-cef-runtime-t4-review.md)。

## 状态

Dozer 探针源码与验收脚本已直接修改。Bytehost 平台修复在临时独立工作区完成，并生成可应用补丁：[Bytehost 修复补丁](../../../scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch)。当前文件系统仅允许写 Dozer 与临时目录，**未直接修改相邻 Bytehost 仓库**。补丁需要应用到该仓库后才算平台修复落地；没有修改产品依赖或提交本地 Cargo patch。

## 修复内容

- **R1**：探针在公共 shutdown 路径先释放 winit 窗口层级，使 CEF child 的关闭能够完成。平台 drain 同时等待 targets 与 pending creation；超时返回 Timeout，保留 live CEF ownership 防止卸载仍执行的代码，不再调用正常 CefShutdown。宿主记录 shutdown_error 并以 70 退出。正常路径只在全部关闭后清理注册、observer、client/context 并 shutdown。创建失败但 CEF 已初始化时也保留到公共 shutdown 路径清理。
- **R2**：navigate 与 with_browser 的副作用前校验完整 provider/scope/session/target/generation；不再持有 RefCell borrow 调用可能重入的 CEF 操作。只接 TargetId 的关闭/DevTools 仍是平台内部传输入口，不能直接作为授权后的产品接口。
- **R3**：增加 RequestHandler，OnBeforeBrowse（包括 frame 与 redirect）与 OnOpenURLFromTab 执行同一策略，缺失请求默认拒绝。单 target 阶段取消所有 popup，避免产生绕开策略或退出跟踪的 browser。导航策略的 data HTML 默认允许行为与注释同步。
- **R4**：创建中或已有存活 target 时拒绝第二个创建；Load/Display 事件另按实际 Browser identifier 查 target，未知 browser 不归属到任意 active 页。关闭完成后可再次创建。完整多 target 功能仍未实现。
- **R5**：CDP 状态从原始完整 JSON 判定，协议 error 与 Runtime.evaluate exceptionDetails 均失败，截断大 body 前保存结构化状态。新 validator 要求初始化、HTTP 主文档、全部必要 CDP 方法、截图落点/PNG 头/字节数、唯一正常 shutdown 与零残留 target；fatal、关闭错误、renderer crash、进程非零均失败。汇总不再输出原始 CDP body。

## 验证

1. Bytehost 两 crate 独立源码副本离线测试 **18/18**：原 15 项，加完整身份错配、单 target 拒绝、关闭超时不成功的 3 项测试。不是原整个 Bytehost workspace 测试。
2. 开启 `cef-runtime` 的真实 SDK 编译通过；使用修复版 runtime 的 probe 两项 CDP 判定 Rust 测试 **2/2**。
3. Python 验收正负对照 **12/12**：覆盖 HTTP-only、伪 success 的协议错误、脚本异常、大响应失败、缺方法、残留/待创建 target、缺失/重复 shutdown、fatal、进程失败、截图缺失/损坏/越界。
4. 独立 pristine 源码副本 `git apply --check` 与实际 apply 均通过，应用后 3 个文件字节与已测试源码一致。
5. 独立临时 probe 构建和五类 helper、角色 entitlements、ad-hoc 开发签名检查通过。未覆盖原 dist bundle。
6. 新 validator 对旧实际记录 `/private/tmp/dozer-cef-probe.E7OWlV/report.jsonl` 返回失败，明确识别 remaining_targets=1。
7. 真实窗口复测尝试失败在工具上下文 AppKit 注册阶段：退出 134，报告无 initialize；crash report `cef-browser-probe-2026-11-17-141211.ips` 指向 `_RegisterApplication`，尚未进入 CEF。不是新 renderer 故障证据，亦不能作为导航/关闭修复已实际通过的证据。

日志：`/private/tmp/dozer-cef-fix-{check,tests,build}.log`、`/private/tmp/dozer-cef-fixed-probe-tests.log`、`/private/tmp/dozer-cef-fixed-live-run.log`；工具上下文复测目录 `/private/tmp/dozer-cef-probe.3frz7n`。这些临时证据不代替长期归档。

## 落地与复测

从 Dozer 根目录，在有 Bytehost 写权限的终端运行：

```bash
git -C ../bytehost apply --check "$PWD/scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch"
git -C ../bytehost apply "$PWD/scripts/cef/patches/2026-11-17-bytehost-cef-runtime-review-fixes.patch"
```

随后重新构建 probe，在普通桌面 Terminal 复测 sandbox 开启的 mock/真实 Keychain 退出；必须 remaining_targets=0。继续补导航策略负例（链接、表单、脚本、重定向、frame）、真实 Keychain 跨重启登录及 GUI 集成。G1/G2 不自动转为通过，T4 不标记完成；Digger 与 Dozer 正式后端保持原状。


## 补丁应用后复核

用户确认已执行两条应用命令后，核对 Bytehost 的 `lib.rs`、`runtime.rs`、`runtime_guard.rs`，均与已测试修复源码字节一致，平台补丁已落地。直接从 Bytehost 原仓库重跑 core/cef 测试 **18/18 通过**（从 `/private/tmp` 发起，避免 Dozer 的本地 Cargo patch 污染锁文件解析；使用 `--locked --offline`，未修改 Bytehost Cargo.lock）。Dozer 原 probe 使用已修改的相邻 crate，Rust 测试 **2/2 通过**；验收脚本测试 **12/12 通过**。

此前“原 Bytehost 未修改”的状态仅指补丁交付时；现在已由用户应用并核验。探针随后以原路径重新构建，普通桌面真实窗口导航与关闭仍需复测；不将单元测试与打包成功当作 G1/G2 通过。
