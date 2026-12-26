# 发布流程

main提交和PR自动执行核心测试及Windows release构建，产物保留14天。
发布时更新Cargo.toml、Cargo.lock中plico版本和Windows产品版本，添加
`docs/releases/v<版本>.md`，提交并等待构建通过，再推送同名v标签。
标签、Cargo 包版本及 Windows 的 FileVersion 和 ProductVersion 必须一致。推送标签前先用
Python 3.11 或更高版本运行 `python scripts/package-windows.py --release dist/Plico-<版本>-windows-x64.zip`。
本地发布验收使用 `--release` 检查对应版本的发布说明。普通开发包可省略该参数和发布说明，
仍需核对主程序的版本。打包时使用新路径，已有 ZIP 或同名校验文件都会阻止打包。
ZIP 内的版本目录、README 和 manifest.json 都取自包版本。核对程序与两个辅助程序的哈希、
依赖许可及对应的发布说明，完整解压到空目录后再测试。

只有标签构建会创建 GitHub 草稿，包含 ZIP 与 SHA-256。带预发布标识的版本（如
`v0.1.0-preview.16` 或 `v0.1.0-rc.2`）勾选预发布，正式版本（如 `v0.1.0`）不勾选。
下载草稿中的包，在 Windows 检查启动、打开仓库、Diff 和编辑保存，通过验收后人工发布。
不覆盖已发布标签或附件，修复使用新版本号。

构建/测试任务只读仓库，只有标签发布任务拥有contents:write；没有自定义访问令牌。
自动化构建不能替代Windows桌面人工验收。Actions页面可手动触发构建。
