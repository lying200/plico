#requires -Version 7.2
# Run with pwsh -NoProfile -File .\tools\test-wsl.ps1 -Distro legion-wsl
# Add -NoTrust to exercise Linux discovery and observation with host Git refusing the UNC roots.
[CmdletBinding()]
param(
    [ValidatePattern('^[a-zA-Z0-9_][a-zA-Z0-9_.-]*\z')]
    [string]$Distro = 'legion-wsl',
    [switch]$NoTrust,
    [Parameter(DontShow)]
    [ValidatePattern('^[0-9a-f]{32}\z')]
    [string]$WorkerId
)

$ErrorActionPreference = 'Stop'
if (-not $IsWindows) { throw 'This test runs on Windows with a WSL distribution.' }
$root = Split-Path -Parent $PSScriptRoot
$runId = if ($WorkerId) { $WorkerId } else { [guid]::NewGuid().ToString('N') }
$log = Join-Path $root "artifacts/wsl-live/$runId.log"

if (-not $WorkerId) {
    # The worker and its descendants use a private desktop, never switched to.
    # Retain the desktop and process handles until the worker has cleaned up.
    [IO.Directory]::CreateDirectory((Split-Path -Parent $log)) | Out-Null
    Write-Host "Log: $log"
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;
public static class PlicoWslDesktop {
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct Startup {
        public int size;
        public string reserved, desktop, title;
        public int x, y, width, height, cols, rows, fill, flags;
        public short show, bytes;
        public IntPtr data, input, output, error;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct ProcessInfo { public IntPtr process, thread; public int pid, tid; }
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr CreateDesktop(string name, IntPtr device, IntPtr mode,
        uint flags, uint access, IntPtr security);
    [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr handle);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern bool CreateProcess(string app, StringBuilder cmd, IntPtr p, IntPtr t,
        bool inherit, uint flags, IntPtr env, string cwd, ref Startup si, out ProcessInfo pi);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint millis);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern bool GetExitCodeProcess(IntPtr handle, out int code);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);

    public static int Run(string exe, string script, string cwd, string distro, string id, bool noTrust) {
        var si = new Startup { size = Marshal.SizeOf<Startup>(), desktop = "PlicoWsl" + id };
        var zero = IntPtr.Zero;
        var desk = CreateDesktop(si.desktop, zero, zero, 0, 0x1ff, zero);
        if (desk == zero) throw new Win32Exception();
        try {
            var cmd = new StringBuilder("\"" + exe + "\" -NoProfile -NonInteractive -File \"" +
                script + "\" -Distro " + distro + " -WorkerId " + id + (noTrust ? " -NoTrust" : ""));
            const uint CREATE_NO_WINDOW = 0x08000000;
            if (!CreateProcess(exe, cmd, zero, zero, false, CREATE_NO_WINDOW, zero, cwd,
                               ref si, out var pi)) throw new Win32Exception();
            CloseHandle(pi.thread);
            try {
                if (WaitForSingleObject(pi.process, uint.MaxValue) != 0 ||
                    !GetExitCodeProcess(pi.process, out var code)) throw new Win32Exception();
                return code;
            } finally { CloseHandle(pi.process); }
        } finally { CloseDesktop(desk); }
    }
}
'@
    $result = [PlicoWslDesktop]::Run(
        (Join-Path $PSHOME 'pwsh.exe'), $PSCommandPath, $root, $Distro, $runId, $NoTrust.IsPresent)
    if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Encoding utf8 }
    if ($result -ne 0) { throw "WSL live test failed ($result). See $log" }
    return
}

function New-TestProcessInfo([string]$Program, [string[]]$Arguments) {
    $info = [Diagnostics.ProcessStartInfo]::new($Program)
    $info.WorkingDirectory = $root
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = [Text.Encoding]::UTF8
    $info.StandardErrorEncoding = [Text.Encoding]::UTF8
    foreach ($arg in $Arguments) { $info.ArgumentList.Add($arg) }
    foreach ($key in @($info.Environment.Keys)) {
        if ($key -like 'GIT_*' -or $key -in 'WSLENV', 'PLICO_WSL_EXIT_CHILD') {
            $info.Environment.Remove($key) | Out-Null
        }
    }
    return $info
}

function Write-TestLog([string]$Text) {
    [IO.File]::AppendAllText($log, $Text + [Environment]::NewLine)
}

function Get-TestExecutable {
    # Resolve the exact libtest artifact, including custom CARGO_TARGET_DIR.
    $cargo = New-TestProcessInfo ((Get-Command cargo.exe).Source) @(
        'test', '--locked', '--no-default-features', '--lib', '--no-run',
        '--message-format=json-render-diagnostics'
    )
    $cargo.Environment['GIT_CONFIG_NOSYSTEM'] = '1'
    $cargo.Environment['GIT_CONFIG_GLOBAL'] = 'NUL'
    $build = [Diagnostics.Process]::Start($cargo)
    try {
        $build.StandardInput.Close()
        $stderr = $build.StandardError.ReadToEndAsync()
        $executables = @(
            while ($null -ne ($line = $build.StandardOutput.ReadLine())) {
                if ($line -notmatch '"executable":"') { continue }
                $artifact = $line | ConvertFrom-Json
                if ($artifact.reason -eq 'compiler-artifact' -and $artifact.profile.test -and
                    $artifact.target.name -eq 'plico' -and $artifact.target.kind -contains 'lib') {
                    $artifact.executable
                }
            }
        )
        $build.WaitForExit()
        Write-TestLog ($stderr.GetAwaiter().GetResult())
        if ($build.ExitCode -ne 0 -or $executables.Count -ne 1) {
            throw "Cargo exited $($build.ExitCode), found $($executables.Count) test executables."
        }
    } finally {
        $build.Dispose()
    }
    $exe = $executables[0]
    $reader = [IO.BinaryReader]::new([IO.File]::OpenRead($exe))
    try {
        if ($reader.ReadUInt16() -ne 0x5a4d) { throw "Invalid MZ header: $exe" }
        $reader.BaseStream.Position = 0x3c
        $pe = $reader.ReadUInt32()
        $reader.BaseStream.Position = $pe
        if ($reader.ReadUInt32() -ne 0x4550) { throw "Invalid PE header: $exe" }
        $reader.BaseStream.Position = $pe + 24 + 68
        if ($reader.ReadUInt16() -ne 3) { throw "Expected a Windows console test binary: $exe" }
    } finally {
        $reader.Dispose()
    }
    Write-TestLog "Checked PE subsystem 3 (CUI), CREATE_NO_WINDOW on PlicoWsl$runId, $exe"
    return $exe
}

try {
    $exe = Get-TestExecutable
    $source = [IO.File]::ReadAllText((Join-Path $PSScriptRoot 'wsl_fixture.py'))
    $setup = New-TestProcessInfo (Join-Path ([Environment]::SystemDirectory) 'wsl.exe') @(
        '-d', $Distro, '--cd', '/', '--exec', '/usr/bin/env', '-i',
        'PATH=/usr/bin:/bin:/run/current-system/sw/bin:/usr/local/bin', 'LANG=C.UTF-8',
        'python3', '-I', '-B', '-S', '-c', $source
    )
    if ($NoTrust) { $setup.ArgumentList.Add('--no-trust') }
    Write-TestLog "Creating private fixture in $Distro"
    $fixture = [Diagnostics.Process]::Start($setup)
    try {
        $diagnostics = $fixture.StandardError.ReadToEndAsync()
        $base = $fixture.StandardOutput.ReadLine()
        if ($base -cnotmatch '^/tmp/plico-live-[a-z0-9_]+\z') { throw 'Fixture setup failed.' }
        $filters = if ($NoTrust) {
            'git::wsl::tests::no_trust', 'git::wsl::tests::live_lifecycle', 'git::wsl::tests::live_parent_exit'
        } else {
            'git::wsl::tests::live'
        }
        $run = New-TestProcessInfo $exe (@('--ignored', '--nocapture', '--test-threads=1') + $filters)
        $vars = $run.Environment
        $vars['PLICO_WSL_FIXTURE'] = "\\wsl.localhost\$Distro" + $base.Replace('/', '\') + '\repo'
        $vars['GIT_CONFIG_NOSYSTEM'] = '1'
        $vars['GIT_CONFIG_GLOBAL'] = 'NUL'
        $vars['GIT_TERMINAL_PROMPT'] = '0'
        if ($NoTrust) {
            $vars['LC_ALL'] = 'C'
            Write-TestLog 'No safe.directory exceptions, GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=NUL'
        } else {
            $index = 0
            foreach ($server in 'wsl.localhost', 'wsl$') {
                foreach ($name in 'repo', '中文 repo') {
                    $vars["GIT_CONFIG_KEY_$index"] = 'safe.directory'
                    $vars["GIT_CONFIG_VALUE_$index"] = "%(prefix)///$server/$Distro$base/$name"
                    $index++
                }
            }
            $vars['GIT_CONFIG_COUNT'] = [string]$index
        }
        Write-TestLog "Testing $($vars['PLICO_WSL_FIXTURE'])"
        $test = [Diagnostics.Process]::Start($run)
        try {
            $test.StandardInput.Close()
            $stdout = $test.StandardOutput.ReadToEndAsync()
            $stderr = $test.StandardError.ReadToEndAsync()
            $test.WaitForExit()
            Write-TestLog ($stderr.GetAwaiter().GetResult())
            $output = $stdout.GetAwaiter().GetResult()
            Write-TestLog $output
            if ($test.ExitCode -ne 0 -or $output -notmatch 'test result: ok\. [1-9]\d* passed') {
                throw "Libtest exited $($test.ExitCode) or no live test passed."
            }
            foreach ($filter in $filters) {
                if (-not $output.Contains("test $filter")) { throw "Missing test for $filter" }
            }
        } finally {
            $test.Dispose()
        }
    } finally {
        try {
            $fixture.StandardInput.Close()
            $fixture.WaitForExit()
            Write-TestLog ($diagnostics.GetAwaiter().GetResult())
            if ($fixture.ExitCode -ne 0) { throw "Fixture exited $($fixture.ExitCode)." }
            Write-TestLog 'Fixture removed.'
        } finally {
            $fixture.Dispose()
        }
    }
} catch {
    Write-TestLog ($_ | Out-String)
    exit 1
}
