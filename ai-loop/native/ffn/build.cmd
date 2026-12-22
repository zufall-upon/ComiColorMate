@echo off
rem Builds ccm-ffn.dll with MSVC (VS 2022 Build Tools) and the Vulkan SDK.
rem GGML: a ggml b11368 tree with ggml-b11368.patch applied and its shared Vulkan
rem backend built (build-native). The output goes to %1 (default: dist\ffn).
setlocal
if "%GGML%"=="" set GGML=M:\_work\__ComiColorMate\tmp\cover-motion-benchmark\ggml-shared-b11368
set OUT=%~1
if "%OUT%"=="" set OUT=%~dp0..\..\..\dist\ffn
if not exist "%OUT%" mkdir "%OUT%"
call "C:\Program Files (x86)\Microsoft Visual Studio\2022\BuildTools\VC\Auxiliary\Build\vcvars64.bat" >nul
cl /nologo /O2 /LD /MT /EHsc /std:c++17 /utf-8 /I"%GGML%\source\ggml\include" /I"%VULKAN_SDK%\Include" /Fo"%OUT%\\" /Fe"%OUT%\ccm-ffn.dll" "%~dp0ccm-ffn.cpp" /link "%GGML%\build-native\ggml\src\ggml-base.lib" "%GGML%\build-native\ggml\src\ggml-vulkan\ggml-vulkan.lib" d3d12.lib dxgi.lib "%VULKAN_SDK%\Lib\vulkan-1.lib"
exit /b %errorlevel%