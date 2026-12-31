@echo off
if not exist "%~dp0scripts\play.ps1" (echo Unzip the whole package into a folder first, then start play.cmd there.& pause & exit /b 1)
rem geneva: play.cmd            starts the title
rem         play.cmd timing     the same with the card's timers on, for the log (slower)
rem         play.cmd check      everything but the start
rem         play.cmd look       only looks over the saved pipelines and compiles what is missing
rem         play.cmd anyway     starts with less free memory than is good
rem         play.cmd report     only packs the logs of runs a launcher started
powershell -NoLogo -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\play.ps1" %*
echo.
pause
