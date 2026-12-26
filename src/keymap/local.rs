//! Context-local navigation and commands which used to decode raw key events.
//! The intent carried to the target view never depends on the user's new chord.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Action)]
#[action(namespace = review, no_json)]
pub(crate) enum GitCommand {
    Push,
    Update,
    Pull,
    Fetch,
    Unshallow,
    Remotes,
    Reflog,
    Worktrees,
    Tag,
    Clone,
    Init,
}
impl GitCommand {
    pub const ALL: &'static [Self] = &[
        Self::Push,
        Self::Update,
        Self::Pull,
        Self::Fetch,
        Self::Unshallow,
        Self::Remotes,
        Self::Reflog,
        Self::Worktrees,
        Self::Tag,
        Self::Clone,
        Self::Init,
    ];
    pub fn label(self) -> Label {
        match self {
            Self::Push => ("Push", "推送"),
            Self::Update => ("Update Project", "更新项目"),
            Self::Pull => ("Pull", "拉取"),
            Self::Fetch => ("Fetch", "获取"),
            Self::Unshallow => ("Unshallow repository", "获取完整历史"),
            Self::Remotes => ("Git Remotes", "Git 远程仓库"),
            Self::Reflog => ("Reflog", "引用日志"),
            Self::Worktrees => ("Worktrees", "工作树"),
            Self::Tag => ("New Tag…", "新建标签…"),
            Self::Clone => ("Clone Repository…", "克隆仓库…"),
            Self::Init => ("Create Git Repository…", "创建 Git 仓库…"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Action)]
#[action(namespace = review, no_json)]
pub(crate) struct LocalKey {
    pub id: &'static str,
    pub keystroke: Keystroke,
}

impl Catalog {
    fn local(&mut self, scope: &'static str, id: &'static str, name: Label, keys: &[&str]) {
        let keystroke = Keystroke::parse(keys[0]).expect("built-in navigation key");
        self.add(scope, name, Box::new(LocalKey { id, keystroke }), keys);
    }
    pub(super) fn local_actions(&mut self) {
        self.local(
            "KeymapTree",
            "Edit",
            ("Edit Shortcut", "编辑快捷键"),
            &["menu", "shift-f10"],
        );
        self.local(
            "AuthFields",
            "Password",
            ("Focus Password", "聚焦密码框"),
            &["tab"],
        );
        self.local(
            "AuthFields",
            "Username",
            ("Focus Username", "聚焦用户名框"),
            &["shift-tab"],
        );
        for scope in [
            "BranchTree",
            "KeymapTree",
            "ScopeTree",
            "RebaseFiles",
            "FindResults",
            "Worktrees",
            "ScopeList",
            "RebasePlan",
        ] {
            self.local(scope, "Previous", ("Previous Item", "上一项"), &["up"]);
            self.local(scope, "Next", ("Next Item", "下一项"), &["down"]);
            if matches!(
                scope,
                "BranchTree" | "ScopeTree" | "RebaseFiles" | "FindResults" | "KeymapTree"
            ) {
                self.local(scope, "Collapse", ("Collapse", "折叠"), &["left"]);
                self.local(scope, "Expand", ("Expand", "展开"), &["right"]);
            }
            if matches!(
                scope,
                "BranchTree" | "ScopeTree" | "RebaseFiles" | "RebasePlan"
            ) {
                self.local(
                    scope,
                    "ExtendUp",
                    ("Extend Selection Up", "向上扩展选择"),
                    &["shift-up"],
                );
                self.local(
                    scope,
                    "ExtendDown",
                    ("Extend Selection Down", "向下扩展选择"),
                    &["shift-down"],
                );
            }
            if matches!(
                scope,
                "BranchTree" | "ScopeTree" | "RebaseFiles" | "KeymapTree"
            ) {
                self.local(scope, "First", ("First Item", "首项"), &["home"]);
                self.local(scope, "Last", ("Last Item", "末项"), &["end"]);
            }
            if matches!(scope, "BranchTree" | "ScopeTree" | "RebaseFiles") {
                self.local(
                    scope,
                    "ExtendFirst",
                    ("Select to Start", "选择至开头"),
                    &["shift-home"],
                );
                self.local(
                    scope,
                    "ExtendLast",
                    ("Select to End", "选择至末尾"),
                    &["shift-end"],
                );
            }
        }
        self.local(
            "BranchTree",
            "Jump",
            ("Jump to Branch", "跳转到分支"),
            &["alt-f1"],
        );
        self.local(
            "BranchTree",
            "Rename",
            ("Rename Branch", "重命名分支"),
            &["f2"],
        );
        self.local(
            "BranchTree",
            "Filter",
            ("Filter by Branch", "按分支筛选"),
            &["enter"],
        );
        self.local(
            "FindResults",
            "Open",
            ("Open Result", "打开结果"),
            &["enter"],
        );
        self.local(
            "ScopeTree",
            "Toggle",
            ("Toggle Directory", "切换目录展开状态"),
            &["enter"],
        );
        self.local("ScopeList", "New", ("New Scope", "新建范围"), &["insert"]);
        self.local(
            "ScopeList",
            "Duplicate",
            ("Duplicate Scope", "复制范围"),
            &["ctrl-d"],
        );
        self.local(
            "ScopeList",
            "Delete",
            ("Remove Scope", "删除范围"),
            &["delete"],
        );
        self.local(
            "ScopeList",
            "MoveUp",
            ("Move Scope Up", "上移范围"),
            &["alt-up"],
        );
        self.local(
            "ScopeList",
            "MoveDown",
            ("Move Scope Down", "下移范围"),
            &["alt-down"],
        );
        self.local(
            "Worktrees",
            "Remove",
            ("Remove Worktree", "移除工作树"),
            &["delete"],
        );
        self.local("DiffMode", "Split", ("Side by Side", "并排显示"), &["left"]);
        self.local("DiffMode", "Unified", ("Unified", "统一显示"), &["right"]);
        self.local(
            "PullOption",
            "Remove",
            ("Remove Option", "移除选项"),
            &["delete", "backspace"],
        );
        self.local(
            "ContainingBranches",
            "Toggle",
            ("Show or Hide Branches", "显示或隐藏分支"),
            &["enter", "space"],
        );
        self.local(
            "DefinitionPreview",
            "Back",
            ("Back", "后退"),
            &["ctrl-alt-left"],
        );
        self.local(
            "PushUpdate",
            "Left",
            ("Previous Button", "上一按钮"),
            &["left"],
        );
        self.local(
            "PushUpdate",
            "Right",
            ("Next Button", "下一按钮"),
            &["right"],
        );
        self.local("PushUpdate", "Cancel", ("Cancel", "取消"), &["escape"]);
        self.local("PushUpdate", "Confirm", ("Confirm", "确认"), &["enter"]);
        self.local(
            "MergeEditor",
            "Next",
            ("Next Difference", "下一处差异"),
            &["f7"],
        );
        self.local(
            "MergeEditor",
            "Previous",
            ("Previous Difference", "上一处差异"),
            &["shift-f7"],
        );
        self.local("RebasePlan", "Undo", ("Undo", "撤销"), &["ctrl-z"]);
        self.local(
            "RebasePlan",
            "Redo",
            ("Redo", "重做"),
            &["ctrl-shift-z", "ctrl-y"],
        );
        self.local("RebasePlan", "Pick", ("Pick", "选用提交"), &["alt-p"]);
        self.local("RebasePlan", "Edit", ("Edit", "编辑提交"), &["alt-e"]);
        self.local("RebasePlan", "Drop", ("Drop", "丢弃提交"), &["alt-d"]);
        self.local("RebasePlan", "Squash", ("Squash", "合并提交"), &["alt-s"]);
        self.local("RebasePlan", "Fixup", ("Fixup", "修正提交"), &["alt-f"]);
        self.local(
            "RebasePlan",
            "Reword",
            ("Reword", "修改提交消息"),
            &["f2", "alt-r"],
        );
        self.local(
            "RebasePlan",
            "CancelDrag",
            ("Cancel Drag", "取消拖动"),
            &["escape"],
        );
        self.local(
            "RebaseMessage",
            "Dismiss",
            ("Cancel Message Edit", "取消编辑提交消息"),
            &["escape"],
        );
        self.local(
            "RebaseMessage",
            "Apply",
            ("Apply Message", "应用提交消息"),
            &["ctrl-enter"],
        );
        for scope in ["PathsFilterEditor", "UserFilterEditor"] {
            self.local(
                scope,
                "Confirm",
                ("Apply Filter", "应用筛选"),
                &["ctrl-enter"],
            );
            self.local(scope, "Cancel", ("Cancel Filter", "取消筛选"), &["escape"]);
        }
        self.local(
            "SearchPanel",
            "Results",
            ("Open in Find Window", "在查找窗口中打开"),
            &["ctrl-enter"],
        );
    }
}
