# Живая проверка на настоящей Windows: мышь, клавиатура, снимки экрана, расход памяти.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type -Namespace Win -Name Api -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern int GetSystemMetrics(int i);
[DllImport("user32.dll")] public static extern void mouse_event(int f, int x, int y, int d, int e);
[DllImport("user32.dll")] public static extern void keybd_event(byte k, byte s, int f, int e);
[DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();
[DllImport("user32.dll")] public static extern int GetWindowLongW(System.IntPtr w, int i);
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(System.IntPtr w, System.Text.StringBuilder s, int n);
'@
$middle = [int]([Win.Api]::GetSystemMetrics(0) / 2)
$exe = "$PWD\target\release\ostrov.exe"

$script:failed = 0
function Check($name, $ok) {
  if ($ok) { return "OK: $name" }
  $script:failed++
  Shot "live-failed-$script:failed"
  "Не прошло: $name"
}
function MoveTo($x, $y) { [Win.Api]::SetCursorPos($x, $y) | Out-Null; [Win.Api]::mouse_event(1, 0, 0, 0, 0) }
function Click($x, $y) {
  MoveTo ($middle + $x) $y
  Start-Sleep -Milliseconds 400
  [Win.Api]::mouse_event(2, 0, 0, 0, 0); [Win.Api]::mouse_event(4, 0, 0, 0, 0)
  Start-Sleep 1
}
function Keys([int[]]$keys) {
  foreach ($k in $keys) { [Win.Api]::keybd_event($k, 0, 0, 0) }
  [array]::Reverse($keys)
  foreach ($k in $keys) { [Win.Api]::keybd_event($k, 0, 2, 0) }
  Start-Sleep -Milliseconds 60
}
function TypeText($text) { foreach ($c in $text.ToUpper().ToCharArray()) { Keys @([int]$c) } ; Start-Sleep -Milliseconds 700 }
function Shot($name) {
  $bmp = New-Object System.Drawing.Bitmap 420, 460
  [System.Drawing.Graphics]::FromImage($bmp).CopyFromScreen($middle - 210, 0, 0, 0, $bmp.Size)
  $bmp.Save("$PWD\$name.png")
}
function Title($w) { $s = New-Object System.Text.StringBuilder 256; [Win.Api]::GetWindowTextW($w, $s, 256) | Out-Null; $s.ToString() }
function Report($name) {
  $before = $p.TotalProcessorTime.TotalSeconds
  Start-Sleep 8
  $p.Refresh()
  Check "$name, процесс жив" (-not $p.HasExited)
  "{0}: private {1:N1} МБ, working set {2:N1} МБ, CPU {3:N2} с за 8 с" -f $name, ($p.PrivateMemorySize64/1MB), ($p.WorkingSet64/1MB), ($p.TotalProcessorTime.TotalSeconds - $before)
}
$ALT = 18; $SPACE = 32; $CTRL = 17; $SHIFT = 16; $WIN = 91; $ENTER = 13; $ESC = 27

$dir = "$env:LOCALAPPDATA\Programs\Ostrov"
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Ostrov'
Copy-Item $exe ostrov-setup.exe
Start-Process "$PWD\ostrov-setup.exe"; Start-Sleep 3; Click -100 119; Start-Sleep 4
Check "установлена $((Get-ItemProperty $key).DisplayVersion)" ((Get-ItemProperty $key).DisplayVersion -eq '0.4.9')
$old = Get-Process ostrov
MoveTo 5 400; Start-Sleep 7; MoveTo $middle 24; Start-Sleep 2
Click 137 36; Click 20 36; Click 100 217; Start-Sleep 6; Shot 'live-available'
Click 100 217; Start-Sleep 12
$new = Get-Process ostrov
Check "перезапустился: был $($old.Id), стал $($new.Id)" ($new -and $old.Id -ne $new.Id)
Check "версия в Приложениях $((Get-ItemProperty $key).DisplayVersion)" ((Get-ItemProperty $key).DisplayVersion -eq '0.5.0')
Get-ChildItem $dir | Format-Table Name, Length
Check 'лишних файлов нет' ((Get-ChildItem $dir).Count -eq 1)
MoveTo 5 400; Start-Sleep 7; MoveTo $middle 24; Start-Sleep 2; Click 137 36; Click 20 36; Shot 'live-updated'
if ($script:failed) { throw "Не прошло проверок: $script:failed" }
