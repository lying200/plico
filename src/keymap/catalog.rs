//! One declaration per action and focus scope. The same GPUI action may have
//! different defaults in different views (e.g. Enter in Files vs Ctrl+D in Review).
use super::*;
use crate::{
    compare_view as compare, history_view as history, local_view as local, path_chooser as path,
    paths_menu as paths, project_view as project, push_dialog as push, stash_view as stash,
    ui::branch_compare as branch, ui_actions as main, update_dialog as update, user_menu as users,
};

pub(super) fn build(cx: &App) -> Catalog {
    let mut catalog = Catalog::default();
    for binding in cx.key_bindings().borrow().bindings() {
        let scope = binding
            .predicate()
            .map(|p| p.to_string())
            .unwrap_or_default();
        match scope.as_str() {
            "Input" | "Diff" | "TextView" | "Dialog" | "PopupMenu" | "Root" | "List"
            | "Popover" | "DatePicker" => {
                catalog.component(scope, binding);
            }
            _ => catalog.preserved.push(binding.clone()),
        }
    }
    macro_rules! group {
        ($scope:literal, $($action:path => ($en:literal, $zh:literal) $($key:literal)*;)+) => {{
            $(catalog.add($scope, ($en,$zh), Box::new($action), &[$($key),*]);)+
        }};
    }
    group!("Review",
        main::Open => ("Open Project", "打开项目") "ctrl-o";
        main::OpenSettings => ("Settings", "设置") "ctrl-alt-s";
        main::ShowMainMenu => ("Main Menu", "主菜单") "alt-\\";
        main::Refresh => ("Refresh", "刷新") "ctrl-f5";
        main::CreateBranch => ("New Branch", "新建分支") "ctrl-alt-n";
        main::ShowProject => ("Project", "项目文件树");
        main::ShowCommit => ("Commit", "提交");
        main::ShowStashes => ("Stashes", "储藏");
        main::Back => ("Escape / Back", "退出当前视图") "escape";
        main::CloseFile => ("Close Tab", "关闭标签页") "ctrl-f4";
        main::ReviewBack => ("Back", "后退") "ctrl-alt-left";
        main::ReviewForward => ("Forward", "前进") "ctrl-alt-right";
        main::JumpToSource => ("Jump to Source", "跳转到源码") "f4";
        main::GoToDefinition => ("Go to Definition", "跳转到定义") "ctrl-b";
        main::SearchEverywhere => ("Search Everywhere", "随处搜索") "double-shift";
        main::Find => ("Find", "查找") "ctrl-f";
        main::FindInFiles => ("Find in Files", "在文件中查找") "ctrl-shift-f";
        main::Expand => ("Show Diff", "显示差异") "ctrl-d";
        main::NextChange => ("Next Difference", "下一处差异") "f7";
        main::PreviousChange => ("Previous Difference", "上一处差异") "shift-f7";
        main::CopyHash => ("Copy Revision Number", "复制提交哈希") "ctrl-shift-c";
        project::SaveFile => ("Save", "保存") "ctrl-s";
    );
    for &command in GitCommand::ALL {
        catalog.add("Review", command.label(), Box::new(command), &[]);
    }
    #[cfg(windows)]
    {
        use crate::ui::zoom;
        group!("",
            zoom::ZoomIn => ("Zoom In", "放大") "alt-shift-=";
            zoom::ZoomOut => ("Zoom Out", "缩小") "alt-shift--";
            zoom::ResetZoom => ("Reset Zoom", "重置缩放") "alt-shift-0";
        );
    }
    group!("History",
        main::EditCommitMessage => ("Edit Commit Message", "编辑提交消息") "f2";
        main::Older => ("Older Commit", "较早的提交") "down";
        main::Newer => ("Newer Commit", "较新的提交") "up";
        main::ExtendOlder => ("Extend Selection Down", "向下扩展选择") "shift-down";
        main::ExtendNewer => ("Extend Selection Up", "向上扩展选择") "shift-up";
        main::GoParent => ("Go to Parent", "转到父提交") "right";
        main::GoChild => ("Go to Child", "转到子提交") "left";
    );
    group!("Files",
        main::NextFile => ("Next File", "下一个文件") "down";
        main::PreviousFile => ("Previous File", "上一个文件") "up";
        main::Expand => ("Show Diff", "显示差异") "enter";
        main::ToggleLogDirectory => ("Group by Directory", "按目录分组") "ctrl-alt-p";
    );
    group!("BranchPopup", main::RenameBranch => ("Rename Branch", "重命名分支") "f2";);
    group!("ProjectBrowser",
        project::Up => ("Previous Item", "上一项") "up";
        project::Down => ("Next Item", "下一项") "down";
        project::First => ("First Item", "首项") "home";
        project::Last => ("Last Item", "末项") "end";
        project::OpenFile => ("Open File", "打开文件") "enter";
        project::Expand => ("Expand", "展开") "right";
        project::Collapse => ("Collapse", "折叠") "left";
        project::CollapseAll => ("Collapse All", "全部折叠");
        project::NewProjectItem => ("New", "新建") "alt-insert";
        project::CutProjectItems => ("Cut", "剪切") "ctrl-x";
        project::CopyProjectItems => ("Copy", "复制") "ctrl-c";
        project::PasteProjectItems => ("Paste", "粘贴") "ctrl-v";
        project::RenameProjectItem => ("Rename", "重命名") "shift-f6";
        project::CopyProjectItemTo => ("Copy To", "复制到") "f5";
        project::MoveProjectItemTo => ("Move To", "移动到") "f6";
    );
    if plico::project_files::operations::RECYCLE_SUPPORTED {
        group!("ProjectBrowser",
            project::DeleteProjectItems => ("Delete", "删除") "delete";
        );
    }
    group!("CodeEditor",
        gpui::base::input::ToggleLineComment => ("Comment with Line Comment", "切换行注释") "ctrl-/";
        gpui::base::input::Duplicate => ("Duplicate Line or Selection", "复制行或选区") "ctrl-d";
        gpui::base::input::MoveLineUp => ("Move Line Up", "上移行") "alt-shift-up";
        gpui::base::input::MoveLineDown => ("Move Line Down", "下移行") "alt-shift-down";
    );
    group!("ProjectFileTab",
        project::ShowFileHistory => ("Show File History", "显示文件历史");
        project::ToggleLineHistory => ("Annotate", "显示或隐藏行注解");
        project::ShowSelectionHistory => ("Show History for Selection", "显示选区历史");
    );
    group!("LocalChanges",
        local::ShowDiff => ("Show Diff", "显示差异") "ctrl-d";
        local::ActivateRow => ("Open Diff or Toggle Folder", "打开差异或展开折叠目录") "enter";
        local::ToggleInclusion => ("Toggle Inclusion in Commit", "切换提交勾选状态") "space";
        local::NextFile => ("Next Row", "下一行") "down";
        local::PreviousFile => ("Previous Row", "上一行") "up";
        local::TreeLeft => ("Collapse or Select Parent", "折叠或选择父节点") "left";
        local::TreeRight => ("Expand or Select Child", "展开或选择子节点") "right";
        local::Refresh => ("Refresh", "刷新") "ctrl-f5";
        local::Rollback => ("Rollback", "回滚") "ctrl-alt-z";
        local::ToggleDirectory => ("Group by Directory", "按目录分组") "ctrl-alt-p";
    );
    group!("FileHistory",
        history::PreviousRevision => ("Previous Revision", "上一版本") "up";
        history::NextRevision => ("Next Revision", "下一版本") "down";
        history::ExtendPreviousRevision => ("Extend Selection Up", "向上扩展选择") "shift-up";
        history::ExtendNextRevision => ("Extend Selection Down", "向下扩展选择") "shift-down";
    );
    group!("SelectionHistoryWindow",
        main::JumpToSource => ("Jump to Source", "跳转到源码") "f4";
        main::NextChange => ("Next Difference", "下一处差异");
        main::PreviousChange => ("Previous Difference", "上一处差异");
        history::CloseHistory => ("Close History", "关闭历史") "escape";
    );
    group!("StashFiles",
        stash::ShowDiff => ("Show Diff", "显示差异") "enter" "ctrl-d";
        stash::NextFile => ("Next File", "下一个文件") "down";
        stash::PreviousFile => ("Previous File", "上一个文件") "up";
    );
    group!("BranchCompareCommits",
        branch::CommitNext => ("Next Commit", "下一个提交") "down";
        branch::CommitPrevious => ("Previous Commit", "上一个提交") "up";
        branch::CommitExtendNext => ("Extend Selection Down", "向下扩展选择") "shift-down";
        branch::CommitExtendPrevious => ("Extend Selection Up", "向上扩展选择") "shift-up";
    );
    group!("BranchCompareFiles",
        branch::ShowSelectedDiff => ("Show Diff", "显示差异") "enter" "ctrl-d";
        branch::FileNext => ("Next File", "下一个文件") "down";
        branch::FilePrevious => ("Previous File", "上一个文件") "up";
        branch::FileLeft => ("Collapse", "折叠") "left";
        branch::FileRight => ("Expand", "展开") "right";
    );
    group!("VersionCompare",
        compare::ToggleDirectory => ("Group by Directory", "按目录分组") "ctrl-alt-p";
        compare::Activate => ("Open", "打开") "enter";
        compare::Expand => ("Expand", "展开") "right";
        compare::Collapse => ("Collapse", "折叠") "left";
        compare::ShowDiff => ("Show Diff", "显示差异") "ctrl-d";
        compare::Next => ("Next Item", "下一项") "down";
        compare::Previous => ("Previous Item", "上一项") "up";
        compare::ExtendNext => ("Extend Selection Down", "向下扩展选择") "shift-down";
        compare::ExtendPrevious => ("Extend Selection Up", "向上扩展选择") "shift-up";
    );
    group!("PathsFilterMenu",
        paths::PreviousPathItem => ("Previous Path", "上一路径") "up";
        paths::NextPathItem => ("Next Path", "下一路径") "down";
        paths::ChoosePathItem => ("Choose Path", "选择路径") "enter";
    );
    group!("UserFilterMenu",
        users::PreviousUserItem => ("Previous User", "上一用户") "up";
        users::NextUserItem => ("Next User", "下一用户") "down";
        users::ChooseUserItem => ("Choose User", "选择用户") "enter";
    );
    group!("PathChooser",
        path::PreviousPath => ("Previous Path", "上一路径") "up";
        path::NextPath => ("Next Path", "下一路径") "down";
        path::TogglePath => ("Toggle Selection", "切换选择") "space";
        path::ExpandPath => ("Expand", "展开") "right";
        path::CollapsePath => ("Collapse", "折叠") "left";
        path::ToggleExpandedPath => ("Expand or Collapse", "展开或折叠") "enter";
    );
    group!("PushFiles",
        push::ShowFileDiff => ("Show Diff", "显示差异") "enter" "ctrl-d";
    );
    group!("PushDiff",
        main::NextChange => ("Next Difference", "下一处差异") "f7";
        main::PreviousChange => ("Previous Difference", "上一处差异") "shift-f7";
        main::JumpToSource => ("Jump to Source", "跳转到源码");
    );
    group!("RebaseDiff",
        main::NextChange => ("Next Difference", "下一处差异") "f7";
        main::PreviousChange => ("Previous Difference", "上一处差异") "shift-f7";
    );
    group!("PushUpdate",
        update::NextControl => ("Next Control", "下一控件") "tab";
        update::PreviousControl => ("Previous Control", "上一控件") "shift-tab";
        update::ActivateControl => ("Activate Control", "激活控件") "space";
    );
    group!("CommitEditor", crate::editor_dialog::ConfirmEdit => ("Apply Message", "应用提交消息") "ctrl-enter";);
    catalog.local_actions();
    catalog
}
