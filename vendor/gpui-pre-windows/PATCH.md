Upstream: gpui-pre-windows 0.3.9 (crates.io), Zed snapshot 93d7456.

Plico exposes `set_ui_zoom` in src/gpui_windows.rs and src/window.rs. A weak lookup by GPUI window ID connects each window to its native client state. src/events.rs composes monitor DPI and app zoom for rendering, pointer and IME coordinates, while window placement and minimum tracking size use monitor DPI alone. Zoom changes preserve the physical client size. When rebasing, verify keyboard input, hit testing and moving a zoomed window between displays.

build.rs, src/directx_renderer.rs, src/shaders.hlsl and the added compile-shaders.ps1 differ from upstream. The patch supports WSL-to-Windows Release builds by invoking Windows D3DCompiler through PowerShell and generating the shader byte arrays that upstream's Windows-host-only build script produces. The native Windows build path is preserved.

The renderer grows path resolve/MSAA surfaces from 1×1 in 128-pixel buckets around the clipped batch, with a one-pixel sampling border. Resize resets them. Both shader stages bind b1 for the integral device-pixel origin. Rasterization and texture lookup use local coordinates, while clipping and gradient evaluation retain screen coordinates and 4× MSAA. Check narrow graphs and off-centre diff connectors at different window sizes when rebasing.

In src/window.rs, WM_DESTROY revokes the OLE drop target while the HWND is valid. This releases the window reference held by the drop target. A pending close waiting for a dialog must skip an already destroyed HWND. Verify native and programmatic closes and repeated secondary-window creation.

Keep upstream LICENSE files. GPUI_POWERSHELL can override the default Windows PowerShell executable path. Debug Windows cross-builds are not supported by this patch because upstream debug rendering uses host source-file paths at runtime.
