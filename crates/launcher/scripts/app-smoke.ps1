# The Windows side of app-smoke.ts: windows, keys, processes and a picture.
#
#   app-smoke.ps1            reads one JSON list per line, ["command", arguments ...],
#                            and answers each with one line of JSON
#   app-smoke.ps1 -Window    opens the window that stands in for a game, and
#                            prints its handle and what is typed into it
#
# A key is sent only while the process it is meant for owns the foreground, and
# a process is ended only while its id still has the start time that was listed.
# The registry is written only on a runner that GitHub hosts.
param([switch]$Window)
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = New-Object Text.UTF8Encoding $false

if ($Window) {
	Add-Type -AssemblyName System.Windows.Forms, System.Drawing
	$form = New-Object Windows.Forms.Form
	$form.Text = 'Smoke stand-in'
	$form.StartPosition = 'Manual'
	$form.Location = New-Object Drawing.Point 40, 40
	$form.ClientSize = New-Object Drawing.Size 640, 480
	# app-smoke.ts looks for this color in the screenshot.
	$form.BackColor = [Drawing.Color]::FromArgb(200, 30, 120)
	$box = New-Object Windows.Forms.TextBox
	$box.Location = New-Object Drawing.Point 20, 20
	$box.Width = 200
	$box.add_TextChanged({ [Console]::Out.WriteLine("text $($box.Text)") })
	$form.Controls.Add($box)
	$form.add_Shown({ [Console]::Out.WriteLine("hwnd $($form.Handle.ToInt64())") })
	# Nobody closes the window when the test itself is stopped.
	$limit = New-Object Windows.Forms.Timer
	$limit.Interval = 600000
	$limit.add_Tick({ $form.Close() })
	$limit.Start()
	[Windows.Forms.Application]::Run($form)
	exit 0
}

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public class SmokeWindow {
	public long hwnd;
	public string title;
	public bool visible;
	public bool minimized;
}

public static class Smoke {
	delegate bool EnumProc(IntPtr h, IntPtr p);
	[DllImport("user32.dll")] static extern bool SetProcessDpiAwarenessContext(IntPtr context);
	[DllImport("user32.dll")] static extern bool EnumWindows(EnumProc each, IntPtr p);
	[DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
	[DllImport("user32.dll")] static extern bool IsIconic(IntPtr h);
	[DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
	[DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
	[DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
	[DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
	[DllImport("user32.dll")] static extern bool BringWindowToTop(IntPtr h);
	[DllImport("user32.dll")] static extern bool AttachThreadInput(uint from, uint to, bool attach);
	[DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
	[DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
	[DllImport("d3d11.dll")] static extern int D3D11CreateDevice(IntPtr adapter, int driver, IntPtr software, uint flags,
		IntPtr levels, uint count, uint sdk, out IntPtr device, out int level, out IntPtr context);

	public static void Physical() {
		SetProcessDpiAwarenessContext(new IntPtr(-4));
	}

	static uint Owner(IntPtr h) {
		uint pid;
		GetWindowThreadProcessId(h, out pid);
		return pid;
	}

	public static uint Foreground() {
		return Owner(GetForegroundWindow());
	}

	public static SmokeWindow[] Windows(uint pid) {
		var found = new List<SmokeWindow>();
		EnumWindows(delegate(IntPtr h, IntPtr p) {
			if (Owner(h) != pid) return true;
			var title = new StringBuilder(256);
			GetWindowTextW(h, title, title.Capacity);
			if (title.Length == 0) return true;
			var window = new SmokeWindow();
			window.hwnd = h.ToInt64();
			window.title = title.ToString();
			window.visible = IsWindowVisible(h);
			window.minimized = IsIconic(h);
			found.Add(window);
			return true;
		}, IntPtr.Zero);
		return found.ToArray();
	}

	// Windows refuses this to a process without the foreground, except while its
	// thread shares the input of the one that has it.
	public static void Front(long hwnd) {
		uint pid;
		uint owner = GetWindowThreadProcessId(GetForegroundWindow(), out pid);
		uint own = GetCurrentThreadId();
		bool attached = owner != 0 && owner != own && AttachThreadInput(own, owner, true);
		try {
			BringWindowToTop(new IntPtr(hwnd));
			SetForegroundWindow(new IntPtr(hwnd));
		} finally {
			if (attached) AttachThreadInput(own, owner, false);
		}
	}

	// Presses the keys together, if `pid` owns the foreground; the owner's id.
	public static uint Press(uint pid, byte[] keys) {
		uint owner = Foreground();
		if (owner != pid) return owner;
		foreach (byte key in keys) keybd_event(key, 0, 0, UIntPtr.Zero);
		Thread.Sleep(40);
		for (int i = keys.Length - 1; i >= 0; i--) keybd_event(keys[i], 0, 2, UIntPtr.Zero);
		return owner;
	}

	// The device the program's own capture asks for: hardware, BGRA.
	public static int Graphics() {
		IntPtr device, context;
		int level;
		int result = D3D11CreateDevice(IntPtr.Zero, 1, IntPtr.Zero, 0x20, IntPtr.Zero, 0, 7, out device, out level, out context);
		if (context != IntPtr.Zero) Marshal.Release(context);
		if (device != IntPtr.Zero) Marshal.Release(device);
		return result;
	}
}
'@
[Smoke]::Physical()

function Get-Processes {
	Get-CimInstance Win32_Process -Property ProcessId, ParentProcessId, Name, CreationDate |
		Where-Object { $null -ne $_.CreationDate } |
		ForEach-Object {
			[pscustomobject]@{
				id     = [int64]$_.ProcessId
				parent = [int64]$_.ParentProcessId
				name   = $_.Name
				# As text: JSON numbers would round it.
				born   = $_.CreationDate.Ticks.ToString()
			}
		}
}

# A process and all it started. An id can be used again, so a child counts only
# when it is not older than its parent.
function Get-Tree([int64]$Root) {
	$all = @(Get-Processes)
	$tree = New-Object Collections.ArrayList
	foreach ($top in @($all | Where-Object { $_.id -eq $Root })) { [void]$tree.Add($top) }
	for ($i = 0; $i -lt $tree.Count; $i++) {
		$parent = $tree[$i]
		foreach ($child in $all) {
			if ($child.parent -ne $parent.id -or $child.id -eq $parent.id) { continue }
			if ([int64]$child.born -ge [int64]$parent.born) { [void]$tree.Add($child) }
		}
	}
	$tree
}

function Get-Alive($Listed) {
	$now = @{}
	foreach ($process in Get-Processes) { $now["$($process.id)"] = $process.born }
	$Listed | Where-Object { $now["$($_.id)"] -eq $_.born }
}

# Whether a WebView2 process under $Root has $Argument in its command line. Only
# the answer leaves this function, never a command line.
function Test-Argument([int64]$Root, [string]$Argument) {
	$ids = @(Get-Tree $Root | Where-Object { $_.name -eq 'msedgewebview2.exe' } | ForEach-Object { $_.id })
	if ($ids.Count -eq 0) { return 'no such process' }
	$lines = @(Get-CimInstance Win32_Process -Filter "Name = 'msedgewebview2.exe'" -Property ProcessId, CommandLine |
			Where-Object { $ids -contains [int64]$_.ProcessId -and $_.CommandLine } |
			ForEach-Object { $_.CommandLine })
	if ($lines.Count -eq 0) { return 'not readable' }
	if (@($lines -match "$([regex]::Escape($Argument))(?!\d)").Count -gt 0) { 'yes' } else { 'no' }
}

function Assert-HostedRunner {
	if ($env:GITHUB_ACTIONS -cne 'true' -or $env:RUNNER_ENVIRONMENT -cne 'github-hosted') {
		throw 'a policy is written only on a hosted runner'
	}
}

# The value is a string named after the program's file.
$policyKey = 'SOFTWARE\Policies\Microsoft\Edge\WebView2\AdditionalBrowserArguments'
function Set-Policy([string]$Program, [string]$Argument) {
	Assert-HostedRunner
	$machine = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
	$key = $machine.CreateSubKey($policyKey)
	if ($key.GetValueNames() -contains $Program) { throw "a policy for $Program exists already in HKLM\$policyKey" }
	$key.SetValue($Program, $Argument, 'String')
	$key.Dispose()
}

function Remove-Policy([string]$Program) {
	Assert-HostedRunner
	$machine = [Microsoft.Win32.RegistryKey]::OpenBaseKey('LocalMachine', 'Registry64')
	$key = $machine.OpenSubKey($policyKey, $true)
	$key.DeleteValue($Program)
	$key.Dispose()
}

$keyCodes = @{ ctrl = 0x11; shift = 0x10; enter = 0x0D }
function Get-KeyCodes([string]$Chord) {
	foreach ($key in $Chord -split '\+') {
		if ($keyCodes.ContainsKey($key)) { [byte]$keyCodes[$key] }
		elseif ($key -cmatch '^[a-z]$') { [byte][char]$key.ToUpperInvariant() }
		else { throw "unknown key '$key'" }
	}
}

function Save-Picture([string]$File) {
	Add-Type -AssemblyName System.Windows.Forms, System.Drawing
	$screen = [Windows.Forms.SystemInformation]::VirtualScreen
	$bitmap = New-Object Drawing.Bitmap $screen.Width, $screen.Height
	$graphics = [Drawing.Graphics]::FromImage($bitmap)
	$graphics.CopyFromScreen($screen.X, $screen.Y, 0, 0, $screen.Size)
	$bitmap.Save($File, [Drawing.Imaging.ImageFormat]::Png)
	$graphics.Dispose()
	$bitmap.Dispose()
}

function Test-Autostart([string]$Name) {
	foreach ($hive in 'HKCU:', 'HKLM:') {
		$run = Get-Item "$hive\Software\Microsoft\Windows\CurrentVersion\Run" -ErrorAction SilentlyContinue
		if ($null -ne $run -and $run.GetValueNames() -contains $Name) { return $true }
	}
	$false
}

function Invoke-Request($Request) {
	switch ($Request[0]) {
		'foreground' { [Smoke]::Foreground() }
		'windows' { [Smoke]::Windows($Request[1]) }
		'front' { [Smoke]::Front($Request[1]) }
		'press' { [Smoke]::Press($Request[1], [byte[]]@(Get-KeyCodes $Request[2])) }
		'graphics' { [Smoke]::Graphics() }
		'picture' { Save-Picture $Request[1] }
		'autostart' { Test-Autostart $Request[1] }
		'set-policy' { Set-Policy $Request[1] $Request[2] }
		'remove-policy' { Remove-Policy $Request[1] }
		'port-given' { Test-Argument $Request[1] $Request[2] }
		'tree' { Get-Tree $Request[1] }
		'alive' { Get-Alive $Request[1] }
		'end' { foreach ($process in Get-Alive $Request[1]) { Stop-Process -Id $process.id -Force -ErrorAction SilentlyContinue } }
		default { throw "unknown command '$($Request[0])'" }
	}
}

while ($null -ne ($line = [Console]::In.ReadLine())) {
	try { $answer = @{ values = @(Invoke-Request (ConvertFrom-Json $line)) } }
	catch { $answer = @{ values = @(); error = $_.Exception.Message } }
	[Console]::Out.WriteLine((ConvertTo-Json -InputObject $answer -Compress -Depth 5))
}
