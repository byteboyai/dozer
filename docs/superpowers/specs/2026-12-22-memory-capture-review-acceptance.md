# 共享记忆采集与 review(一期)验收

> 对应设计 `2026-12-22-memory-capture-review-rules-design.md`、计划 `../plans/2026-12-22-memory-capture-review-phase1.md`。

## 自动验证(提交 1066eafb)

- `cargo test --workspace --no-fail-fast`:4618 通过,1 失败,8 忽略。失败项 `group_chat_serve_matches_the_golden` 与本功能无关(分支未改群聊),已记待办。
- `cargo test -p dozer-app --features cef-browser`:1535 通过。
- clippy、fmt、`check-log-scope.sh`:退出码 0。

## 人工验收(尚未进行,需新版 dozer-app、dozerd、dozer-hook、dozer-mcp,并重启 dozerd)

- [ ] 新开 Claude 会话,不给提示,它能说出记忆索引里有什么
- [ ] 新开 CodeBuddy 会话,同上
- [ ] Claude 记一条项目记忆,面板"待确认"出现;另一 agent 看不到;确认后看得到
- [ ] CodeBuddy 同上(写文件工具名与字段是推断的,重点核实)
- [ ] `type: user` 的记忆不出现在面板
- [ ] "导入已有记忆"给出数量,条目进"待确认"
- [ ] 对已确认条目,agent 再写只产生待审修订;采用、丢弃都正确
- [ ] 面板布局:页签、并排修订、滚动、编辑冲突时的"用我的草稿覆盖"按钮
- [ ] 关掉 dozerd 开会话,启动不变慢、不报错
- [ ] 运行过 `dozer-mcp install` 后,规则文件多出记忆指引块,`uninstall` 能移除

## 已知限制

- 删除一条同步来的记忆后,下次同步会作为待确认重新出现;要长期屏蔽请用"驳回"或"标为过时"。
- 非 git 项目里 `cd` 到子目录启动的 agent、以及 `cd` 到项目外启动的 agent,记忆不自动同步。
- 只有 Claude 与 CodeBuddy 有自动同步和开工简报。
- Digger 下次升级共享库标签时需改 `MemoryService::write_memory` 的实现与调用处。
