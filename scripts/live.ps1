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
# На Windows Server анимации выключены, а островок слушается этой настройки.
Add-Type -Namespace Win -Name Look -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SystemParametersInfoW(int action, int p, System.IntPtr v, int flags);
[DllImport("user32.dll", EntryPoint = "SystemParametersInfoW")] public static extern bool ReadInfo(int action, int p, ref int v, int flags);
'@
$look = 0; [Win.Look]::ReadInfo(0x1042, 0, [ref]$look, 0) | Out-Null; "Анимации были: $look"
[Win.Look]::SystemParametersInfoW(0x1043, 0, [IntPtr]1, 3) | Out-Null
[Win.Look]::ReadInfo(0x1042, 0, [ref]$look, 0) | Out-Null; "Анимации стали: $look"
$ALT = 18; $SPACE = 32; $CTRL = 17; $SHIFT = 16; $WIN = 91; $ENTER = 13; $ESC = 27

# ---- Островок ----
MoveTo 5 400
New-Item HKCU:\Software\Ostrov -Force | Out-Null
$pad = "$env:WINDIR\System32\notepad.exe"
Set-ItemProperty HKCU:\Software\Ostrov Dock "$pad|$env:WINDIR\explorer.exe|C:\missing.lnk"
$p = Start-Process $exe -PassThru
Report 'Запуск'
Report 'Свёрнут'
Shot 'live-compact'
MoveTo $middle 24
Report 'Раскрыт'
Shot 'live-open'
Click 137 36; Shot 'live-settings'
Click 20 36; Shot 'live-features'
Click 100 (8 + 58 + 34 * 7 + 17)
Check 'запрет сна включён' ((powercfg /requests | Out-String) -match 'ostrov')
Click 100 (8 + 58 + 34 * 7 + 17)
Check 'запрет сна снят' (-not ((powercfg /requests | Out-String) -match 'ostrov'))
Click 100 (8 + 58 + 34 * 9 + 23); Start-Sleep 8; Shot 'live-update'
MoveTo 5 400

# ---- Своё сочетание ----
MoveTo 5 400; Start-Sleep 2; MoveTo $middle 24; Start-Sleep 2
Click 137 36; Click 20 36
Click 20 (8 + 58 + 34 * 3 + 17); Shot 'live-recording'
Keys $CTRL, $SHIFT, 81; Start-Sleep 1; Shot 'live-recorded'
$packed = (Get-ItemProperty HKCU:\Software\Ostrov).Key3
Check "записано Ctrl + Shift + Q: $packed" ($packed -eq 0x60051)
MoveTo 5 400; Start-Sleep 2

# ---- Полоска ярлыков ----
# С прокси раскрытый островок высотой 74 + 218 + 26 + 15 * 3, под ним просвет 8 и полоска 52.
$dockY = 8 + 74 + 218 + 26 + 45 + 8 + 26
function Dock($i) { [int](40 * ($i - 1.5)) }
Start-Sleep 1; MoveTo $middle 24; Start-Sleep 2
MoveTo ($middle + (Dock 1)) ($dockY - 30); Start-Sleep -Milliseconds 300
MoveTo ($middle + (Dock 1)) $dockY; Start-Sleep 1; Shot 'live-dock'
Set-Clipboard "$env:WINDIR\regedit.exe"
Click (Dock 3) $dockY; Start-Sleep 5
"Окно выбора: $(Title ([Win.Api]::GetForegroundWindow()))"
Keys $CTRL, 86; Start-Sleep 1; Keys $ENTER; Start-Sleep 4
$saved = (Get-ItemProperty HKCU:\Software\Ostrov).Dock
Check "ярлык добавлен: $saved" ($saved -match 'regedit')
MoveTo 5 400; Start-Sleep 2; MoveTo $middle 24; Start-Sleep 2; Shot 'live-dock-added'
# Ячеек стало пять: убираем третью, «missing», через правый клик.
MoveTo $middle $dockY; Start-Sleep 1
[Win.Api]::mouse_event(8, 0, 0, 0, 0); [Win.Api]::mouse_event(16, 0, 0, 0, 0); Start-Sleep 1
Keys 40; Keys 40; Keys $ENTER; Start-Sleep 1
$saved = (Get-ItemProperty HKCU:\Software\Ostrov).Dock
Check "ярлык убран: $saved" ($saved -notmatch 'missing')
MoveTo 5 400; Start-Sleep 2; MoveTo $middle 24; Start-Sleep 2
Click (Dock 0) $dockY; Start-Sleep 3
Check 'ярлык запустил блокнот' (Get-Process notepad -ErrorAction SilentlyContinue)
Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force
MoveTo 5 400
Report 'После полоски'

# ---- Скриншот ----
Add-Type -AssemblyName System.Windows.Forms
function Whole($name) {
  $b = New-Object System.Drawing.Bitmap ([Win.Api]::GetSystemMetrics(0)), ([Win.Api]::GetSystemMetrics(1))
  [System.Drawing.Graphics]::FromImage($b).CopyFromScreen(0, 0, 0, 0, $b.Size); $b.Save("$PWD\$name.png")
}
function Drag($x1, $y1, $x2, $y2) {
  MoveTo $x1 $y1; Start-Sleep -Milliseconds 150; [Win.Api]::mouse_event(2, 0, 0, 0, 0)
  foreach ($i in 1..12) { MoveTo ([int]($x1 + ($x2 - $x1) * $i / 12)) ([int]($y1 + ($y2 - $y1) * $i / 12)); Start-Sleep -Milliseconds 20 }
  [Win.Api]::mouse_event(4, 0, 0, 0, 0); Start-Sleep -Milliseconds 300
}
Set-Clipboard 'пусто'
MoveTo 300 300
# Кадры перетекания
Keys $CTRL, $SHIFT, 81
foreach ($i in 1..5) { Whole "shot-flow-$i"; Start-Sleep -Milliseconds 15 }
Start-Sleep 2
$shot = Get-Process ostrov | Where-Object Id -ne $p.Id
Check 'скриншотер запустился' $shot
"Скриншотер: private {0:N1} МБ на экране {1}x{2}" -f ($shot.PrivateMemorySize64/1MB), ([Win.Api]::GetSystemMetrics(0)), ([Win.Api]::GetSystemMetrics(1))
MoveTo $middle 30; Start-Sleep 1; Whole 'shot-island'
MoveTo 300 300; Start-Sleep 1; Whole 'shot-window'
# Сначала рисуем по всему экрану, потом выделяем
Keys 49; Start-Sleep -Milliseconds 400; Drag 250 300 350 380
Keys 51; Drag 400 500 520 400
Keys 52; Drag 560 300 660 380
Keys 53; Drag 240 420 340 500
Whole 'shot-drawn'
# Нажатие на колёсико возвращает к выделению, как Tab
[Win.Api]::mouse_event(32, 0, 0, 0, 0); [Win.Api]::mouse_event(64, 0, 0, 0, 0); Start-Sleep 1
# Правый клик посреди выделения отменяет его, но не рисунок
MoveTo 100 200; [Win.Api]::mouse_event(2, 0, 0, 0, 0); MoveTo 300 400; Start-Sleep -Milliseconds 300
[Win.Api]::mouse_event(8, 0, 0, 0, 0); [Win.Api]::mouse_event(16, 0, 0, 0, 0); Start-Sleep -Milliseconds 300
[Win.Api]::mouse_event(4, 0, 0, 0, 0); Start-Sleep 1
Check 'правый клик отменил выделение, скриншотер открыт' (-not $shot.HasExited)
Drag 200 250 700 550; Start-Sleep 2
Check 'скриншотер скопировал и закрылся сам' $shot.HasExited
$image = [System.Windows.Forms.Clipboard]::GetImage()
Check "в буфере картинка $($image.Width)x$($image.Height)" ($image.Width -eq 500 -and $image.Height -eq 300)
if ($image) {
  $image.Save("$PWD\shot-result.png")
  $c = ([System.Drawing.Bitmap]$image).GetPixel(560 - 200, 340 - 250)
  Check "рамка на месте, цвет $c" ($c.R -gt 200 -and $c.G -lt 100)
}
Set-Clipboard 'пусто'
foreach ($snip in @(44), @($WIN, $SHIFT, 83)) {
  Keys $snip; Start-Sleep 2
  Check "вместо Ножниц сработал островок ($snip)" ((Get-Process ostrov).Count -eq 2 -and -not (Get-Process SnippingTool, ScreenClippingHost -ErrorAction SilentlyContinue))
  Keys $ESC; Start-Sleep 2
}
Check 'Esc отменяет и не трогает буфер' ((Get-Clipboard) -eq 'пусто' -and (Get-Process ostrov).Count -eq 1)
MoveTo 5 400

# ---- Скриншот поверх полноэкранной программы ----
Add-Type -Namespace Win -Name Find -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern System.IntPtr FindWindowW(string c, string t);
[DllImport("user32.dll")] public static extern bool IsWindowVisible(System.IntPtr w);
'@
# $null PowerShell превратил бы в пустую строку, поэтому заголовок указываем явно.
$island = [Win.Find]::FindWindowW('OstrovWindow', 'Островок')
Check 'окно островка найдено и видно' ($island -ne [IntPtr]::Zero -and [Win.Find]::IsWindowVisible($island))
# Сначала с выключенной полоской: островок прячется полностью
function Toggle($row) { MoveTo 5 400; Start-Sleep 2; MoveTo $middle 24; Start-Sleep 2; Click 137 36; Click 20 36; Click 140 (8 + 58 + 34 * $row + 17); MoveTo 5 400; Start-Sleep 2 }
Toggle 6
$form = "Add-Type -AssemblyName System.Windows.Forms; `$f = New-Object Windows.Forms.Form; `$f.FormBorderStyle = 'None'; `$f.WindowState = 'Maximized'; `$f.BackColor = 'SteelBlue'; `$f.Add_Shown({ `$f.Activate() }); `$f.ShowDialog()"
$full = Start-Process pwsh -ArgumentList '-NoProfile', '-Command', $form -PassThru -WindowStyle Hidden
Start-Sleep 7
Check 'островок спрятался от полноэкранной программы' (-not [Win.Find]::IsWindowVisible($island))
Keys 44
# Следим всё время, а не один раз: мелькнуть он мог и на миг.
$seen = 0
foreach ($i in 1..60) { if ([Win.Find]::IsWindowVisible($island)) { $seen++ }; Start-Sleep -Milliseconds 50 }
Check "и не вылез во время скриншота, замечен $seen раз из 60" ($seen -eq 0)
Whole 'shot-fullscreen'
Keys $ESC; Start-Sleep 2
Check 'и после него тоже' (-not [Win.Find]::IsWindowVisible($island))
$w = [Win.Api]::GetForegroundWindow()
Check 'впереди снова полноэкранная программа' ([Win.Find]::IsWindowVisible($w))
$full | Stop-Process -Force
# Отсчёт с момента, когда окно программы действительно исчезло.
$clock = [Diagnostics.Stopwatch]::StartNew()
while ([Win.Find]::IsWindowVisible($w) -and $clock.ElapsedMilliseconds -lt 10000) { Start-Sleep -Milliseconds 20 }
"Окно программы исчезло через $($clock.ElapsedMilliseconds) мс"
$clock.Restart()
while (-not [Win.Find]::IsWindowVisible($island) -and $clock.ElapsedMilliseconds -lt 10000) { Start-Sleep -Milliseconds 20 }
Check "вернулся через $($clock.ElapsedMilliseconds) мс после закрытия программы" ($clock.ElapsedMilliseconds -lt 2500)
Toggle 6
$full = Start-Process pwsh -ArgumentList '-NoProfile', '-Command', $form -PassThru -WindowStyle Hidden
Start-Sleep 7
Shot 'live-strip'
Check 'с полоской островок остаётся' ([Win.Find]::IsWindowVisible($island))
Click 0 2; Start-Sleep 1; Shot 'live-strip-open'
$w = [Win.Api]::GetForegroundWindow()
Check 'щелчок по полоске не отбирает фокус у программы' ($w -ne $island)
MoveTo 5 400; Start-Sleep 5; Shot 'live-strip-back'
$full | Stop-Process -Force; Start-Sleep 3

# ---- Кадры перетекания над окном во весь экран ----
function Film($name, $count, $press, $during = {}) {
  # Кадры копим в памяти: запись на диск медленнее самой анимации.
  $size = New-Object System.Drawing.Size ([Win.Api]::GetSystemMetrics(0)), ([Win.Api]::GetSystemMetrics(1))
  $frames = 1..$count | ForEach-Object { New-Object System.Drawing.Bitmap $size.Width, $size.Height }
  $pens = $frames | ForEach-Object { [System.Drawing.Graphics]::FromImage($_) }
  & $press
  $clock = [Diagnostics.Stopwatch]::StartNew()
  $times = foreach ($g in $pens) { & $during; $g.CopyFromScreen(0, 0, 0, 0, $size); $clock.ElapsedMilliseconds }
  "Съёмка ${name}: $($times -join ' ') мс"
  foreach ($i in 0..($count - 1)) { (New-Object System.Drawing.Bitmap $frames[$i], 320, 240).Save("$PWD\film-$name-$('{0:d2}' -f $i).png") }
}
$pad = Start-Process notepad -PassThru -WindowStyle Maximized; Start-Sleep 4
MoveTo 400 400; Start-Sleep 1
# Ctrl и Shift ещё зажаты и повторяются, как у живого человека
Film 'open' 40 { foreach ($k in $CTRL, $SHIFT, 81) { [Win.Api]::keybd_event($k, 0, 0, 0) } } { foreach ($k in $CTRL, $SHIFT) { [Win.Api]::keybd_event($k, 0, 0, 0) } }
foreach ($k in 81, $SHIFT, $CTRL) { [Win.Api]::keybd_event($k, 0, 2, 0) }
Check "скриншотер в фокусе и с зажатыми клавишами: $(Title ([Win.Api]::GetForegroundWindow()))" ((Title ([Win.Api]::GetForegroundWindow())) -eq 'Скриншот')
Start-Sleep 1
Film 'close' 30 { Keys $ESC }
Start-Sleep 1
Check 'Esc закрыл скриншотер' ((Get-Process ostrov).Count -eq 1)
$pad | Stop-Process -Force; Start-Sleep 2

# ---- Поиск ----
Set-Clipboard 'пусто'
$note = Start-Process notepad -PassThru; Start-Sleep 4
$w = [Win.Api]::GetForegroundWindow(); "Активное окно: $(Title $w)"
Keys $ALT, $SPACE
foreach ($i in 1..4) { Shot "live-drop-$i"; Start-Sleep -Milliseconds 20 }
Start-Sleep 1
Shot 'live-search'
Check 'строка поиска в фокусе' ((Title ([Win.Api]::GetForegroundWindow())) -eq 'Островок')
TypeText '12'; Keys $SHIFT, 56; TypeText '12'; Shot 'live-calc'
Keys $ENTER; Start-Sleep 1
Check "калькулятор скопировал 144, в буфере $(Get-Clipboard)" ((Get-Clipboard) -eq '144')
Check 'фокус вернулся' ([Win.Api]::GetForegroundWindow() -eq $w)
Keys $ALT, $SPACE; Start-Sleep 1; Keys $ESC; Start-Sleep 1
Check 'Esc закрывает поиск' ([Win.Api]::GetForegroundWindow() -eq $w)

# ---- Закрепление ----
(Get-Process -Id $p.Id).Threads.Count | ForEach-Object { "Потоков: $_" }
Keys $WIN, $CTRL, 84; Start-Sleep 1; Shot 'live-pin'
Check 'окно закреплено' ([Win.Api]::GetWindowLongW($w, -20) -band 8)
Keys $WIN, $CTRL, 84; Start-Sleep 1
Check 'окно откреплено' (-not ([Win.Api]::GetWindowLongW($w, -20) -band 8))

# ---- Терминал ----
Keys $ALT, 0xC0; Start-Sleep 5
$t = [Win.Api]::GetForegroundWindow()
$term = Get-Process WindowsTerminal -ErrorAction SilentlyContinue
"Терминалы: $($term.Id), папка нового cmd/pwsh: $(Title $t)"
Check "терминал открылся: $(Title $t)" ($t -ne $w -and ($term | Where-Object MainWindowHandle -eq $t))

Keys $ALT, $SPACE; Start-Sleep 1; TypeText 'RUST ISLAND'; Keys $ENTER; Start-Sleep 5
$found = Get-CimInstance Win32_Process | Where-Object { $_.CommandLine -match 'rust( |%20|\+)island' }
Check "поиск ушёл в браузер: $($found[0].CommandLine)" $found
Get-Process msedge, chrome, firefox, notepad -ErrorAction SilentlyContinue | Stop-Process -Force
Report 'После всего'

# ---- Установка поверх работающего, обновление записи, удаление ----
Copy-Item $exe ostrov-setup.exe
$s = Start-Process "$PWD\ostrov-setup.exe" -PassThru; Start-Sleep 3
Shot 'live-setup'
Click -100 119; Start-Sleep 4
$dir = "$env:LOCALAPPDATA\Programs\Ostrov"
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Ostrov'
$link = "$env:APPDATA\Microsoft\Windows\Start Menu\Programs\Островок.lnk"
Check 'прежний островок и установщик закрылись' ($p.HasExited -and $s.HasExited)
Check 'файл на месте' (Test-Path "$dir\ostrov.exe")
# WScript.Shell не понимает русские имена файлов, поэтому читаем копию ярлыка.
Copy-Item $link link.lnk
$target = (New-Object -ComObject WScript.Shell).CreateShortcut("$PWD\link.lnk").TargetPath
Check "ярлык ведёт на $target" ($target -eq "$dir\ostrov.exe")
Get-ItemProperty $key | Format-List DisplayName, DisplayVersion, InstallLocation, UninstallString
Check 'установленный запущен' (Get-Process ostrov | Where-Object Path -eq "$dir\ostrov.exe")
Shot 'live-installed'
Start-Process "$dir\ostrov.exe" -ArgumentList '--uninstall'; Start-Sleep 2; Keys $ENTER; Start-Sleep 7
Check 'всё удалено' (-not (Test-Path $dir) -and -not (Test-Path $key) -and -not (Test-Path $link) -and -not (Get-Process ostrov -ErrorAction SilentlyContinue))
if ($script:failed) { throw "Не прошло проверок: $script:failed" }
