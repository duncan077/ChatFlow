@echo off
rem The mediasoup Python task supplies a Unix-style ninja path on Windows.
set "NINJA=%PRIVATECHAT_MEDIA_TOOLS%\ninja.exe"
"%PRIVATECHAT_MEDIA_TOOLS%\meson.exe" %*
exit /b %ERRORLEVEL%
