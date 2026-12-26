# Spotirust

Cliente de escritorio para Spotify y archivos locales, escrito en Rust. Incluye letras sincronizadas, ecualizador, minirreproductor, control de dispositivos y AutoMix en beta. Es un proyecto independiente basado en [Rustify](https://github.com/Davidonchik/rustify), sin afiliación con Spotify AB.

## Descargar para Windows x64

Abre la [última versión estable](https://github.com/axeelit0/Spotirust/releases/latest). Elige el archivo que termina en `-Setup.exe` para instalar la aplicación o el que termina en `-x86_64.exe` para usar la versión portátil. Los ejecutables no tienen firma de editor. El archivo `SHA256SUMS.txt` permite comprobar cada descarga con `Get-FileHash` en PowerShell.

Desde la versión 0.2.8, Spotirust busca versiones estables al iniciar y cada seis horas. Si encuentra una más reciente, descarga el ejecutable, comprueba el tamaño y el SHA-256, y te pide que confirmes el reinicio. En **Ajustes → Acerca de** puedes desactivar las comprobaciones automáticas o buscar actualizaciones a mano. Si usas una versión anterior a la 0.2.8, descarga esta versión manualmente una vez.

## Compilar

En Windows x64, instala Rust estable con el destino MSVC y las herramientas de compilación de Visual Studio para C++. Desde la raíz del proyecto ejecuta lo siguiente en PowerShell.

```powershell
cargo build --locked --release -p spotirust
./scripts/package-windows.ps1
```

Los dos ejecutables y sus sumas de comprobación se generan en `dist/windows`. El instalador se ejecuta para el usuario actual. Consulta el [historial de cambios](https://github.com/axeelit0/Spotirust/blob/main/RELEASE_NOTES.md).

## Créditos y licencias

Se conservan los avisos de [licencia MIT](https://github.com/axeelit0/Spotirust/blob/main/LICENSE) de Rustify, las licencias de los componentes incluidos en `vendor` y la licencia OFL de Inter. Los [recursos de SpotiRip-Lossless](https://github.com/axeelit0/Spotirust/blob/main/crates/spotirust-core/src/playplay/data/NOTICE.md) tienen licencia CC BY-NC-SA 4.0. Este proyecto se distribuye gratuitamente.
