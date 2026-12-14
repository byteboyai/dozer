//! 产品改了项目配置目录名之后(Digger 用 `.digger`),库的每一处读写都跟着走,删除只动面板自己的文件。
//! 单独的测试二进制:`dir::configure` 是进程级的,只能设一次。

use dozer_panel_project::{dir, links, meta, scaffold};

const SHARED: dir::ProjectDir = dir::ProjectDir {
    name: ".digger",
    exclusive: false,
};

#[test]
fn a_configured_directory_is_used_for_every_file_the_panel_owns() {
    dir::configure(SHARED);
    let repo = tempfile::tempdir().unwrap();
    let root = repo.path();

    meta::write_description(root, "描述").unwrap();
    assert_eq!(meta::load_description(root).as_deref(), Some("描述"));
    links::save(root, &links::LinksState::default()).unwrap();
    for (_, result) in scaffold::run_sync_steps(root, true) {
        assert!(!matches!(result, scaffold::ScaffoldStepResult::Failed(_)));
    }

    assert!(root.join(".digger/description.md").is_file());
    assert!(root.join(".digger/links.json").is_file());
    assert!(!root.join(".dozer").exists(), "不得再写 .dozer");

    // 目录里还有别的产品数据:删除只交出面板自己的两个文件。
    std::fs::write(root.join(".digger/project.db"), "稿件").unwrap();
    let mut targets = dir::delete_targets(root, dir::current());
    targets.sort();
    assert_eq!(
        targets,
        vec![
            root.join(".digger/description.md"),
            root.join(".digger/links.json")
        ]
    );
}

#[test]
fn an_exclusive_directory_is_deleted_whole() {
    let repo = tempfile::tempdir().unwrap();
    assert!(dir::delete_targets(repo.path(), dir::DEFAULT).is_empty());
    std::fs::create_dir(repo.path().join(".dozer")).unwrap();
    assert_eq!(
        dir::delete_targets(repo.path(), dir::DEFAULT),
        vec![repo.path().join(".dozer")]
    );
}
