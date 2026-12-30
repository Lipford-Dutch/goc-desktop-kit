# A picture of the screen in the file $env:PICTURE. Whatever another program
# than $env:APP has on it is hidden first: a CI machine has windows of its own.
# The desktop and the taskbar stay.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class Others {
    delegate bool Each(IntPtr window, IntPtr app);
    [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr app);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] static extern bool ShowWindow(IntPtr window, int how);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint process);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr window, StringBuilder name, int size);
    public static void Hide(uint app) {
        EnumWindows((window, _) => {
            uint process;
            GetWindowThreadProcessId(window, out process);
            var name = new StringBuilder(99);
            GetClassName(window, name, name.Capacity);
            var system = Array.IndexOf(new[] { "Progman", "WorkerW", "Shell_TrayWnd" }, name.ToString()) >= 0;
            if (process != app && !system && IsWindowVisible(window)) ShowWindow(window, 0);
            return true;
        }, IntPtr.Zero);
    }
}
'@
[Others]::Hide([uint32]$env:APP)
Start-Sleep 1
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$screen = [System.Windows.Forms.SystemInformation]::VirtualScreen
$picture = New-Object System.Drawing.Bitmap $screen.Width, $screen.Height
[System.Drawing.Graphics]::FromImage($picture).CopyFromScreen($screen.Location, [System.Drawing.Point]::Empty, $screen.Size)
$picture.Save($env:PICTURE)
