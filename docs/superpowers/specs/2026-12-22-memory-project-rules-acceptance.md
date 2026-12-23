# 记忆提升为项目规则(二期)验收

> 设计 `2026-12-22-memory-capture-review-rules-design.md` 第 7 节,计划 `../plans/2026-12-22-memory-project-rules-phase2.md`。

## 自动验证(提交 96d1149b)

- `cargo test --workspace --no-fail-fast`:4696 通过,1 失败,8 忽略。失败项 `group_chat_serve_matches_the_golden` 是原有问题。
- `cargo test -p dozer-app --features cef-browser`:1545 通过。
- clippy、fmt、`check-log-scope.sh`、`check-i18n.sh`:退出码 0。

## 人工验收(全部待验收;需新版 app、dozerd,并重启 dozerd)

建议先在一个练手仓库做,改动前 `git status` 干净。

- [ ] 提升两条,预览与 `git diff` 一致,只多出预期内容
- [ ] 手改 `docs/dozer-rules.md`、`CLAUDE.md` 别处,降级一条后其余逐字不变
- [ ] 手改某规则小节,面板显示漂移;"采用文件版本""用条目覆盖""降级"各试一次
- [ ] 删掉某小节(或切到没有它的分支),显示"缺失",不自动改任何东西
- [ ] 新开 Claude、CodeBuddy、Codex 会话,各能复述规则
- [ ] 只有 `AGENTS.md` 的项目提升后,Claude 仍读得到原 `AGENTS.md` 内容
- [ ] 在记忆新建、编辑、提升表单里打字和回车,终端没有收到任何输入
- [ ] 规则页签、提升表单、漂移并排视图的布局与滚动

- [ ] 删掉 `CLAUDE.md` 里的引用行:「规则」页签显示"缺引用",预览与写入后的 `git diff` 一致;补回前新开的 Claude 会话简报里能看到规则

## 已知限制

- 文件末尾恰好一个空行时,提升再降级后这个空行会没掉。
- 漂移且有待审修订时,编辑、驳回、删除的报错没有写出解法(丢弃修订或降级)。
- 规则文件有坏标记,或 `CLAUDE.md`/`AGENTS.md` 是指向项目外的链接时,规则改动被拒绝,需手工修好;例外:编辑、接受修订、"用条目覆盖"不碰 `CLAUDE.md`/`AGENTS.md`,不受这两个文件影响。
- `CLAUDE.md`/`AGENTS.md` 里被删掉的引用不会自动补回,要在「规则」页确认;判定只看文字,写在代码块里的引用会被当成有效。
- 离开条目后才返回的失败只记日志,不弹提示。
- 规则文件写入的是 LF;CRLF 文件里会出现混合换行。
