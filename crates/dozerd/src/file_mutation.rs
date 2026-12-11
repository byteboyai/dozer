//! 精确修改的核心逻辑已搬到 `dozer-file-edit`(L1 helper profile 要在一个没有
//! dozerd 的进程里跑同一份实现)。这里只做再导出,调用点(`crate::file_mutation::…`)
//! 保持不变。

pub use dozer_file_edit::*;
