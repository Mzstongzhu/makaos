@echo off
REM =====================================================================
REM  把 boot-new\makaos.iso 替换成 boot\makaos.iso
REM
REM  什么时候需要运行它？
REM  如果你关闭了占用 boot\makaos.iso 的程序（比如编辑器的预览、
REM  或者打开着这个 ISO 的虚拟机）之后，想要应用最新的镜像。
REM
REM  运行方法：双击这个文件。
REM =====================================================================
chcp 65001 >nul
setlocal

set "HERE=%~dp0"
set "SRC=%HERE%boot-new\makaos.iso"
set "DST=%HERE%boot\makaos.iso"

if not exist "%SRC%" (
    echo [错误] 找不到新镜像: %SRC%
    echo        请先运行 src\build.ps1 生成它。
    pause
    exit /b 1
)

if not exist "%DST%" (
    echo [信息] 还没有旧镜像，直接复制。
    copy /Y "%SRC%" "%DST%" >nul
    if errorlevel 1 goto fail
    goto done
)

REM 先试着直接覆盖；失败说明文件被占用。
copy /Y "%SRC%" "%DST%" >nul 2>&1
if errorlevel 1 goto locked

:done
echo.
echo [成功] 已更新: %DST%
echo        可以删除 boot-new 文件夹了。
del /Q "%SRC%" >nul 2>&1
rmdir "%HERE%boot-new" >nul 2>&1
echo.
pause
exit /b 0

:locked
echo.
echo [失败] 无法写入 %DST%
echo        它正被另一个程序占用。常见原因：
echo           - 编辑器打开了这个 ISO（VS Code / 记事本预览等）
echo           - 虚拟机正在使用这个 ISO
echo           - 资源管理器里有窗口打开着它
echo.
echo        请关闭这些程序后，再双击本文件运行一次。
echo.
pause
exit /b 1
