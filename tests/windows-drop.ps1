# Exercises the built GUI executable from another process. Only the synthetic,
# ID-free test movie is supplied. The player must not contact the guest service.
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Text;

public static class DropTest {
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern IntPtr GlobalAlloc(uint flags, UIntPtr size);
    [DllImport("kernel32.dll", SetLastError=true)]
    static extern IntPtr GlobalLock(IntPtr handle);
    [DllImport("kernel32.dll")] static extern bool GlobalUnlock(IntPtr handle);
    [DllImport("kernel32.dll")] static extern IntPtr GlobalFree(IntPtr handle);
    [DllImport("user32.dll", SetLastError=true)]
    static extern bool PostMessageW(IntPtr hwnd, uint message, IntPtr wp, IntPtr lp);

    public static void Drop(IntPtr hwnd, string path) {
        byte[] names = Encoding.Unicode.GetBytes(path + "\0\0");
        const int header = 20; // DROPFILES, including fWide
        IntPtr mem = GlobalAlloc(0x42, (UIntPtr)(header + names.Length));
        if (mem == IntPtr.Zero) throw new Win32Exception();
        try {
            IntPtr data = GlobalLock(mem);
            if (data == IntPtr.Zero) throw new Win32Exception();
            try {
                Marshal.WriteInt32(data, 0, header);
                Marshal.WriteInt32(data, 16, 1);
                Marshal.Copy(names, 0, IntPtr.Add(data, header), names.Length);
            } finally {
                GlobalUnlock(mem);
            }
            if (!PostMessageW(hwnd, 0x0233, mem, IntPtr.Zero)) throw new Win32Exception();
            mem = IntPtr.Zero; // DragFinish releases the successful drop.
        } finally {
            if (mem != IntPtr.Zero) GlobalFree(mem);
        }
    }

    public static void Space(IntPtr hwnd) {
        if (!PostMessageW(hwnd, 0x0100, (IntPtr)32, (IntPtr)1)) throw new Win32Exception();
        if (!PostMessageW(hwnd, 0x0101, (IntPtr)32, new IntPtr(0xC0000001L))) throw new Win32Exception();
    }
}
'@

function Wait-PlayerTitle([string]$Pattern) {
    $watch = [Diagnostics.Stopwatch]::StartNew()
    while ($watch.Elapsed.TotalSeconds -lt 20) {
        $player.Refresh()
        if ($player.HasExited) { throw "Player exited early ($($player.ExitCode))" }
        if ($player.MainWindowHandle -ne 0 -and $player.MainWindowTitle -match $Pattern) {
            Write-Host $player.MainWindowTitle
            return
        }
        Start-Sleep -Milliseconds 50
    }
    throw "No matching player state. Last title = $($player.MainWindowTitle)"
}

$player = Start-Process -FilePath (Resolve-Path 'dist/niconeon-rs.exe') -PassThru
try {
    Wait-PlayerTitle '^Niconeon$'
    [DropTest]::Drop($player.MainWindowHandle, (Resolve-Path 'tests/fixtures/clock.mp4').Path)
    Wait-PlayerTitle 'clock\.mp4.*再生中.*00:0[1-4]$'
    [DropTest]::Space($player.MainWindowHandle)
    Wait-PlayerTitle 'clock\.mp4.*一時停止'
    $paused = $player.MainWindowTitle
    Start-Sleep -Milliseconds 1200
    $player.Refresh()
    if ($player.MainWindowTitle -ne $paused) { throw "Clock advanced while paused" }
    [DropTest]::Space($player.MainWindowHandle)
    Wait-PlayerTitle 'clock\.mp4.*再生中'
    $previous = $paused.Substring($paused.Length - 5)
    Wait-PlayerTitle "clock\.mp4.*再生中.*(?!$previous)00:0[2-7]$"
    if (!$player.CloseMainWindow() -or !$player.WaitForExit(10000) -or $player.ExitCode -ne 0) {
        throw "Player did not close cleanly"
    }
} finally {
    if (!$player.HasExited) { $player.Kill() }
    $player.Dispose()
}
