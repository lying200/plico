# Plico 测试方法

从改动可能破坏的行为选测试。先用能复现问题的最小用例，再按影响范围扩大回归。项目的实机对照要求见 [AGENTS.md](../AGENTS.md)，工具安装、隔离细节和专项命令见[贡献规范](CONTRIBUTING.md)。

## 从仓库根目录运行

Windows 客户端优先用原生 PowerShell、项目锁定的 Rust MSVC 工具链、Windows SDK 和 LLVM（PATH 可找到 `llvm-rc`）。先运行 `doctor` 核对 Git、Cargo、Rust 和 nextest 的路径及版本，确认 host 为 `x86_64-pc-windows-msvc`。它不检查编译、链接或图形设备。涉及这些环节时再运行 `cargo build --locked --bin plico` 并验证实际启动。

```powershell
cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- doctor
```

下列命令按需选用。每条执行后检查退出码，记录失败的命令和用例。过滤器应命中预期测试，跳过的用例不计入通过数。

| 改动范围 | 回归选择 |
| --- | --- |
| Git、文件、辅助进程或核心逻辑 | 从受影响的集成测试或函数开始，再跑 `core` 和独立的文档测试。Windows 凭据、网络和进程树另按贡献规范做原生专项。 |
| 界面交互、状态或异步加载 | 用 `desktop -E` 定向验证实际入口。下面的示例分别覆盖真实指针事件、请求替换和主题样式。 |
| Tab、编辑器、焦点或共享文档生命周期 | 完整运行 `desktop` 和 `navigation`。前者保留调试断言，后者单独验证关闭调试断言时的跨文件导航。 |
| 测试启动、隔离或日志处理 | 运行启动器自身测试，再选含 Git 子进程的真实用例。检查失败退出、错误输出和失败目录留存。 |

```powershell
cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- core --test project_files
cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- core
cargo test --locked --no-default-features --doc

cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- desktop -E 'test(toolbar_difference_buttons_can_cross_file_boundary) | test(replacement_cancels_old_work_and_rejects_late_completion) | test(inline_code_uses_the_current_theme_code_surface)'
cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- desktop
cargo run --locked --manifest-path tools/test-runner/Cargo.toml -- navigation

cargo test --locked --manifest-path tools/test-runner/Cargo.toml
```

### Windows 后台运行与隔离

- 在已有终端直接运行 Cargo。正式程序保留 GUI 子系统，测试 EXE 应继承控制台。套用旧补丁后重新检查 `src/main.rs` 的 `not(test)` 和实际测试 EXE 的 PE 子系统（`WINDOWS_CUI`）。旧的 GUI 测试二进制可能让每次 Git 调用都弹窗。
- 后台脚本、编译器和测试子进程用 `ProcessStartInfo` 的 `UseShellExecute = false`、`CreateNoWindow = true`，并发读取 stdout、stderr，保留退出码。若用 PowerShell 的 `Start-Process` 启动后台任务，加 `-WindowStyle Hidden`，用 `-Wait -PassThru` 检查 `ExitCode`，分开保存两路日志。重定向本身不能防止闪窗。排查时结合 `GetConsoleProcessList` 采样与 `EVENT_OBJECT_SHOW` 窗口事件，按进程树核对来源。
- 为进程退出和管道读完分别设置超时。若父进程已退出但日志仍不结束，检查本次测试的后代是否挂起或仍持有写端。先核实进程树、启动时间和临时仓库路径，再清理自建进程，不能按进程名批量结束。
- Rebased 实机操作用独立 Windows 桌面，先确认测试窗口所属进程和桌面，防止单实例转发到用户桌面。若复用了用户窗口，停止操作并记录阻塞。保留用户终端和应用。

真实 Git 用例在隔离入口下使用独立临时仓库，写操作只连本地 bare remote。避免在测试线程内修改进程环境、访问真实账号或使用用户全局配置。隔离入口不阻断网络和系统凭据 API。

**证据。** 从 `Results:` 找到 `artifacts/test-runs/<id>/`。核对 `environment.txt`、各阶段的 `*-stdout.log`、`*-stderr.log`、`*-status.txt` 及 `default/*.xml`。失败时先看 `cases/*.txt` 指向的隔离目录。若编译或启动提前失败，保留原始错误并注明哪些测试未执行。

在多个工作树间切换时，确认 `Results:` 位于本次要测的仓库。测试启动器会在编译时记录源码目录，共享构建缓存可能复用另一份检出的启动器。可在 `cargo run` 的 `--` 前加 `--target-dir ./artifacts/test-runner`，让各工作树单独构建启动器。

## GPUI 交互与异步回归

优先用 GPUI 事件测试反复验证交互。把系统输入、可见性和平台差异留给实机验收，滚动由用户手测。

1. **走真实入口。** 挂载视图并完成布局，确认目标可见且启用。按当前边界定位，依次移动、按下、释放。键盘场景先确认焦点，再用 `cx.simulate_keystrokes(...)`。直接调用处理函数会漏掉命中、按下和焦点转移。参考 [Diff 工具栏](../src/diff_tab.rs) 的 `toolbar_difference_buttons_can_cross_file_boundary` 和[分支比较](../src/ui/branch_compare.rs) 的键盘测试。
2. **等可观察的状态。** 让测试执行器运行到空闲，定时器用可控时钟推进。真实后台工作用有截止时间的条件等待，超时输出当前阶段、选中项和加载状态。动画结束后重新读取控件位置。固定休眠不能证明数据已到达。
3. **检查用户看到的结果。** 打开时核对内容、选中项和焦点，关闭时核对控件消失、草稿释放及焦点去向。加载期间移走焦点，完成后不得抢回。参考 `cross_file_navigation_retains_editor_focus_after_loading`。
4. **验证无输入刷新。** 从另一个进程修改临时仓库中的文件或创建提交。不要点击、移动鼠标或切换焦点，等待[仓库观察](../src/ui/auto_refresh.rs)触发正常更新。记录变更前、事件到达、自然重绘后的内容。不要主动刷新或强制绘帧来证明自动重绘。
5. **让旧请求迟到。** 挂起 A，切换到 B，分别在 B 加载中和 B 完成后交付 A 的成功或错误。核对 A 已取消，旧结果不能结束 B 的加载、改写选中项或覆盖详情。再验证关闭、取消和失败后能否重试。参考[查询身份](../src/ui/log_query.rs)、[选择与详情](../src/ui/log_selection.rs)及[旧操作完成时的弹窗保护](../src/ui/git_interaction.rs)。

## Windows 隐藏窗口与像素检查

这是编写专项测试的方法。仓库的 `desktop` 使用 GPUI 测试平台，不会自动启动 DirectX 窗口或输出 PNG。需要像素证据时，在隔离副本里使用仅测试启用的 Windows 渲染支持，复用现有 `desktop-tests` 和锁定的 `gpui-pre-windows` 的 `test-support`。不要把专用入口编入正式程序。

- 在子进程启动前隔离 HOME、USERPROFILE、应用数据、临时目录和 Git 配置。为每个主题创建独立进程、临时仓库与输出目录。复用正式初始化、资源、字体和视图，设置 `WindowOptions` 的 `show: false`、`focus: false`，各阶段断言 `!w.is_window_active()`。
- 等首批提交和齿轮出现后，按[标题栏](../src/ui/chrome.rs)与[设置面板](../src/ui/settings.rs)的 ID 取当前帧中心。下例是测试代码片段，`w` 是已布局的 GPUI 窗口。

```rust
let id = "settings";
let target = gpui_kit::base::test_support::find(w, &[], &id.into()).expect("missing button");
assert!(target.visible() && target.disabled() != Some(true));
let position = target.bounds().center();
```

向该窗口用 `dispatch_event` 派发同一位置的 `MouseMoveEvent`、左键 `MouseDownEvent` 和 `MouseUpEvent`（`click_count: 1`，通过 `to_platform_input()` 转换）。等待 `settings_open` 为真且 `settings-ok`、`close-settings` 都出现。待弹窗稳定，重新定位 `close-settings` 并点击，断言面板关闭、两个按钮消失、草稿清空且齿轮仍在。

在操作前、打开后、关闭后分别用 `w.render_to_image()` 从 [DirectX 渲染器](../vendor/gpui-pre-windows/src/directx_renderer.rs) 读回，保存到 `artifacts/native-ui/<用例与主题>/` 下的 `before.png`、`open.png`、`closed.png`。记录缩放和实际像素尺寸，打开图片确认内容可读，在同尺寸下比较目标区域与区域外的变化。强制绘帧适合检查布局和颜色，不能证明无输入时会自然重绘。

**主题示例。** 在深、浅主题分别加载含两行行内代码和一个围栏代码块的 README。先用 [Markdown 样式测试](../src/markdown_preview.rs) 核对前景色与背景继承，再等 `markdown-reload` 出现和预览内容绘制完成，检查三处底色、字色对比和无关区域。直接用 `open_project_file` 只覆盖打开后的预览。文件树点击、运行中切换主题或不同 DPI 需另测。隐藏窗口结果不能替代原生 Rebased 实机对照和 Plico 可见窗口验收。

## WSL 读取性能对照

仅在改动涉及 WSL 访问或连接复用时使用。三条路径指向同一份 WSL 原生 Linux 文件系统里的临时仓库和同一索引。对照 Windows 经 UNC 直接读取、每次启动 `wsl.exe`、复用已连接的 WSL 进程。统一 Git 参数、配置和工作区状态，记录 Git 版本、文件数、历史规模及脏文件分布。

1. 先核对退出码、响应长度和 SHA-256。目录清单统一排序、路径表示和时间精度。差异未解释前不比较快慢。
2. 从 Windows 发起请求计到收齐响应。单列建立连接、首次请求和暖态复用，轮换执行顺序，保留原始样本、轮数和中位数。注明是否含解析、渲染、子进程退出及结果缓存。不要为模拟冷启动重启用户的 WSL。
3. 验证连接复用时，覆盖取消、超时、断连、重连和旧响应隔离。重复启动、关闭后检查自建子进程、管道、句柄与内存是否回落，注明采样范围和资源上限。独立代理的基准只证明该访问路径，产品接入后还需从 Plico 的真实入口验证结果与恢复。
