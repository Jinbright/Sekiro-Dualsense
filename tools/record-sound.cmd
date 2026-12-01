@echo off
rem Records YOUR OWN game's deflect sound (what sekiro.exe plays, never the microphone)
rem and picks the five cleanest takes. Nothing leaves this computer.
setlocal
cd /d "%~dp0"
rem Full paths: with Git or MSYS installed, a bare "find" may be the Unix one.
set "SYS=%SystemRoot%\System32"
rem Only one program can listen to the game at a time.
"%SYS%\tasklist.exe" /FI "IMAGENAME eq Sekiro-Dualsense.exe" /NH 2>nul | "%SYS%\find.exe" /I "Sekiro-Dualsense.exe" >nul
if not errorlevel 1 goto busy
"%SYS%\tasklist.exe" /FI "IMAGENAME eq companion.exe" /NH 2>nul | "%SYS%\find.exe" /I "companion.exe" >nul
if not errorlevel 1 goto busy
echo.
echo  Records the deflect sound of your own game.
echo.
echo   1. In the game options set music and voice volume to 0, sound effects to maximum.
echo   2. Start the game, find one ordinary enemy in a quiet place.
echo   3. Deflect at least 10 times, about 3 seconds apart.
echo   4. Quit the game normally. The sound is then cut automatically.
echo.
echo  Waiting for sekiro.exe ...
:wait
"%SYS%\tasklist.exe" /FI "IMAGENAME eq sekiro.exe" /NH 2>nul | "%SYS%\find.exe" /I "sekiro.exe" >nul
if errorlevel 1 (
  "%SYS%\ping.exe" -n 3 127.0.0.1 >nul
  goto wait
)
echo  Game found, recording. Play now, then quit the game.
start "" /b "%~dp0companion.exe" serve record.tsv 7200 nospk >nul
"%SYS%\ping.exe" -n 4 127.0.0.1 >nul
"%~dp0probe.exe" record 3600 record.wav
"%SYS%\taskkill.exe" /IM companion.exe /F >nul 2>nul
"%~dp0probe.exe" triggers off >nul
if not exist assets\candidates mkdir assets\candidates
"%~dp0probe.exe" rank record.wav record.tsv assets\candidates
del /q record.wav record.wav.qpc.tsv record.tsv 2>nul
echo.
if exist assets\candidates\deflect_1.wav goto found
echo  No clean deflect sound was found. Please try again: music and voice at 0, quiet place, more deflects.
goto end
:found
echo  Done. The takes are in assets\candidates. Open Sekiro-Dualsense.exe to use them.
goto end
:busy
echo.
echo  Please close Sekiro-Dualsense (and the start.cmd window) first, then run this again.
:end
pause
