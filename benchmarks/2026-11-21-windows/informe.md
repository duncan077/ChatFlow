# Consumo de PrivateChat en Windows

**21 de noviembre de 2026.** Dos clientes de escritorio conectados al servidor de su propia versión. Los valores corresponden a las medianas de tres intervalos consecutivos de 15 segundos por escenario.

## Consumo por cliente

La CPU se expresa como porcentaje de un procesador lógico. En este equipo, 100 % en la tabla equivale al 6,25 % de la capacidad total. La memoria es privada comprometida en MiB del proceso de la app y de todo su árbol WebView2. En cada intervalo se promediaron los dos clientes.

| Escenario | .NET CPU | Rust CPU | .NET MiB | Rust MiB |
|---|---:|---:|---:|---:|
| Chat en reposo | 1,1 | 0,1 | 417 | 287 |
| Chat con mensajes | 24,3 | 2,8 | 487 | 287 |
| Voz | 6,2 | 7,1 | 654 | 366 |
| Voz y cámara | 15,0 | 15,3 | 680 | 347 |

## Consumo del servidor

Incluye el servidor de aplicación con su motor de llamadas. Para .NET se sumó el proceso Janus de su contenedor. Rust ejecutó mediasoup en el proceso del servidor. Aquí la memoria corresponde al conjunto residente del proceso nativo de Windows más el RSS de Janus cuando corresponde. MariaDB se muestra aparte.

| Escenario | .NET + Janus CPU | Rust + mediasoup CPU | .NET + Janus MiB | Rust + mediasoup MiB |
|---|---:|---:|---:|---:|
| Chat en reposo | 0,9 | 0,0 | 210 | 35 |
| Chat con mensajes | 5,5 | 0,5 | 221 | 35 |
| Voz | 2,4 | 0,5 | 239 | 45 |
| Voz y cámara | 4,2 | 1,3 | 229 | 45 |

| Escenario | CPU ASP.NET | CPU Janus | Janus MiB residentes | CPU MariaDB con .NET | CPU MariaDB con Rust | MariaDB MiB con .NET / Rust |
|---|---:|---:|---:|---:|---:|---:|
| Chat en reposo | 0,5 | 0,4 | 43 | 0,0 | 0,0 | 116 / 121 |
| Chat con mensajes | 5,1 | 0,4 | 43 | 0,3 | 0,4 | 116 / 121 |
| Voz | 0,7 | 1,7 | 45 | 0,0 | 0,0 | 116 / 121 |
| Voz y cámara | 1,4 | 2,8 | 45 | 0,0 | 0,0 | 121 / 122 |

## Carga y calidad recibida

- Chat con cinco salas visibles, dos cuentas y mensajes alternados entre los clientes en General. Se enviaron 2 mensajes por segundo, 90 por versión durante la carga. Se verificó la entrega en ambos sentidos y se contaron 94 mensajes persistidos por versión al incluir los cuatro mensajes de calentamiento de las dos sesiones.
- Llamada de voz bidireccional con micrófonos sintéticos. En el último escenario ambas cámaras transmitieron el mismo patrón de movimiento de 640 × 360 a 24 FPS, generado con FFmpeg. Se comprobó la recepción de paquetes Opus y el avance de los contadores de cuadros decodificados.

| Video recibido por cliente | Códec | Resolución recibida | FPS informados por WebRTC, mín.–máx. |
|---|---|---|---:|
| .NET + Janus | H.264 | 640 × 360 | 24–24 |
| Rust + mediasoup | H.264 | 640 × 360 | 23–25 |

Las lecturas se tomaron al inicio y al final de cada intervalo en ambos clientes. La mediana fue de 24 FPS en las dos versiones.

## Condiciones de la medición

- Windows 11 Pro, compilación 26300, Ryzen 7 7800X3D de 8 núcleos y 16 procesadores lógicos, 32 GB de RAM y WebView2 157.0.4341.60. Ambas versiones se compilaron en Release desde este repositorio.
- Se ejecutó primero .NET MAUI Blazor Hybrid con ASP.NET Core, MagicOnion y Janus 1.1.2. Después se ejecutó Tauri con Tokio, Axum y mediasoup 0.33.2. Cada versión usó dos procesos de cliente y dos perfiles WebView2 independientes con un área de contenido de 990 × 650 y las mismas opciones de actividad en segundo plano.
- Tráfico local. Las aplicaciones Windows se ejecutaron en el host. Janus y MariaDB 11.4.13 se ejecutaron en Docker Desktop. Ambas versiones usaron bases separadas de la misma instancia temporal de MariaDB. Su memoria incluye caché acumulada entre las pruebas. El proceso Janus se mantuvo disponible en reposo para la versión anterior.
- Para Windows se muestrearon los tiempos acumulados de CPU y la memoria del árbol de procesos cada segundo. Para Janus y MariaDB se leyeron los contadores del proceso Linux y su RSS antes y después de cada intervalo. Las cifras excluyen el controlador de la prueba, el escritorio y la infraestructura de Docker.
- Reposo, chat y voz se midieron consecutivamente. La muestra de cámara se tomó en una sesión nueva para cada versión, con una llamada de voz establecida y 15 segundos de calentamiento después de activar el video en ambos sentidos. Las cifras describen dos participantes en este equipo. La capacidad máxima, el consumo de GPU y la captura de pantalla requieren cargas específicas.

## Variación entre intervalos

Mínimo y máximo de CPU por cliente, tras promediar los dos participantes en cada intervalo. Un valor redondeado a 0,0 indica que el contador registró menos de 0,05 puntos en la escala utilizada.

| Escenario | .NET | Rust |
|---|---:|---:|
| Chat en reposo | 0,8–1,5 % | 0,0–0,6 % |
| Chat con mensajes | 13,9–27,4 % | 2,6–6,4 % |
| Voz | 5,5–7,3 % | 7,1–8,3 % |
| Voz y cámara | 14,5–16,4 % | 9,9–16,9 % |

## Repetición

El [controlador de la prueba](../../tests/windows_resource_benchmark.py) contiene el muestreo, la carga y las comprobaciones. Se conservaron [las muestras de .NET](legacy.json) y [las de Rust](rust.json), incluidos los procesos contados y los contadores WebRTC de cada cliente.

La prueba usa una copia de ChatAppBlazor y de ChatServer en `rust/target/resource-benchmark`, compilada para Windows x64 y .NET 11. En la copia del cliente se apuntó gRPC a `http://127.0.0.1:51692`, HTTP a `http://127.0.0.1:51693` y se aisló el prefijo de credenciales de MAUI. El ejecutable Rust se toma de `rust/target/release`. El controlador espera los contenedores temporales `privatechat-bench-db` y `privatechat-bench-janus`, con los puertos y bases que figuran en el código.

```powershell
ffmpeg -f lavfi -i testsrc=size=640x360:rate=24 -frames:v 48 -pix_fmt yuv420p rust/target/resource-benchmark/camera.y4m
python rust/tests/windows_resource_benchmark.py legacy --prepare
python rust/tests/windows_resource_benchmark.py rust --prepare
python rust/tests/windows_resource_benchmark.py legacy --through-voice
python rust/tests/windows_resource_benchmark.py rust --through-voice
python rust/tests/windows_resource_benchmark.py legacy --resume-video
python rust/tests/windows_resource_benchmark.py rust --resume-video
```
