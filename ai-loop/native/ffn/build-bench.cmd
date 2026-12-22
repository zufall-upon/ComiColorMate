@echo off
rem Builds block-bench.exe (development only) with MSVC and the Vulkan SDK. GGML as for build.cmd.
rem The output goes to %1; put ggml-base.dll and ggml-vulkan.dll beside it.
setlocal
if "%GGML%"=="" (echo Set GGML to the ggml tree. & exit /b 1)
set OUT=%~1
if "%OUT%"=="" (echo Give the output folder. & exit /b 1)
if not exist "%OUT%" mkdir "%OUT%"
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
cl /nologo /O2 /MD /EHsc /std:c++17 /utf-8 /I"%GGML%\source\ggml\include" /Fo"%OUT%\\" /Fe"%OUT%\block-bench.exe" "%~dp0block-bench.cpp" /link "%GGML%\build-native\ggml\src\ggml-base.lib" "%GGML%\build-native\ggml\src\ggml-vulkan\ggml-vulkan.lib"
exit /b %errorlevel%
