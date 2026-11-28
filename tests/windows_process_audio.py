"""Check that per-process loopback includes one audible source and excludes another."""
import array
import cmath
from contextlib import ExitStack
import io
import math
from pathlib import Path
import subprocess
import sys
import threading
import time
import wave
import winsound


def tone(hz):
    pcm = array.array("h", (round(180 * math.sin(2 * math.pi * hz * i / 48000)) for i in range(48000)))
    memory = io.BytesIO()
    with wave.open(memory, "wb") as wav:
        wav.setparams((1, 2, 48000, 0, "NONE", ""))
        wav.writeframes(pcm.tobytes())
    print("ready", flush=True)
    sys.stdin.buffer.read(1)
    for _ in range(3):
        winsound.PlaySound(memory.getvalue(), winsound.SND_MEMORY)


def energy(samples, hz):
    factor = cmath.exp(-2j * math.pi * hz / 48000)
    return abs(sum(s * factor**i for i, s in enumerate(samples))) / len(samples)


def check(directory):
    with ExitStack() as cleanup:
        def start(args):
            child = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                     creationflags=subprocess.CREATE_NO_WINDOW)
            def stop():
                if child.poll() is None:
                    child.kill()
                child.wait(5)
            cleanup.callback(stop)
            return child
        source, other = [start([sys.executable, __file__, "--tone", str(hz)]) for hz in (440, 1200)]
        for player in (source, other):
            assert player.stdout.readline().strip() == b"ready"
        # Capture both processes independently while their sounds overlap.
        tracks = []
        for player in (source, other):
            helper = start([str(Path(directory).resolve()/"privatechat-windows.exe"), "--capture-process-audio", str(player.pid)])
            data = bytearray()
            def read(proc=helper, output=data):
                while chunk := proc.stdout.read(3840):
                    output.extend(chunk)
            reader = threading.Thread(target=read, daemon=True)
            reader.start()
            tracks.append((helper, reader, data))
        time.sleep(1.2)
        for player in (source, other):
            player.stdin.write(b"x")
            player.stdin.flush()
        for player in (source, other):
            assert player.wait(12)==0
        for (helper, reader, data), hz, excluded in zip(tracks, (440,1200), (1200,440)):
            helper.stdin.close()
            helper.wait(5)
            reader.join(2)
            assert b"Application Loopback" not in data[:4096], "Se recibieron diagnósticos en el canal PCM"
            samples = array.array("h")
            samples.frombytes(data[:len(data)//4*4])
            left = samples[::2]
            blocks = [left[i:i+4800] for i in range(0,len(left)-4800,4800)]
            assert blocks, "No se recibió PCM"
            wanted = max(energy(b,hz) for b in blocks)
            unwanted = max(energy(b,excluded) for b in blocks)
            print(f"{hz} Hz: {wanted:.2f}, otra aplicación: {unwanted:.2f}")
            assert wanted > 1 and wanted > 10 * unwanted, "Las fuentes no quedaron aisladas"
    print("PASS per-process PCM routing and exclusion")


if __name__ == "__main__":
    if sys.argv[1] == "--tone":
        tone(int(sys.argv[2]))
    else:
        check(sys.argv[1])
