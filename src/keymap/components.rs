//! Keep toolkit action instances (including Enter's secondary/shift flags).
//! Rebuilding from action type alone would lose those parameters.
use super::*;

impl Catalog {
    pub(super) fn component(&mut self, scope: String, binding: &KeyBinding) {
        let shortcut = binding
            .keystrokes()
            .iter()
            .map(|k| k.unparse())
            .collect::<Vec<_>>()
            .join(" ");
        let action = binding.action();
        if let Some(e) = self
            .entries
            .iter_mut()
            .find(|e| e.scope == scope && e.action.partial_eq(action))
        {
            if !e.defaults.contains(&shortcut) {
                e.defaults.push(shortcut);
            }
            return;
        }
        let mut id = format!("{scope}/{}", action.name());
        let mut name = action.name().rsplit("::").next().unwrap();
        if let Some(enter) = action
            .as_any()
            .downcast_ref::<gpui::component::input::Enter>()
        {
            if enter.secondary {
                id.push_str(".secondary");
                name = "SecondaryEnter";
            } else if enter.shift {
                id.push_str(".shift");
                name = "ShiftEnter";
            }
        } else if action
            .as_any()
            .downcast_ref::<gpui::base::actions::Confirm>()
            .is_some_and(|c| c.secondary)
        {
            id.push_str(".secondary");
            name = "SecondaryConfirm";
        }
        self.entries.push(Entry {
            id,
            scope,
            name: label(name),
            action: action.boxed_clone(),
            predicate: binding.predicate(),
            defaults: vec![shortcut],
        });
    }
}

pub(super) fn group(scope: &str) -> Label {
    match scope {
        "" => ("Zoom", "缩放"),
        "Review" => ("Main Menu", "主菜单"),
        "Root" => ("Window", "窗口"),
        "History" => ("Git Log", "Git 日志"),
        "Files" => ("Log Files", "日志文件列表"),
        "Input" | "CodeEditor" => ("Editor Actions", "编辑器操作"),
        "ProjectBrowser" => ("Project", "项目文件树"),
        "KeymapTree" => ("Keymap Tree", "快捷键树"),
        "ProjectFileTab" => ("Source Files", "源文件"),
        "LocalChanges" => ("Local Changes", "本地更改"),
        "FileHistory" => ("File History", "文件历史"),
        "SelectionHistoryWindow" => ("Selection History", "选区历史"),
        "BranchPopup" => ("Branches and Tags", "分支和标签"),
        "BranchTree" => ("Branch Tree", "分支树"),
        "StashFiles" => ("Stashes", "储藏"),
        "BranchCompareCommits" => ("Compare Branches · Commits", "比较分支 · 提交"),
        "BranchCompareFiles" => ("Compare Branches · Files", "比较分支 · 文件"),
        "VersionCompare" => ("Compare Versions", "比较版本"),
        "PathsFilterMenu" | "PathsFilterEditor" => ("Paths Filter", "路径筛选"),
        "UserFilterMenu" | "UserFilterEditor" => ("User Filter", "用户筛选"),
        "PathChooser" => ("Select Paths", "选择路径"),
        "PushFiles" => ("Push · Files", "推送 · 文件"),
        "PushDiff" => ("Push · Diff", "推送 · 差异"),
        "PushUpdate" => ("Update after Push", "推送后更新"),
        "Diff" => ("Diff", "差异"),
        "DiffMode" => ("Diff Viewer", "差异查看器"),
        "TextView" => ("Read-only Text", "只读文本"),
        "PopupMenu" => ("Popup Menus", "弹出菜单"),
        "List" => ("Diff File Picker", "差异文件选择器"),
        "Popover" => ("Popovers", "弹出面板"),
        "DatePicker" => ("Date Picker", "日期选择器"),
        "Dialog" => ("Dialogs", "对话框"),
        "CommitEditor" => ("Git Message Editor", "Git 消息编辑器"),
        "AuthFields" => ("Git Credentials", "Git 凭据"),
        "Worktrees" => ("Worktrees", "工作树"),
        "SearchPanel" => ("Find in Files", "在文件中查找"),
        "FindResults" => ("Find Results", "查找结果"),
        "ScopeList" => ("Search Scopes", "搜索范围"),
        "ScopeTree" => ("Search Scope Tree", "搜索目录树"),
        "RebasePlan" | "RebaseMessage" => ("Interactive Rebase", "交互式变基"),
        "RebaseFiles" => ("Rebase · Files", "变基 · 文件"),
        "RebaseDiff" => ("Rebase · Diff", "变基 · 差异"),
        "MergeEditor" => ("Merge Editor", "合并编辑器"),
        "PullOption" => ("Pull Options", "拉取选项"),
        "DefinitionPreview" => ("Definition Preview", "定义预览"),
        "ContainingBranches" => ("Containing Branches", "包含此提交的分支"),
        _ => ("Other", "其他"),
    }
}

// Scope containment, not just action IDs or identical key strings, determines
// whether two bindings could be eligible on one dispatch path.
pub(super) fn overlap(a: &str, b: &str) -> bool {
    if a == b || a.is_empty() || b.is_empty() || a == "Root" || b == "Root" {
        return true;
    }
    fn contains(parent: &str, child: &str) -> bool {
        match parent {
            "Review" => !matches!(
                child,
                "Dialog"
                    | "DatePicker"
                    | "KeymapTree"
                    | "CommitEditor"
                    | "AuthFields"
                    | "SelectionHistoryWindow"
                    | "PushUpdate"
                    | "PushDiff"
                    | "PushFiles"
                    | "RebasePlan"
                    | "RebaseFiles"
                    | "RebaseMessage"
                    | "RebaseDiff"
                    | "MergeEditor"
                    | "PullOption"
                    | "SearchPanel"
                    | "ScopeTree"
                    | "ScopeList"
                    | "DefinitionPreview"
                    | "PathChooser"
            ),
            "Dialog" => matches!(
                child,
                "PopupMenu"
                    | "Popover"
                    | "List"
                    | "DatePicker"
                    | "KeymapTree"
                    | "CommitEditor"
                    | "AuthFields"
                    | "Input"
                    | "TextView"
                    | "Diff"
                    | "PushUpdate"
                    | "PushFiles"
                    | "PushDiff"
                    | "RebasePlan"
                    | "RebaseFiles"
                    | "RebaseMessage"
                    | "RebaseDiff"
                    | "MergeEditor"
                    | "PullOption"
                    | "SearchPanel"
                    | "ScopeTree"
                    | "ScopeList"
                    | "DefinitionPreview"
                    | "PathChooser"
            ),
            "Popover" => matches!(
                child,
                "PathsFilterMenu"
                    | "UserFilterMenu"
                    | "PathsFilterEditor"
                    | "UserFilterEditor"
                    | "BranchPopup"
                    | "List"
                    | "PushDiff"
                    | "RebaseDiff"
            ),
            "List" => matches!(child, "PushDiff" | "RebaseDiff" | "Input"),
            "ProjectFileTab" | "SelectionHistoryWindow" => {
                matches!(
                    child,
                    "FileHistory" | "Input" | "CodeEditor" | "Diff" | "DiffMode"
                )
            }
            "Input" => matches!(
                child,
                "CodeEditor"
                    | "BranchPopup"
                    | "Popover"
                    | "CommitEditor"
                    | "AuthFields"
                    | "SearchPanel"
                    | "PathsFilterEditor"
                    | "UserFilterEditor"
                    | "LocalChanges"
                    | "RebaseMessage"
                    | "DefinitionPreview"
                    | "MergeEditor"
                    | "RebaseDiff"
                    | "PushDiff"
                    | "Diff"
            ),
            "Diff" => matches!(
                child,
                "CodeEditor" | "PushDiff" | "RebaseDiff" | "MergeEditor" | "FileHistory"
            ),
            _ => false,
        }
    }
    contains(a, b) || contains(b, a)
}

fn label(name: &'static str) -> Label {
    match name {
        "Backspace" => ("Backspace", "退格"),
        "Delete" => ("Delete", "删除"),
        "DeleteToPreviousWordStart" => ("Delete to Previous Word", "删除至上一单词"),
        "DeleteToNextWordEnd" => ("Delete to Next Word", "删除至下一单词"),
        "Enter" => ("Enter", "回车"),
        "ShiftEnter" => ("Insert Line Break", "插入换行"),
        "SecondaryEnter" => ("Confirm Input", "确认输入"),
        "SecondaryConfirm" => ("Alternate Confirm", "辅助确认"),
        "Tab" => ("Focus Next Control", "聚焦下一控件"),
        "TabPrev" => ("Focus Previous Control", "聚焦上一控件"),
        "Escape" => ("Escape", "退出编辑"),
        "MoveUp" | "ScrollUp" => ("Move Up", "向上移动"),
        "MoveDown" | "ScrollDown" => ("Move Down", "向下移动"),
        "MoveLeft" | "ScrollLeft" => ("Move Left", "向左移动"),
        "MoveRight" | "ScrollRight" => ("Move Right", "向右移动"),
        "MovePageUp" | "PageUp" => ("Page Up", "向上翻页"),
        "MovePageDown" | "PageDown" => ("Page Down", "向下翻页"),
        "IndentInline" => ("Tab", "制表符"),
        "OutdentInline" => ("Back Tab", "反向制表"),
        "Indent" => ("Indent", "增加缩进"),
        "Outdent" => ("Unindent", "减少缩进"),
        "SelectLeft" => ("Select Left", "向左选择"),
        "SelectRight" => ("Select Right", "向右选择"),
        "SelectUp" | "ExtendUp" => ("Select Up", "向上选择"),
        "SelectDown" | "ExtendDown" => ("Select Down", "向下选择"),
        "AddCursorAbove" => ("Add Cursor Above", "在上方添加光标"),
        "AddCursorBelow" => ("Add Cursor Below", "在下方添加光标"),
        "MoveHome" => ("Move to Line Start", "移动到行首"),
        "MoveEnd" => ("Move to Line End", "移动到行尾"),
        "MoveToStart" | "First" => ("Move to Start", "移动到开头"),
        "MoveToEnd" | "Last" => ("Move to End", "移动到末尾"),
        "SelectToStart" => ("Select to Start", "选择至开头"),
        "SelectToEnd" => ("Select to End", "选择至末尾"),
        "SelectToStartOfLine" => ("Select to Line Start", "选择至行首"),
        "SelectToEndOfLine" => ("Select to Line End", "选择至行尾"),
        "SelectToPreviousWordStart" => ("Select Previous Word", "选择上一单词"),
        "SelectToNextWordEnd" => ("Select Next Word", "选择下一单词"),
        "MoveToPreviousWord" => ("Move to Previous Word", "移动到上一单词"),
        "MoveToNextWord" => ("Move to Next Word", "移动到下一单词"),
        "ToggleCodeActions" => ("Toggle Code Actions", "切换代码操作"),
        "SelectAll" => ("Select All", "全选"),
        "Copy" => ("Copy", "复制"),
        "Cut" => ("Cut", "剪切"),
        "Paste" => ("Paste", "粘贴"),
        "Undo" => ("Undo", "撤销"),
        "Redo" => ("Redo", "重做"),
        "Search" => ("Find", "查找"),
        "Replace" => ("Replace", "替换"),
        "Confirm" => ("Confirm", "确认"),
        "Cancel" => ("Cancel", "取消"),
        _ => (name, name),
    }
}
