# ChatFlow

La app Windows y la interfaz móvil permiten conversar por canales y por privado con llamadas WebRTC (mediasoup integrado), roles y permisos por canal, panel de sonidos y tema oscuro/claro adaptable. Las cuentas nuevas entran en General, Desarrollo, Música y los demás canales públicos. Todas las conversaciones de una cuenta comparten una conexión autenticada. El historial se descarga en páginas de 50 mensajes.

El código propio de ChatFlow se distribuye bajo la [licencia Apache 2.0](LICENSE). Los componentes de terceros conservan sus licencias.

## Publicación unificada y sitio web (DuncanWeb)

El script `./tools/Publish-Release.ps1` coordina el instalador Windows firmado, la actualización de la página de ChatFlow en `F:\Trabajo\DuncanWeb` (`chatflow.html` e `index.html`), su subida atómica a `www.duncan.com.ar` y el despliegue del servidor Linux ARM64:

```powershell
# Publicación completa (Windows + DuncanWeb + servidor Linux ARM64 activo)
./tools/Publish-Release.ps1 -Version 0.1.8 -Activate

# Solo servidor Linux ARM64 + actualización/subida de DuncanWeb
./tools/Publish-Release.ps1 -ServerOnly -Activate

# Previsualizar cambios en DuncanWeb sin escribir ni subir nada
./tools/Publish-Release.ps1 -WebOnly -Version 0.1.8 -DryRun
```

También podés actualizar o publicar `F:\Trabajo\DuncanWeb` de forma independiente con `./tools/Update-DuncanWeb.ps1 -Version 0.1.8 -Upload`. Tanto `./tools/Publish-LinuxServer.ps1` como `./tools/Build-WindowsInstaller.ps1` actualizan `F:\Trabajo\DuncanWeb` automáticamente (podés omitirlo con `-SkipWebUpdate` o subir directamente con `-UploadWeb`).

## Servidor de producción en Linux ARM64

Desde Windows, `./tools/Publish-LinuxServer.ps1 -PrepareOnly` crea el archivo de fuentes, la interfaz móvil y su SHA-256 en `target/linux-arm64-source`. Con la clave SSH de `ubuntu` cargada en Pageant, ejecutá el mismo script con `-Archive <archivo.tar.gz>` para transferirlo por SSH y compilar en el host. Por defecto, SSH entra como `ubuntu` y el proceso corre como `duncan-chat`. Podés elegir otras cuentas con `-ServerHost` y `-ServiceUser`. El host necesita Cargo/Rust 1.93 o posterior con `rustfmt`, un compilador C++ y Python 3 con pip. Los archivos quedan bajo `~/apps/privatechat`, fuera del directorio público de la web. La preparación prueba el worker, sus sockets UDP/TCP y la creación de un router de mediasoup antes de habilitar la versión.

La unidad de usuario `privatechat-rust.service` lee `~/apps/privatechat/server.env` con permisos 600. Usá una base MariaDB dedicada al servidor Rust. Un ejemplo de las variables es:

```ini
PRIVATECHAT_BIND=127.0.0.1:7810
PRIVATECHAT_DATABASE_URL=mysql://USUARIO:CLAVE_CODIFICADA@127.0.0.1:3306/privatechat_rust
PRIVATECHAT_MEDIA_IP=0.0.0.0
PRIVATECHAT_MEDIA_ANNOUNCE=IP_PUBLICA
PRIVATECHAT_MEDIA_PORT=7811
```

Para activar una versión preparada, repetí el comando con el mismo `-Archive` y `-Activate`. Se cambia el enlace `current`, se reinicia la unidad y se comprueba que el nuevo proceso atienda `/health` y `/app/`. Si falla, se recupera el enlace a la versión anterior de Rust. La unidad necesita un administrador systemd de usuario que arranque con el host (`loginctl show-user "$USER" -p Linger`).

En el primer cambio desde .NET, conservá una copia del crontab del usuario que ejecuta ChatServer o Janus y de la configuración del proxy. Iniciá Rust en un puerto local libre y reservá la cuenta propietaria antes de abrir el registro a Internet. Dirigí el sitio HTTPS al nuevo puerto con soporte de WebSocket en `/v1/chat`. Publicá el puerto de medios en UDP y TCP. Comprobá desde fuera el acceso, el chat y una llamada entre dos clientes antes de retirar las entradas de cron y la instalación de Janus dedicadas a PrivateChat. Durante ese primer cambio, la vuelta a .NET se hace restaurando su upstream y su mecanismo de arranque.

## Ejecutar en Windows

Para compilar necesitás Rust 1.93 o posterior con el destino MSVC x64, las herramientas C++ de Visual Studio, Windows SDK, Python 3.12 y Node.js 22 o posterior con npm. El script prepara Meson y Ninja en una carpeta local y empaqueta mediasoup-client en la app. Para ejecutar necesitás WebView2 y una base MariaDB dedicada. Se verificó con MariaDB 11.4. El usuario de la base debe poder aplicar las migraciones al arrancar.

Desde esta carpeta, en PowerShell:

```powershell
./tools/Build-Windows.ps1
$env:PRIVATECHAT_DATABASE_URL = 'mysql://usuario:clave@127.0.0.1:3306/privatechat_rust'
./target/debug/privatechat-server.exe
```

En otra terminal, desde la misma carpeta:

```powershell
./target/debug/privatechat-windows.exe
```

En la app, dejá `ws://127.0.0.1:7810/v1/chat` para conectarte al servidor local y elegí **Crear cuenta** la primera vez. Al abrirla de nuevo, elegí uno de **Tus perfiles**. Cada perfil conserva el usuario y la dirección de ese servidor. Su token se guarda cifrado en el dispositivo y vence a los 30 días de la última renovación. El servidor renueva la sesión al reconectar y cada hora mientras la conexión sigue activa. En **Ajustes → Aplicación**, **Cambiar perfil** conserva la sesión y **Cerrar sesión** vuelve a pedir la contraseña.

En una llamada de sala o privada, abrí **♫ Panel de sonidos**. Los moderadores, administradores y el propietario pueden subir clips de hasta seis segundos con un emoji o una imagen. Cuando alguien reproduce uno, suena en la llamada y su ícono flota durante unos segundos. Marcá **Silenciar sonidos** en la tarjeta de una persona para dejar de recibir sus efectos. La preferencia se guarda en tu cuenta para las próximas llamadas.

El servidor escucha en localhost por defecto. Para conectar desde otra PC, exponé `/v1/chat` mediante un proxy HTTPS con soporte WebSocket y usá `wss://tu-dominio/v1/chat` en la app. La variable `PRIVATECHAT_BIND` configura la dirección y el puerto de escucha del servidor.

El botón **Aa** del editor abre el formato Markdown y la vista previa. Escribí `@` para mencionar a alguien o `:` para buscar emojis del servidor. El selector junto a **Aa** permite agregar emojis y stickers. En mensajes privados, **Leído** indica hasta dónde llegó el otro participante. En **Ajustes → Canales**, los administradores pueden editar la descripción y permitir o quitar la transmisión de audio y video de cada sala de voz.

## Llamadas

Elegí una sala en **Salas de voz** y pulsá **Entrar a la sala**. Desde la barra de la llamada podés activar micrófono, cámara o pantalla. Ctrl+D alterna el micrófono y Ctrl+E la cámara. Al cambiar de canal seguís en la llamada. Cada sala de voz muestra los nombres y avatares de las cuentas conectadas. Podés plegar la lista. Con clic derecho o tocando un nombre se abren sus acciones. Los moderadores pueden arrastrar a participantes de menor rango a otra sala accesible o elegir el destino en el menú, incluso mientras están fuera de la llamada. Para una llamada privada, ingresá el nombre de una cuenta conectada en **Amigos → Contactar por nombre de usuario** y pulsá **Llamar**. Puede aceptar o rechazar desde sus dispositivos. La primera aceptación reserva la llamada para ese dispositivo y el del emisor.

Las pistas viajan por WebRTC y la señalización comparte la conexión autenticada del chat. El servidor Rust crea un router de mediasoup por llamada y lo libera al salir el último participante. Usa Opus para audio y ofrece H.264, VP8, VP9 y AV1. El selector muestra los códecs de envío disponibles en el dispositivo y prioriza H.264. El receptor necesita admitir el códec elegido. Para cambiar una transmisión activa, desactivá la cámara o la pantalla, elegí otro códec y volvé a activarla.

En Windows, **Compartir pantalla** permite elegir cualquiera de los monitores conectados o una ventana por su título. GStreamer captura la fuente seleccionada y FFmpeg actúa como respaldo. El audio se activa en el selector de transmisión. Al elegir una ventana podés compartir sólo el sonido de su aplicación y sus procesos hijos, o elegir explícitamente todo el equipo. El paquete de Windows incluye el componente WASAPI para audio por aplicación. El panel indica la fuente y el motor de video activos.

En Windows, las transmisiones AV1 pasan la textura D3D11 de la captura a WebRTC en WebView2. El emisor adapta el video al ancho de banda y comparte la misma captura con la vista previa. Con H.264, GStreamer o FFmpeg codifican en la GPU y Rust envía los cuadros por WebRTC. El codificador de H.264 ajusta su tasa dentro del máximo elegido según las pérdidas que informa el servidor y atiende las solicitudes de cuadros completos para recuperar la imagen. El codificador también emite un cuadro clave cada dos segundos. Para VP8, VP9 o equipos sin captura D3D11 compatible se utiliza la ruta I420. En la información de un video recibido se pueden consultar los congelamientos, su duración acumulada y la espera en el búfer del receptor.

En **Calidad de transmisión** podés aplicar resolución, fotogramas por segundo, códec y bitrate durante la llamada. Aplicar los cambios vuelve a publicar los videos activos. **Flotar en la app** deja la llamada sobre el chat. Arrastrá el panel desde el asa, o movelo con las flechas cuando el asa tenga foco. **Acoplar** devuelve la llamada a su lugar. En **Transmisiones** cada participante elige las cámaras y pantallas que recibe. La selección es personal y el audio se controla por separado. Arrastrá los títulos o usá las flechas para ordenar los videos. **Destacar**, o un clic sobre el video, coloca el video principal sobre las miniaturas. Con doble clic lo abrís en pantalla completa, y también podés abrir la galería completa. El botón de información superpone las estadísticas sobre el video: códec, resolución, FPS, bitrate, pérdida reciente y RTT. El botón de tres puntos agrega paquetes, jitter y la ruta ICE entre tu dispositivo y el servidor. Las transmisiones de audio muestran el mismo recuadro dentro del panel de la llamada. Las estadísticas se consultan mientras el recuadro está abierto. Un guion indica que todavía no hay una medición disponible. Desde **Anotar**, el presentador habilita el dibujo, elige si los trazos se fijan o desaparecen y puede mostrarlos sobre el escritorio de Windows. Cada participante puede deshacer sus propios trazos y usar la rueda o el gesto de pinza para ampliar un video hasta 8×.

Quien no transmite video aparece como una tarjeta cuadrada con su foto, su nombre y el estado del micrófono. Al tocarla se abren sus controles: volumen de voz y de audio compartido, silencio solo para vos, silencio de sonidos y, para moderadores, las acciones sobre esa persona. Cuando alguien transmite, los mismos controles están en el botón de ajustes de su video. Las tarjetas sin video no se pueden destacar.

En **Ajustes → Voz y dispositivos** podés detectar micrófonos y altavoces, activar RNNoise y ajustar el umbral de voz en dBFS. El medidor muestra el nivel cuando el micrófono está activo o mientras dura **Probar micrófono**, y el umbral se arrastra sobre el mismo medidor. Podés elegir un umbral automático, ajustar el volumen del micrófono y del audio compartido, y asignar una tecla o combinación para hablar. En Windows podés habilitar el atajo en segundo plano mientras el micrófono esté activo. En **Perfil** se puede subir una imagen para el avatar.

El micrófono y la cámara arrancan apagados. Tras reconectar el chat, el cliente vuelve a su llamada de sala con los dispositivos apagados. Las llamadas privadas terminan al colgar o desconectarse un participante.

### Diagnóstico de una pantalla congelada

En **Ajustes → Aplicación → Copiar diagnóstico** se pueden recuperar las últimas 96 muestras y acciones, incluso después de salir de la llamada. El mismo `producerId` identifica la pantalla en ambos clientes y en el servidor. Cada suscripción tiene su propio `consumerId`. Con un emisor actualizado, el informe del receptor incluye la última muestra del emisor con su hora en el reloj del servidor. Las marcas de tiempo de la app y las del servidor provienen de relojes distintos.

En Linux, consultá los eventos de una pantalla con la cuenta del servicio:

```sh
journalctl --user -u privatechat-rust.service --since '15 minutes ago' -o cat | grep screen_health | grep -F 'ID_DEL_PRODUCTOR'
```

Compará dos muestras del mismo productor y consumidor. En el emisor nativo, `captured` cuenta las unidades completas leídas del codificador y `encoded` las que terminaron de enviarse por RTP. `refreshCommands` cuenta los pedidos de cuadro clave que Rust escribió al codificador y `keyFramesSent` cuenta los cuadros IDR H.264 efectivamente enviados. Los registros incluyen el motor, el bitrate objetivo y la resolución. En mediasoup, `sfuIn` contiene las estadísticas de entrada y `sfuConsumer` incluye la salida hacia ese receptor. En la app, `decoded` y `presented` permiten distinguir entrega, decodificación y reproducción. Los contadores de paquetes y cuadros vuelven a empezar al crear una suscripción nueva.

En Linux, `udpPort.socketDrops` es el acumulado del socket de medios desde que se abrió. Un aumento durante el corte indica descartes en el servidor y puede incluir tráfico de otras llamadas. El registro contiene contadores e identificadores de transmisión y omite el contenido de la pantalla, las credenciales y las direcciones de los participantes.

### Red para dos equipos

Para una prueba en una PC, la configuración predeterminada usa `127.0.0.1:7811` para WebRTC. Para dos equipos, configurá las siguientes variables en el servidor antes de iniciarlo.

| Variable | Uso |
| --- | --- |
| `PRIVATECHAT_MEDIA_IP` | Dirección local a la que se enlaza mediasoup, por ejemplo la IP LAN del servidor. |
| `PRIVATECHAT_MEDIA_ANNOUNCE` | IP o nombre accesible para los clientes. Configuralo si escuchás en `0.0.0.0` o publicás detrás de NAT. |
| `PRIVATECHAT_MEDIA_PORT` | Puerto de medios, por defecto `7811`. Permití UDP y TCP en el firewall y redirigí ambos protocolos si usás NAT. |
| `PRIVATECHAT_ICE_SERVERS` | Lista JSON opcional de servidores ICE para los clientes. Para redes que requieren relay, configurá tu TURN con sus campos `urls`, `username` y `credential`. |

### Moderación de salas

En una base nueva, ejecutá `privatechat-server --init-owner USUARIO < archivo-privado` en Linux con la contraseña inicial en la primera línea y la misma variable `PRIVATECHAT_DATABASE_URL` del servicio. En PowerShell usá `Get-Content -LiteralPath $archivoPrivado -TotalCount 1 | privatechat-server --init-owner USUARIO`. El registro público se habilita después de crear al propietario. Las instalaciones con propietario lo conservan. Los permisos y el rango de moderación se calculan a partir de los roles vigentes. Sólo se pueden moderar cuentas de rango inferior. La restricción de audio corta el micrófono y el audio de pantalla de todos los dispositivos de la cuenta. Permitir audio le devuelve el control al participante. Desconectar permite volver a entrar. Al mover a alguien, el cliente se une al destino con la captura apagada. La expulsión impide reingresar mientras dure esa llamada.

## Chat y administración

En **Contacto**, escribí el usuario y elegí **Abrir chat privado**. El destinatario puede estar desconectado. Al pasar sobre un mensaje aparecen **Responder** y el menú de acciones para editar, eliminar o reaccionar. **Ver original** recupera el contexto de una cita. La búsqueda permite consultar la conversación actual o todas las conversaciones a las que tenés acceso.

Los adjuntos admiten hasta 50 MiB. Los clientes intercambian bloques con confirmación por la conexión autenticada. El servidor conserva los bloques en MariaDB y publica el mensaje una vez completada la transferencia. Podés ver una imagen adjunta sin descargarla al disco. **Vista previa** consulta el título y la descripción de una página HTTPS pública. La configuración de avisos por conversación se recuerda en el dispositivo.

En **Ajustes**, accesible desde el avatar o el engranaje, podés editar tu perfil y consultar los miembros. Escape o el botón de cerrar te devuelven a la conversación o sala anterior. En **Amigos** cada cuenta guarda sus contactos y puede escribirles o llamarlos. Los administradores pueden crear canales de texto y de voz, renombrarlos y archivarlos. Los moderadores pueden mover y expulsar miembros de rango inferior y eliminar sus mensajes públicos. El propietario asigna los roles. Las dos cuentas de un chat privado conservan el control de sus propios mensajes.

El instalador de Windows busca actualizaciones al abrir PrivateChat, al recuperar la conexión y cada hora. Descarga en segundo plano y verifica la firma antes de ofrecer **Reiniciar y actualizar**. **Más tarde** permite continuar una llamada. Desde **Ajustes → Aplicación** también se puede iniciar la búsqueda. Para pasar de un ZIP portátil a este canal hace falta ejecutar el instalador una vez.

Para publicar una versión, prepará los componentes multimedia con `tools/Build-Windows.ps1 -Release` y ejecutá desde la carpeta Rust:

```powershell
./tools/Build-WindowsInstaller.ps1 -Version 0.1.2
```

El script usa el canal de producción `https://www.duncan.com.ar/privatechat/windows/latest.json` y la clave pública de `windows/production-update.pub`. En la PC de publicación, la clave privada se guarda cifrada con Windows DPAPI para la cuenta que la creó, en `%LOCALAPPDATA%/PrivateChat/ReleaseSigning/windows.key.dpapi`. Conservá una copia de recuperación de la clave en un almacén seguro antes de cambiar de usuario o reinstalar Windows. Otro equipo de publicación puede usar la misma clave de Tauri mediante `TAURI_SIGNING_PRIVATE_KEY`. Para otro canal, el script acepta `-Feed` y `-PublicKeyFile`. Subí primero el instalador y, después de verificar su descarga, reemplazá `latest.json` de forma atómica.

Para publicar una descarga manual en **Buscar actualización**, definí `PRIVATECHAT_RELEASE_MANIFEST` con la ruta a un JSON local. Cada plataforma admite una entrada como `{"windows":{"version":"0.2.0","url":"https://tu-dominio/PrivateChat.zip","notes":"Cambios de la versión"}}`. Para el paquete móvil usá la clave `harmony`.

## Distribución de los motores de captura

El script de compilación copia FFmpeg al directorio `media` si encuentra una distribución en el equipo. También acepta `-FFmpegRoot` con la carpeta que contiene `bin/ffmpeg.exe`. Para empaquetar GStreamer usá PowerShell 7, las herramientas MSVC y `-GStreamerRuntime` con una distribución MSVC x64. El script selecciona los complementos de captura y sus DLL. Distribuí el ejecutable Windows junto a su carpeta `media`. Los motores se ejecutan únicamente durante la captura nativa.

Para empaquetar la ruta GPU de FFmpeg, pasá `-FFmpegRoot` con la ruta absoluta de una distribución **shared** para Windows x64. Debe incluir las DLL en `bin`, los encabezados en `include`, las bibliotecas de importación de MSVC en `lib`, el filtro `gfxcapture` con selección por `hwnd` y un codificador H.264 o AV1 compatible. El script compila los auxiliares y la biblioteca de vista previa, y obtiene el SDK WebView2 con una versión y un hash fijados. La vista previa usa la API experimental TextureStream. Si el runtime del equipo no la ofrece, el cliente puede usar la ruta de compatibilidad.

## HarmonyOS 7

El proyecto de DevEco está en `harmony/`. Usa ArkWeb para la interfaz y WebRTC para cámara, micrófono y recepción de pantallas. En teléfonos y tabletas el control para emitir la pantalla está oculto. La app pide los permisos de cámara y micrófono cuando se usan.

Desde `windows/` ejecutá `npm ci` y `npm run build` antes de abrir el proyecto móvil. El build genera los recursos locales que se incluyen en el HAP. Para compilar el destino configurado necesitás DevEco Studio o Command Line Tools 26.0.0. Para instalarlo en un teléfono, configurá la firma del producto en DevEco. [Documentación del SDK de Huawei](https://developer.huawei.com/consumer/en/doc/harmonyos-releases/deveco-studio-new-features-2600/)

También podés abrir la interfaz móvil desde `https://tu-dominio/app/`. El directorio `mobile` generado por el build debe estar junto al ejecutable del servidor. El proxy publica `/app/` y `/v1/chat`. La conexión WebRTC requiere que el teléfono alcance la dirección de medios indicada en la sección de red.

## Sincronización

El servidor verifica las credenciales y carga las membresías al abrir el WebSocket. Agrupa las conexiones por canal, conserva el orden de escritura dentro de cada sala y comparte los bytes de cada evento entre los destinatarios. Un cliente que se atrasa y llena su cola puede reconectar y recuperar el estado persistido en MariaDB.

Cada envío lleva un identificador único. La app reutiliza ese identificador al reintentar para evitar mensajes duplicados. Los no leídos se calculan por usuario y canal. La lectura se confirma al llegar al final de la conversación con la ventana enfocada y se sincroniza entre los dispositivos de la cuenta.

## Prueba de integración

La prueba inicia su propio servidor en un puerto libre y crea datos de prueba. Usá una base descartable diferente de la de desarrollo.

```powershell
$env:PRIVATECHAT_TEST_DATABASE_URL = 'mysql://usuario:clave@127.0.0.1:3306/privatechat_test'
cargo test --locked -p privatechat-server --test multichannel -- --ignored
```

Para verificar transmisión y recepción desde dos ventanas con dispositivos sintéticos, instalá `websockets>=15` en tu entorno Python y ejecutá:

```powershell
python tests/windows_calls.py target/debug
```

La prueba comprueba paquetes de audio, fotogramas decodificados, dos pistas de video simultáneas, navegación entre canales, rechazo, aceptación y fin de una llamada privada. Si se define `PRIVATECHAT_TEST_OWNER` con una cuenta propietaria de la base descartable y la contraseña de la prueba, también verifica silencio, expulsión y bloqueo del reingreso.

Para probar la ruta D3D11 con hardware real, ejecutá `python tests/windows_native_screen.py target/debug` con GStreamer empaquetado. Podés pasar como segundo argumento otra carpeta del cliente que tenga únicamente FFmpeg como motor disponible. La prueba verifica la recepción de H.264 y AV1 desde una ventana y el monitor, la vista previa, el códec y el cierre de la ventana compartida.

## Alcance de esta entrega

Los contratos de chat están en `protocol/`, el servidor Tokio/Axum en `server/` y el cliente Tauri en `windows/`. El cliente lleva el WebSocket y la serialización MessagePack en Rust y la vista en HTML, CSS y JavaScript. La distribución de eventos en memoria admite una instancia del servidor.

La prueba `node tests/chat_features.mjs target/debug` cubre acceso privado, cambios de mensajes, reacciones, búsqueda, perfiles y transferencia íntegra de archivos. Si se define `PRIVATECHAT_TEST_OWNER`, también prueba roles, expulsión y archivo de canales. La variable opcional `PRIVATECHAT_TEST_NATIVE_MONITOR=1` habilita una prueba visual del monitor 1 entre clientes locales.

El paquete nativo requiere validación en HarmonyOS 7. Los datos de la aplicación .NET siguen en su esquema original. Las migraciones de esta carpeta actualizan las bases de la versión Rust.
