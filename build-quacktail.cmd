@echo off
msbuild src\QuackTail.csproj /p:Configuration=Release;Platform=AnyCPU /t:Clean;Rebuild
msbuild QuackTail.Wix\QuackTail.Wix.wixproj /p:Configuration=Release;Platform=AnyCPU;TargetPlatform=x86
msbuild QuackTail.Wix\QuackTail.Wix.wixproj /p:Configuration=Release;Platform=AnyCPU;TargetPlatform=x64
