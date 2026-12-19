# 状态所有权与生命周期

领域术语见 [CONTEXT.md](../CONTEXT.md)。核心模块负责 Git、状态判定和恢复。视图收集意图、路由事件和展示结果。任务身份、取消和结果接纳由同一模块维护。不同查询的生命周期不同，按真实调用关系划分职责。

## 工作区与共享文档

- `worktree_events::Schedule` 分开处理文件事件、打开文档的周期检查和仓库补偿。命中路径立即检查，连续事件不推迟文档的两秒兜底。仓库补偿仅在需要时启用。区分 refs、index、浅克隆边界、对象解释、配置、忽略规则和项目成员变化，监听目标变化后重新绑定。
- `changes_refresh::ChangesRefresh` 持有加载器、取消令牌、当前查询与合并后的待处理请求。慢查询延迟 300 ms 显示反馈。若缺少基线、距上次全量读取至少 30 秒或显示忽略项，下次有失效请求时执行全量读取，不能据此增加空闲轮询。LocalView 保有树、勾选、草稿与写操作。可继续浏览旧快照，执行写操作须复验。路径菜单固定点击时的目标，不能随树重排换对象。
- `Documents::observe_disk` 只检查命中或到期的文档。共享文档保护未保存内容，拒绝迟到结果。`save_all` 返回持有参与文档的 `SaveBatch`，调用方只处理 Saving、Ready 和 Blocked。Review 负责等待、窗口回调及操作锁，弱引用避免环。

## Log 与分支弹窗

- `ui::log_query::Query` 统一管理 History、Details、Navigation 的请求身份、任务、取消和忙碌状态。仅在 finish 成功后接纳结果或错误。重复完成不能清除新请求的加载状态。已完成身份可供相邻提交菜单核对，新请求或取消使其失效。销毁时取消 Git，界面清理由 Review 负责。
- `ui::log_display::Display` 同时发布提交、仓库身份、各根 HEAD、固定 Scope、分页位置和图投影。计数与是否加载完毕取自当前页面。多仓库按各根下一条记录归并，不能对全部提交按时间重排而破坏拓扑。重投影时复验模型身份。主仓库 Snapshot 不重复保存已移交的提交元数据。Review 保留用户过滤、选择、焦点及视口。
- `ui::repository_popup::session::Session` 把加载票据绑定到项目和代次。关闭、切换项目或成员失效时取消。搜索延迟 100 ms，键盘激活前应用输入。收藏使用独立代次和乐观更新，失败回滚。关闭弹窗不撤销已发起的保存，迟到回调不能污染新项目。

## 操作、对话框与恢复

- `active_operation` 和 `ui::operation` 持有操作生命周期、取消与文档锁。`ui::git_interaction::Session` 绑定操作 ID、窗口弱引用、授权 Git 目录、请求和所属弹窗。后台读取前后复验身份。取消后保留所有权至工作线程返回，旧完成不得关闭新操作的认证、编辑或变基弹窗。
- `commit_operation::Report::status` 决定成功与失败优先级。`commit_feedback::from_report` 先保留 index 恢复、记录清理和仓库状态错误，再追加最后步骤输出，按 32,000 个 Unicode 字符限制并标记截断。视图只展示结果并在成功后清理草稿。
- `project_sequence::Workflow` 管理多仓库 Cherry-pick／Revert 的普通路径与保存路径、继续及空提交。`SavedResults::resumable` 检查保存失败与恢复是否已尝试，Workflow 还排除取消和没有停止操作的状态。按原 Git 目录、精确 stash ID 和共享锁逆序恢复，禁止二次恢复。原冲突窗口关闭后丢弃流程，不凭单仓库磁盘状态继续其他仓库。

## 查询成本与证据

同一只读阶段可共享快照，取得写锁、Fetch 之后及真正写入前保留必要复验。状态失效按消费者和根传播。保留进程树取消、后代清理和输出上限。Push 按明确 OID 批量读取 name-status，保留 rename、combined merge 和浅克隆边界，不能用两个端点的差异代替聚合。上游来源和映射见 [Rebased 操作对照](REBASED-REFERENCE.md#fetch--update--push-速度对照2026-10-29)。

`PLICO_PERF_TRACE` 默认关闭。指定新 JSONL 文件可记录请求、排队、进程及耗时，限制 16 MiB，不输出仓库路径、命令参数、正文和错误文本。线程内 scope 不自动跨异步或工作线程。输出读取与进程执行可重叠，不能相加。用 `examples/performance_audit.rs` 分别测无 Trace2 的核心时间和有追踪的命令数。

2026-10-29 的 Windows 对照使用 Git 2.56.0.windows.3、本地 bare remote、50 提交和 200 个文件。Plico preview.13 到优化构建，空 Fetch 顶层 Git 命令从 39–40 次降至 12 次，20 提交 Push 预览从 47 次降至 27 次。原始 Trace2 与原生截图位于本机 `artifacts/speed-audit-20261029/`，按 rebased、plico、optimized 前缀区分。查询簇可能含轮询，不能据此推算界面延迟。完整方法与截图清单保留在 Git 提交 `1a2d98f` 的同期性能审计中。
