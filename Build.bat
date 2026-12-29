@echo off
rem Double-click to build the release version into the dist folder and to update the installed copy.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0build.ps1" -Setup -Install
pause
