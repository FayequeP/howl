# Captures the overlay example's annotated guide states on this desktop, one PNG each.
# It proves only that the overlay drew something: nobody has looked at the images, and
# a runner's desktop is not a person's. Fails when a state changes fewer pixels than an
# annotated guide draws.
param([string]$OutDir = "$PSScriptRoot/../target/overlay-screenshots")

$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$out = [IO.Directory]::CreateDirectory($ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutDir)).FullName

Add-Type -AssemblyName System.Drawing
Add-Type @'
using System;
using System.Drawing;
using System.Runtime.InteropServices;
public static class Screen {
    [DllImport("user32.dll")] static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr window);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr window, IntPtr dc);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr dest, int x, int y, int width, int height, IntPtr source, int sx, int sy, int op);
    const int SRCCOPY = 0x00CC0020, CAPTUREBLT = 0x40000000;
    public static int Width { get { SetProcessDPIAware(); return GetSystemMetrics(0); } }
    public static int Height { get { SetProcessDPIAware(); return GetSystemMetrics(1); } }
    // Layered windows, such as the overlay, show only with CAPTUREBLT.
    public static void Save(string path) {
        SetProcessDPIAware();
        using (var image = new Bitmap(Width, Height))
        using (var graphics = Graphics.FromImage(image)) {
            IntPtr screen = GetDC(IntPtr.Zero), target = graphics.GetHdc();
            try { BitBlt(target, 0, 0, image.Width, image.Height, screen, 0, 0, SRCCOPY | CAPTUREBLT); }
            finally { graphics.ReleaseHdc(target); ReleaseDC(IntPtr.Zero, screen); }
            image.Save(path, System.Drawing.Imaging.ImageFormat.Png);
        }
    }
    // How many pixels differ between two captures of the same size.
    public static int Changed(string first, string second) {
        using (var a = new Bitmap(first))
        using (var b = new Bitmap(second)) {
            var area = new Rectangle(0, 0, a.Width, a.Height);
            var format = System.Drawing.Imaging.PixelFormat.Format32bppArgb;
            var da = a.LockBits(area, System.Drawing.Imaging.ImageLockMode.ReadOnly, format);
            var db = b.LockBits(area, System.Drawing.Imaging.ImageLockMode.ReadOnly, format);
            try {
                var pa = new int[a.Width * a.Height];
                var pb = new int[pa.Length];
                Marshal.Copy(da.Scan0, pa, 0, pa.Length);
                Marshal.Copy(db.Scan0, pb, 0, pb.Length);
                int changed = 0;
                for (int i = 0; i < pa.Length; i++) if (pa[i] != pb[i]) changed++;
                return changed;
            } finally { a.UnlockBits(da); b.UnlockBits(db); }
        }
    }
}
'@ -ReferencedAssemblies System.Drawing

Push-Location -LiteralPath $repo
try {
    & cargo build --locked --example overlay
    if ($LASTEXITCODE -ne 0) { throw "Could not build the overlay example: exit $LASTEXITCODE" }
    $example = "$repo/target/debug/examples/overlay.exe"
    $width = [Screen]::Width
    $height = [Screen]::Height
    Write-Host "Desktop: $width x $height"

    # A harmless control to annotate over: an empty Notepad, closed afterwards without saving.
    $notepad = Start-Process notepad -PassThru -ErrorAction SilentlyContinue
    Start-Sleep -Seconds 2

    $before = "$out/00-before.png"
    [Screen]::Save($before)
    $cases = @(
        @{ name = 'middle'; target = @(300, 120, 420, 148); states = @('guide-open-menu', 'guide-in-menu', 'guide-three', 'guide-long-note') },
        @{ name = 'right-edge'; target = @(($width - 80), 200, $width, 228); states = @('guide-in-menu') },
        @{ name = 'bottom-left'; target = @(0, ($height - 120), 120, ($height - 92)); states = @('guide-open-menu') },
        @{ name = 'tall'; target = @(40, 0, 360, $height); states = @('guide-long-note') }
    )
    $unchanged = @()
    foreach ($case in $cases) {
        foreach ($state in $case.states) {
            $file = "$out/$($case.name)-$state.png"
            $arguments = @($case.target | ForEach-Object { "$_" }) + $state
            $shown = Start-Process -FilePath $example -ArgumentList $arguments -PassThru -NoNewWindow
            try {
                Start-Sleep -Milliseconds 2500
                if ($shown.HasExited) { throw "The overlay example exited early on $($case.name) $state with $($shown.ExitCode)" }
                [Screen]::Save($file)
            } finally {
                Stop-Process -Id $shown.Id -Force -ErrorAction SilentlyContinue
                Start-Sleep -Milliseconds 500
            }
            $changed = [Screen]::Changed($before, $file)
            Write-Host "Captured $file ($changed pixels changed)"
            if ($changed -lt 2000) { $unchanged += "$($case.name) $state" }
        }
    }
    if ($notepad) { Stop-Process -Id $notepad.Id -Force -ErrorAction SilentlyContinue }
    if ($unchanged.Count) { throw "The overlay drew nothing for: $($unchanged -join ', ')" }
} finally {
    Pop-Location
}
