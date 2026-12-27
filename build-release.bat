@echo off
setlocal
cd /d "%~dp0codigo"
where cargo >nul 2>nul
if errorlevel 1 (
  echo Rust/Cargo no esta instalado o no esta en PATH.
  echo Instala Rust desde https://rustup.rs/ y vuelve a intentarlo.
  pause
  exit /b 1
)
cargo build --release --locked
if errorlevel 1 (
  echo La compilacion fallo. Revisa los errores anteriores.
  pause
  exit /b 1
)
copy /Y "target\release\fortune-browser.exe" "%~dp0FortuneBrowser.exe" >nul
if errorlevel 1 (
  echo No se pudo copiar el ejecutable.
  pause
  exit /b 1
)
echo Fortune Browser se compilo correctamente.
echo Ejecutable: %~dp0FortuneBrowser.exe
pause
