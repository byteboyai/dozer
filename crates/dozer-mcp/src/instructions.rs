//! 浏览器工具的服务器级使用指引（MCP `instructions`）。
//!
//! 每个工具的 description 只够说清自己；agent 真正踩的坑在工具之间：面板不在
//! 屏幕上就导航、name 没命中就盲重试、一次 observe 读回整页。这些规则只在
//! 浏览器工具启用时下发，见 `server.rs` 的 `get_info`。

/// 浏览器工具启用时的 playbook（≤ 40 行，agent 每次会话读一次）。
pub const BROWSER_PLAYBOOK: &str = "\
浏览器操作指引（Dozer 内嵌浏览器，browser_* 是唯一接口）：
1. 浏览器是用户屏幕上的面板。当前项目与浏览器面板不在屏幕上时，先请用户打开，不要反复调用。
2. 顺序：browser_targets（拿 target，并用返回的 project 核对归属是不是你要操作的项目）→ browser_observe（默认只看可见元素、最多 120 个、正文最多 8000 字；元素多时调小 max_elements，正文被截断时 truncated 会给出总字数，需要再调大 max_text_chars，最多 32768，更长的内容滚动后再 observe）→ 操作 → browser_wait（等 document_ready / element_visible 等）→ 再 observe 或截图确认。导航用 browser_navigate，它会真的下发到引擎；面板不在屏幕上时页面在后台渲染。
3. 定位元素优先用 element（上一两次 observe 返回的 ref，重新 observe 后旧 ref 失效），其次 role+name、label、locator_text。名称匹配会忽略首尾空白与连续空白，但区分大小写；exact=true 要求整名相等。
4. element_not_found 表示页面里没有这个元素，不是标签坏了：看 message 里 closest 列出的候选名，改定位方式；不要原样重试。ambiguous_target 表示命中多个，先 observe 拿到具体元素 ref 再点。
5. user_interrupted 表示用户正在操作这个页面：先 observe 看当前状态，不要抢输入。
6. 登录页、验证码、以及会写数据或产生外部影响的按钮（提交、删除、提取、发布、付款）先问用户确认。
7. 截图只在需要看布局或视觉细节时用，且标签必须在屏幕上；读文字与结构用 observe。
8. 面板真的不可用时错误类别是 project_unavailable / target_unavailable，按提示让用户处理，不要假设操作已生效。
";

/// 任务工具存在时的 playbook:告诉 agent 什么时候该主动往 Todo 面板记事。
pub const TODO_PLAYBOOK: &str = "\
任务面板指引（Dozer Todo 面板，add_todo / list_todos）：
1. 工作中发现不在当前任务范围内、但值得后续跟进的事（顺手发现的 bug、需要重构的地方、遗留的 TODO、没做完的部分），用 add_todo 记下来，不要顺手去改，也不要只在回复里一提而过。
2. 用户一次提出多件事时，先把它们拆成多条任务再逐条处理。
3. 新增前先 list_todos 看有没有同样的任务，避免重复。
4. 一条任务只写一件事，文字写成别人单独看也能懂的完整句子；有合适分类时用 set_todo_category 归类。
5. 只记真正需要后续动作的事；当前正在做的工作、纯信息性的发现不要记。
6. 不要替用户勾选任务，也不要改用户自己写的任务文字，除非用户明确要求。
";
