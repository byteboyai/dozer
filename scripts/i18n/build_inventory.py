#!/usr/bin/env python3
"""从 `scan_sources.py` 的候选生成 `docs/dozer-v2/i18n/inventory.json`(Task 01)。

把"人工裁决"编码成两处声明:
  - `FILE_TASK`:每个源文件归到哪个实施 Task(§3 的任务号),这是任务分配的唯一真相。
  - `EXCLUSIONS`:已确认有理由排除的规则(reason),默认按 usage 归类,可逐条覆写。

生成器保证:候选总数 = 已迁移(状态 migrated,初始 0) + 有理由排除(excluded) + 未解决(unresolved)。
初始全部 UI 候选为 `unresolved`,excluded 依据 usage 归类。每次跑覆盖式重写 inventory,
让"未解决数可重跑核对"成立。运行后再由各迁移任务把 key/证据写回对应记录。
"""
from __future__ import annotations

import collections
import importlib.util
import json
import os
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.abspath(os.path.join(HERE, "..", ".."))
OUT = os.path.join(ROOT, "docs", "dozer-v2", "i18n", "inventory.json")

_spec = importlib.util.spec_from_file_location("scan_sources", os.path.join(HERE, "scan_sources.py"))
scan = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(scan)

# 文件 → 实施 Task。前缀匹配,更长前缀优先。未列出的 UI 文件保持 None(需再裁决)。
FILE_TASK = [
    # I1
    ("crates/dozer-app/src/product.rs", "05"),
    ("crates/dozer-app/src/panel_registry.rs", "05"),
    ("crates/dozer-app/src/extensions/settings.rs", "05"),
    ("crates/dozer-app/src/platform/settings_overlay.rs", "05"),
    ("crates/dozer-app/src/chrome/rail.rs", "05"),
    # I2 host chrome / menus / overlays
    ("crates/dozer-app/src/chrome/", "06"),
    ("crates/dozer-app/src/app/view.rs", "06"),
    ("crates/dozer-app/src/app/app.rs", "06"),
    ("crates/dozer-app/src/workspace/view.rs", "06"),
    ("crates/dozer-app/src/menu_spec.rs", "06"),
    ("crates/dozer-app/src/platform/", "06"),
    ("crates/dozer-app/src/extensions/footbar.rs", "06"),
    ("crates/dozer-app/src/extensions/file_history.rs", "06"),
    ("crates/dozer-app/src/extensions/edit_history.rs", "06"),
    ("crates/dozer-app/src/extensions/search.rs", "06"),
    ("crates/dozer-app/src/extensions/project_create.rs", "06"),
    ("crates/dozer-app/src/extensions/settings_apps_view.rs", "06"),
    # Toast & errors
    ("crates/dozer-app/src/extensions/toast.rs", "07"),
    ("crates/dozer-app/src/app/update.rs", "07"),
    ("crates/dozer-app/src/app/state.rs", "07"),
    ("crates/dozer-app/src/workspace/state.rs", "07"),
    ("crates/dozer-app/src/workspace/hook.rs", "07"),
    ("crates/dozer-app/src/git_accounts.rs", "07"),
    ("crates/dozer-app/src/secrets.rs", "07"),
    ("crates/dozer-app/src/external_apps.rs", "07"),
    ("crates/dozer-app/src/runtime.rs", "07"),
    ("crates/dozer-app/src/project.rs", "07"),
    ("crates/dozer-app/src/term/terminal.rs", "07"),
    # WebView locale passing
    ("crates/dozer-app/src/preview/webview_protocol.rs", "08"),
    # First panels
    ("crates/dozer-app/src/extensions/todo/", "09"),
    ("crates/dozer-panel-usage/", "09"),
    ("crates/dozer-panel-todo/", "09"),
    ("crates/dozer-panel-conversations/src/", "10"),
    # 共享终端控件库(S6b):模型/视图,当前无 UI 文案;归在 Agent 面板这批。
    ("crates/dozer-panel-term/", "09"),
    ("crates/dozer-app/src/extensions/codehealth/", "09"),
    ("crates/dozer-app/web/codehealth-content/", "09"),
    ("crates/dozer-app/web/git-commit-content/", "10"),
    # Remaining official panels + aux
    ("crates/dozer-app/src/extensions/files/", "10"),
    ("crates/dozer-panel-project/", "10"),
    ("crates/dozer-panel-browser/", "10"),
    ("crates/dozer-panel-agent/", "10"),
    ("crates/dozer-app/src/extensions/project.rs", "10"),
    ("crates/dozer-app/src/extensions/project/", "10"),
    ("crates/dozer-app/src/extensions/database/", "10"),
    ("crates/dozer-app/src/extensions/ssh/", "10"),
    ("crates/dozer-app/src/extensions/ssh.rs", "10"),
    ("crates/dozer-app/src/extensions/conversations.rs", "10"),
    ("crates/dozer-app/src/extensions/agent_context.rs", "10"),
    ("crates/dozer-app/src/extensions/group_chat/", "10"),
    ("crates/dozer-panel-group-chat/web/group-chat-content/", "10"),
    ("crates/dozer-app/src/extensions/git_log.rs", "10"),
    ("crates/dozer-app/src/extensions/app_logs.rs", "10"),
    ("crates/dozer-app/src/extensions/diff_content.rs", "10"),
    # review-trace 是 Agent 审阅侧 webview host,按计划 Task 11 的"编辑/预览 Web"
    # 文件清单迁移(用户裁决 2026-10-14),不随 Task 10 的 agent_context.rs。
    # Preview web + html templates
    ("crates/dozer-app/src/preview/", "11"),
    ("crates/dozer-preview-core/", "11"),
    ("crates/dozer-app/src/html_host.html", "11"),
    ("crates/dozer-app/src/image_annotate_host.html", "11"),
    ("crates/dozer-app/web/editor/", "11"),
    ("crates/dozer-app/web/json-editor/", "11"),
    ("crates/dozer-app/web/tabular-host/", "11"),
    ("crates/dozer-panel-conversations/web/review-trace/", "11"),
    ("crates/dozer-app/web/flyfish/", "11"),
    ("crates/dozer-app/web/plantuml-viewer/", "11"),
    ("crates/dozer-app/src/tabular/mod.rs", "11"),
]

# 明确不是面向用户的源码:测试辅助/黄金值工具/诊断探针/纯内部常量,排除。
EXCLUDED_FILES = [
    "crates/dozer-app/src/workspace/tests.rs",
    "crates/dozer-app/src/app/layout.rs",
    "crates/dozer-app/src/usage_probe/scenarios.rs",
    "crates/dozer-app/src/usage_probe/host.rs",
    "crates/dozer-app/src/service_fakes.rs",
    "crates/dozer-app/src/term/term_model.rs",
    # S6b:终端模型搬进共享库后的新位置;里面只有 `#[must_use]` 提示与测试语料,
    # 都不是面向用户的文案(与上一行旧路径同一判断)。
    "crates/dozer-panel-term/src/model.rs",
    "crates/dozer-core/src/log.rs",
    # WebView 侧共享 i18n 运行时的 `I18nError` 异常文案:开发者诊断(模板/资源
    # 非法时抛出),不面向最终用户;页面文案由各 surface 自己的资源与任务负责。
    "crates/dozer-app/web/shared/i18n/i18n.ts",
    "crates/dozer-panel-group-chat/web/shared/i18n/i18n.ts",
    # Web 面板的测试支撑模块:fixtures.ts 是 wire payload 样例(含用户任务文本/
    # 分类名等用户内容),render-smoke.tsx 是渲染 smoke 用例的断言描述;都不是
    # 发布 UI,文案按 spec 保持不变(smoke 描述是开发者断言,不必本地化)。
    "crates/dozer-panel-todo/web/todo-content/src/fixtures.ts",
    "crates/dozer-panel-todo/web/todo-content/src/render-smoke.tsx",
    "crates/dozer-app/web/codehealth-content/src/fixtures.ts",
    "crates/dozer-app/web/codehealth-content/src/render-smoke.tsx",
    "crates/dozer-app/web/git-commit-content/src/render-smoke.tsx",
    # P6:面板库里的能力声明是给 agent 的文字(工具说明 / 参数描述),不是界面文案。
    "crates/dozer-panel-todo/src/capabilities.rs",
    "crates/dozer-panel-project/src/capabilities.rs",
    "crates/dozer-panel-conversations/src/capabilities.rs",
    "crates/dozer-panel-files/src/capabilities.rs",
    "crates/dozer-panel-browser/src/capabilities.rs",
]
EXCLUDED_FILE_REASON = "测试/黄金值工具/诊断探针/内部常量;非面向用户文案"

# 个别 UI 文件里"不是 UI 文案"的具体字符串:面板清单构造器的自检不变量错误——
# 只在产品组合根 `.expect(...)` 时以 panic 形式暴露,是开发者错误,不给最终用户看。
NON_UI_STRINGS = {
    ("crates/dozer-core/src/managed_block.rs", "规则文件里的 Dozer 标记不成对,拒绝改写"): "dozer-mcp install 与 dozerd 返回的错误文案,与 BACKEND_REASON 同类(从 dozer-mcp 移来)",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "id={id} 名称={name}"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "{head}:(该项目没有配置任何 SSH 主机)"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "项目目录不可用"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地路径不存在或无法访问"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地路径必须在项目目录内"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地路径必须是文件(暂不支持目录)"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "找不到这台主机。可用主机"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "有多台主机重名,请改用 id 指定。候选"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "主机配置在等待审批期间被修改"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_exec 参数无法解析:需要字符串 host 与 command,可选整数 timeout_secs"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_sftp_list 参数无法解析:需要字符串 host 与 path"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_sftp_reveal 参数无法解析:需要字符串 host 与 path"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "[no_file_tab] 这台主机没有打开文件传输页签:请让用户在 SSH 面板里打开后再试"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "服务端没有返回目录路径"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_sftp_read 参数无法解析:需要字符串 host 与 path,可选非负整数 offset 与 max_bytes"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_sftp_write 参数无法解析:需要字符串 host、path 与 content,可选布尔 overwrite"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "content 太大:最多 {SFTP_WRITE_MAX_BYTES} 字节,没有写入"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "远端路径不能为空,也不能含 NUL 字节"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "无法打开 SFTP:这台主机可能没有启用 SFTP 子系统"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "SFTP 会话出错,连接可能已中断或超时"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "远端文件或目录不存在"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "远端拒绝访问:没有权限"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "远端拒绝了这个操作(SFTP 状态:{code})"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "远端路径是目录,不是文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "服务器返回的数据超出请求的长度"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "服务器没有回应替换文件的请求,原文件没有改动"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "Dozer 内部错误,这次调用中止;操作可能已部分执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "max_bytes 太小,放不下一个完整字符"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "目标已存在,没有写入;要替换请把 overwrite 设为 true"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "目标不是普通文件,没有写入"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "写入远端文件失败(空间不足、没有权限或连接中断)"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "无法保留原文件的权限或属主,没有替换它"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "{message};远端可能留下了不完整的文件或名字含 {TEMP_MARK} 的临时文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "服务器拒绝替换已有文件,原文件没有改动"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "替换文件时连接中断或超时,原文件可能已被替换,也可能没有"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "SFTP 传输超时"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "目标不是文件、符号链接或目录,没有删除"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "目录不为空,没有删除;这个工具不递归"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "删除时连接中断或超时,目标可能已被删除,也可能没有"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标已存在,没有覆盖;请先移走它,或换一个路径"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标必须是一个文件路径"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标的上级目录不存在或无法访问"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标必须在项目目录内"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "不能写入 Dozer 自己的数据目录"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标无法访问"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标是符号链接,不会写入"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "本地路径检查超时(项目所在的磁盘没有及时响应),没有执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "本地文件无法读取,或不是普通文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "无法在本地目标目录里新建文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "写入本地文件失败(空间不足或没有权限)"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "本地文件太大:一次最多传 {SFTP_TRANSFER_MAX_BYTES} 字节"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "名字里没有 NUL"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "无法把下载的内容放到本地目标位置"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "文件已下载到目标位置,但没能删除名字以 {TEMP_PREFIX} 开头的临时文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "{message};本地可能留下了名字以 {TEMP_PREFIX} 开头的临时文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops.rs", "读取本地文件失败"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "远端目标已存在,没有上传;请先用 ssh_sftp_remove 删除它(需要单独审批),或换一个路径"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "服务器拒绝新建这个文件;它可能刚被别人创建"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "{message};远端可能留下了不完整的文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "远端路径不是普通文件,没有下载"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "远端文件没有传完整:收到的内容比它声明的大小短"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/sftp_ops/transfer.rs", "文件太大:一次最多传 {max_bytes} 字节"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_sftp_remove 参数无法解析:需要字符串 host 与 path"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "上传/下载参数无法解析:需要字符串 host、local_path 与 remote_path"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "不能删除根目录,也不能删除以 . 或 .. 结尾的路径"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "本地磁盘没有响应"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地文件在等待审批期间被替换或改动,没有传输"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "本地文件有多个硬链接,不能直接上传;请先复制一份,再上传副本"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "主机配置或信任设置在排队等待期间变了,没有执行;请重新发起调用"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/local.rs", "目标所在的卷不支持硬链接(如 exFAT、FAT32、部分网络盘),无法保证不覆盖已有文件;请把下载目标改到项目里别的目录,或换一个文件系统"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地路径不可用:必须是项目目录内已存在的文件"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/lookup.rs", "本地目标不可用:上级目录必须是项目目录内已存在的目录"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "不支持的 ssh 能力"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/gate.rs", "项目尚未载入"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "连接主机超时"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "认证失败:请让用户在 Dozer 的 SSH 面板里检查这台主机的密码或私钥"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "SSH 连接出错({other}),这次操作没有执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "SSH 执行出错({error});命令若已发出,可能已在主机上执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "无法确认请求状态,这次操作没有执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "ssh_terminal_wait 参数无法解析:需要字符串 host,可选整数 timeout_secs"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/action.rs", "这个动作只能在终端里执行"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "[not_connected] 这台主机没有打开的连接:请让用户在 Dozer 的 SSH 面板里连接后再试"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "[no_command] 这台主机上没有在进行的 agent 命令,先用 ssh_exec"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "[not_connected] 连接已关闭,操作中止"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/dispatch.rs", "在现有连接上打开通道超时"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "密码"): "匹配远端终端输出的识别词(判断是否在要口令),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "口令"): "匹配远端终端输出的识别词(判断是否在要口令),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "验证码"): "匹配远端终端输出的识别词(判断是否在要口令),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "命令为空"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "命令必须是单行,不能含换行、Tab 等控制字符"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "光标所在行不像 shell 提示符(可能有命令在运行或在等输入),没有发送"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "终端已断开"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "这个终端还有一条 agent 命令在进行,用 ssh_terminal_wait 等它结束"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "终端正在运行全屏程序(如 vim、top、less),请让用户退出后再试"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "用户的当前行有还没提交的输入,请让用户回车或按 Ctrl-U 清掉后再试"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/typing.rs", "终端还没有对上一次回车作出回应,稍后再试"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/extensions/ssh/agent/terminal_guard.rs", "命令里的 ! 会被 shell 历史展开改写(确认框显示的不是实际执行的内容),请放进单引号或改写命令"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/workspace/state.rs", "[terminal_busy] 终端的提示符在等待审批期间变了(可能换了目录或身份),请重新调用"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/workspace/state.rs", "[no_command] 这台主机上没有在进行的 agent 命令,先用 ssh_exec"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/workspace/state.rs", "[terminal_busy] 已经有一个调用在等这条命令"): "给外部 agent 的 MCP 结果文案(经 CapabilityResult 回给 agent),不是界面文案",
    ("crates/dozer-app/src/approval.rs", "用户拒绝了这次操作"): "给 agent 的固定结果文案(spec §5.3 钉死的措辞),经 CapabilityResult 回给 agent,不是界面文案",
    ("crates/dozer-app/src/approval.rs", "超过 5 分钟无人审批,已按拒绝处理"): "给 agent 的固定结果文案(spec §5.3 钉死的措辞),经 CapabilityResult 回给 agent,不是界面文案",
    ("crates/dozer-panel-conversations/src/summary.rs", "提交总结任务失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/summary.rs", "总结任务不存在"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/summary.rs", "查询总结任务失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/update.rs", "对话会话列表查询失败(dozerd 不可用)"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/update.rs", "读取关联任务失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-app/src/host_adapters/conversations_panel.rs", "读取任务工作时段失败"): "诊断日志(`log_warn!`);不面向用户(日志保持原文)",
    ("crates/dozer-app/src/panel_registry.rs", "面板清单为空"): "面板清单构造器不变量错误;仅 `.expect` 时 panic,不面向用户",
    ("crates/dozer-app/src/panel_registry.rs", "面板描述符里有重复的面板"): "面板清单构造器不变量错误;仅 `.expect` 时 panic,不面向用户",
    ("crates/dozer-app/src/panel_registry.rs", "默认布局不合法:两栏都要非空,且恰好覆盖全部已注册面板、不重复、不含未注册面板"): "面板清单构造器不变量错误;仅 `.expect` 时 panic,不面向用户",
    ("crates/dozer-app/src/panel_registry.rs", "面板清单已经注册过"): "面板清单构造器不变量错误;仅 `.expect` 时 panic,不面向用户",
    ("crates/dozer-app/src/runtime.rs", "无法解析的地址"): "应用 webview 导航拒绝路径的日志字段占位;仅写入日志,不面向用户(日志保持中文/原文)",
    ("crates/dozer-app/src/app/state.rs", "非法的应用面板 id {id:?}"): "布局持久化反序列化错误;`serde::de::Error::custom`,损坏数据诊断,不面向用户",
    ("crates/dozer-app/src/app/state.rs", "未知面板 {name:?}"): "布局持久化反序列化错误;`serde::de::Error::custom`,损坏数据诊断,不面向用户",
    ("crates/dozer-app/src/workspace/state.rs", "找不到该路径对应的预览 tab"): "`PreviewCommandOutcome::NotFound` 的协议诊断 detail,回传给外部 MCP/CLI 调用方,非 GUI 文案",
    ("crates/dozer-app/src/app/update.rs", "空白"): "SSH tab 栏宽度估算用的固定占位文本(只为对齐首个空白占位 tab 的宽度),不渲染给用户",
    ("crates/dozer-panel-conversations/src/assets.rs", "消息过大({bytes} 字节)"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/assets.rs", "消息非合法 JSON: {e}"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-panel-conversations/src/assets.rs", "未知 payload kind: {k}"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "消息过大({bytes} 字节)"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "消息非合法 JSON: {e}"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "协议版本不匹配(收到 {got},期望 {expected})"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "project_id 不匹配(收到 {got},期望 {expected})"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "panel 不匹配(收到 {got},期望 {expected})"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "tab_id 不匹配(收到 {got},期望 {expected})"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "document_id 不匹配(收到 {got},期望 {expected})"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-app/src/preview/webview_protocol.rs", "未知 payload kind: {k}"): "IPC 校验错误的 `Display` 实现,只在 `log_warn!` 里格式化;不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/rules/view.rs", "协议错误"): "匹配旧 dozerd 返回的错误文本;不面向用户",
    ("crates/dozer-panel-project/src/rules.rs", "规则列表读取失败(dozerd 不可用)"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/rules.rs", "规则写入失败(已离开该条目)"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/rules.rs", "规则引用检查失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "记忆列表读取失败(dozerd 不可用)"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "补录转录失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "统计待补总结数量失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/memory_web.rs", "事件超过长度上限"): "网页 IPC 解析错误,只进日志;不面向用户",
    ("crates/dozer-panel-project/src/update.rs", "提交总结批次失败"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "批次不存在,停止轮询"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "查询总结批次失败,停止轮询"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "后台批次不存在,停止轮询"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-project/src/update.rs", "查询后台总结批次失败,停止轮询"): "库内诊断日志(`crate::log::*` → tracing);不面向用户(日志保持原文)",
    ("crates/dozer-panel-todo/src/update.rs", "新分类"): "新建分类的默认名,是**用户数据的初始值**(落库后立即进入改名态);按计划「保留用户分类名」,不本地化",
    ("crates/dozer-panel-todo/src/update.rs", "任务/分类读取失败(dozerd 不可用): {message}"): "只进 `WorkspaceState.diagnostics`,由宿主 `drain_outboxes` 写 debug 日志;不面向用户(原先是 `log_debug!` 参数,抽库后库不依赖 `dozer-core`,改走诊断通道)",
    ("crates/dozer-app/src/capability_gui.rs", "预览命令参数无法解析: {error}"): "能力请求的协议诊断(失败 message / NotFound detail),回传给外部 MCP 调用方,非 GUI 文案",
    ("crates/dozer-app/src/capability_gui.rs", "浏览器请求参数无法解析: {error}"): "能力请求的协议诊断(失败 message / NotFound detail),回传给外部 MCP 调用方,非 GUI 文案",
    ("crates/dozer-app/src/capability_gui.rs", "项目尚未载入"): "能力请求的协议诊断(失败 message / NotFound detail),回传给外部 MCP 调用方,非 GUI 文案",
    ("crates/dozer-app/src/capability_gui.rs", "待审批的请求过多,请先处理确认框"): "给 agent 的固定失败文案(待审批数超过每项目上限),经 CapabilityResult 回给 agent,不是界面文案",
    ("crates/dozer-app/src/extensions/git_log.rs", "Git Log 面板没有打开"): "`git_log_selection` 应答里的 `reason`,回给外部 MCP 调用方(agent),非 GUI 文案",
    ("crates/dozer-app/src/extensions/git_log.rs", "Git Log 面板还没有加载提交列表"): "`git_log_selection` 应答里的 `reason`,回给外部 MCP 调用方(agent),非 GUI 文案",
    ("crates/dozer-app/src/extensions/git_log.rs", "Git Log 面板当前显示的不是这个项目"): "`git_log_selection` 应答里的 `reason`,回给外部 MCP 调用方(agent),非 GUI 文案",
    ("crates/dozer-app/src/extensions/git_log.rs", "还没有选中任何提交"): "`git_log_selection` 应答里的 `reason`,回给外部 MCP 调用方(agent),非 GUI 文案",
    ("crates/dozer-app/src/extensions/git_log.rs", "选中的提交不在当前的提交列表里"): "`git_log_selection` 应答里的 `reason`,回给外部 MCP 调用方(agent),非 GUI 文案",
    ("crates/dozer-services/src/lib.rs", "daemon 错误: "): "协议错误前缀解析(用于提取 Busy/Limit/Timeout 分类),不是独立 UI 文案",
}

# 非 app 的后端 crate:字符串不是 UI,按 §10 归为"错误/诊断适配",由 Task 07 与
# 相关面板任务处理;这里统一标为排除理由,"UI 文案"仍由面板/宿主边界决定。
BACKEND_REASON = "后端 crate 非 UI 字符串(错误/协议/日志);如经服务边界展示给用户,由 Task 07 适配稳定 code + 本地化摘要"

# 个别字符串的**任务归属覆写**:文件级 FILE_TASK 默认按文件划分,但若某文件里
# 有少量字符串本质属于别的 Task(典型:host chrome 文件里经 Toast/错误通道展示的
# 文案,归 Task 07 统一做 toast/error 本地化),在此逐条改派,避免同一字符串被
# 两个 Task 分别改一遍。(path, text) → task。
STRING_TASK_OVERRIDES = {
    # app/app.rs 里经 Toast / 预览错误条展示的文案,归 Task 07(toast & errors)。
    ("crates/dozer-app/src/app/app.rs", "项目页签未能保存,下次启动可能丢失: {e}"): "07",
    ("crates/dozer-app/src/app/app.rs", "预览资源预算不足(可关闭其它大文件后重试)"): "11",
    ("crates/dozer-app/src/app/app.rs", "清除应用 {app_id} 的页面数据失败(数据仍被占用),重装后可能还会看到旧数据"): "07",
    ("crates/dozer-app/src/app/app.rs", "此系统版本(低于 macOS 14)无法清除应用 {app_id} 的页面数据,重装后可能还会看到旧数据"): "07",
    ("crates/dozer-app/src/app/app.rs", "清除应用 {app_id} 的页面数据失败:{why}"): "07",
    # workspace/state.rs 里 SSH 连接任务构造的错误文案,经 `ssh::Message`
    # 落到 SSH 面板的 `TestStatus::Err`,本质属 SSH 面板,改派 Task 10。
    ("crates/dozer-app/src/workspace/state.rs", "未知主机,指纹 {fingerprint}——需要确认信任"): "10",
    ("crates/dozer-app/src/workspace/state.rs", "主机指纹已变化({fingerprint}),拒绝连接"): "10",
    ("crates/dozer-app/src/workspace/state.rs", "连接超时(10 秒)"): "10",
    ("crates/dozer-app/src/workspace/state.rs", "采集操作系统超时"): "10",
    # app/update.rs 里经 `preview` 的 `web_error`/`PreviewError` 呈现的保存/加载
    # 失败文案,本质属预览查看器(Task 11),与 `web_error: Option<String>`
    # 的类型改造一并处理,改派 Task 11。
    ("crates/dozer-app/src/app/update.rs", "该文件为只读/非 UTF-8 文本,已禁用保存以免破坏原文件"): "11",
    ("crates/dozer-app/src/app/update.rs", "磁盘文件已被外部修改,请先选择「保留我的修改」或「重载磁盘」。"): "11",
    ("crates/dozer-app/src/app/update.rs", "保存失败: {error}"): "11",
    ("crates/dozer-app/src/app/update.rs", "建立行索引失败: {error}"): "11",
    ("crates/dozer-app/src/app/update.rs", "预览加载超时,请重试"): "11",
    ("crates/dozer-app/src/app/update.rs", "{message}(已连续失败 {count} 次,请改用纯文本/外部打开)"): "11",
}


def task_of(path: str, text: str | None = None) -> str | None:
    if text is not None and (path, text) in STRING_TASK_OVERRIDES:
        return STRING_TASK_OVERRIDES[(path, text)]
    best = None
    for prefix, task in FILE_TASK:
        if path.startswith(prefix) and (best is None or len(prefix) > best[1]):
            best = (task, len(prefix))
    return best[0] if best else None


def owner_for(path: str) -> str:
    return scan.owner_of(path)


def classify_status(rec) -> tuple[str, str | None]:
    """返回 (status, reason)。"""
    usage = rec["usage"]
    path = rec["path"]
    if usage == "test":
        return "excluded", "测试/fixture 内文案;协议相关者随协议迁移(Task 08/09/11)"
    if usage == "log":
        return "excluded", "日志宏参数;机器日志不翻译(可另行保留原文)"
    if usage == "diag":
        return "excluded", "开发期诊断宏(assert/expect/panic);不面向用户"
    if any(path == f for f in EXCLUDED_FILES):
        return "excluded", EXCLUDED_FILE_REASON
    if (path, rec["text"]) in NON_UI_STRINGS:
        return "excluded", NON_UI_STRINGS[(path, rec["text"])]
    # usage == ui
    if path.startswith(("crates/dozer-client/", "crates/dozerd/", "crates/dozer-mcp/", "crates/dozer-hook/")):
        return "excluded", BACKEND_REASON
    return "unresolved", None


def build():
    records = scan.scan()
    out = []
    for r in records:
        status, reason = classify_status(r)
        out.append({
            "id": r["id"],
            "owner": r["owner"],
            "path": r["path"],
            "symbol_hint": f"{r['kind']}@offset {r['offset']}",
            "kind": r["kind"],
            "usage": r["usage"],
            "text": r["text"],
            "task": task_of(r["path"], r["text"]) if status == "unresolved" else None,
            "key": None,
            "status": status,
            "reason": reason,
            "evidence": None,
        })
    out.sort(key=lambda x: (x["status"], x["path"], x["symbol_hint"]))
    return out


def main():
    recs = build()
    counts = collections.Counter(r["status"] for r in recs)
    tasks = collections.Counter(r["task"] for r in recs if r["status"] == "unresolved")
    unassigned = [r for r in recs if r["status"] == "unresolved" and not r["task"]]

    doc = {
        "_comment": "由 scripts/i18n/build_inventory.py 生成;每次覆盖重写,勿手改结构。",
        "schema": 1,
        "total": len(recs),
        "counts": {
            "unresolved": counts.get("unresolved", 0),
            "migrated": counts.get("migrated", 0),
            "excluded": counts.get("excluded", 0),
        },
        "unresolved_by_task": {str(k): v for k, v in sorted(tasks.items(), key=lambda kv: (kv[0] is None, kv[0] or ""))},
        "unassigned_unresolved": len(unassigned),
        "records": recs,
    }
    with open(OUT, "w", encoding="utf-8") as f:
        json.dump(doc, f, ensure_ascii=False, indent=1, sort_keys=True)
        f.write("\n")

    print(f"wrote {len(recs)} records -> {os.path.relpath(OUT, ROOT)}")
    print("counts:", json.dumps(doc["counts"], ensure_ascii=False, sort_keys=True))
    print("unresolved by task:", json.dumps(doc["unresolved_by_task"], ensure_ascii=False, sort_keys=True))
    if unassigned:
        print(f"WARNING: {len(unassigned)} unresolved records have no task:")
        for r in unassigned[:20]:
            print(f"   {r['path']}  {r['text']!r}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
