#include "screen_output.h"
#include <WebView2Experimental.h>
#include <memory>
#include <chrono>

#ifndef RO_E_CLOSED
#define RO_E_CLOSED static_cast<HRESULT>(0x80000013L)
#endif

static bool is_fatal_preview_error(HRESULT hr) {
    return hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET ||
           hr == DXGI_ERROR_DEVICE_HUNG || hr == E_ABORT || hr == RO_E_CLOSED;
}

// Release back to the producer only after a copy. If a browser texture is not
// available this tick, keep the current frame ready for the next draw.
struct ReadyFrame {
    ComPtr<IDXGIKeyedMutex> mutex;
    UINT64 nextKey = 1;
    ~ReadyFrame() {
        if (mutex)
            mutex->ReleaseSync(nextKey);
    }
};

struct DrawGuard {
    bool &flag;
    explicit DrawGuard(bool &value) : flag(value) { flag = true; }
    ~DrawGuard() { flag = false; }
};

struct PendingTexture {
    ComPtr<ICoreWebView2ExperimentalTextureStream> stream;
    ComPtr<ICoreWebView2ExperimentalTexture> texture;
    unsigned *allocated = nullptr;
    bool presented = false;
    ~PendingTexture() {
        if (!presented && stream && texture) {
            if (SUCCEEDED(stream->CloseTexture(texture.Get())) && allocated && *allocated > 0)
                --(*allocated);
        }
    }
};

struct OutMutexGuard {
    ComPtr<IDXGIKeyedMutex> mutex;
    bool locked = true;
    HRESULT release() {
        if (!locked)
            return S_OK;
        locked = false;
        return mutex ? mutex->ReleaseSync(0) : S_OK;
    }
    ~OutMutexGuard() {
        if (locked && mutex)
            mutex->ReleaseSync(0);
    }
};

// All entry points are called on the WebView STA. The stream is scoped to the
// window's actual app origin, and never grants script access to GPU handles.
struct Preview {
    std::wstring id;
    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11Texture2D> source;
    ComPtr<IDXGIKeyedMutex> mutex;
    ComPtr<ICoreWebView2ExperimentalTextureStream> stream;
    D3D11_TEXTURE2D_DESC desc{};
    unsigned allocated = 0;
    UINT interval = 0;
    UINT_PTR timer = 0;
    bool drawing = false;
    bool closed = false;

    void stop_timer() {
        if (timer) {
            KillTimer(nullptr, timer);
            timer = 0;
        }
    }

    ~Preview() {
        closed = true;
        stop_timer();
        if (stream)
            stream->Stop();
    }

    HRESULT draw() {
        if (closed || !stream || !mutex || !context || !source)
            return E_ABORT;
        HRESULT acquireHr = mutex->AcquireSync(1, 0);
        if (acquireHr != S_OK)
            return acquireHr == WAIT_TIMEOUT ? S_FALSE : acquireHr;
        ReadyFrame frame{mutex};
        ComPtr<ICoreWebView2ExperimentalTexture> destination;
        HRESULT hr = stream->GetAvailableTexture(&destination);
        if (FAILED(hr) && !destination && is_fatal_preview_error(hr))
            return hr;
        if (!destination && allocated < 4) {
            hr = stream->CreateTexture(desc.Width, desc.Height, &destination);
            if (SUCCEEDED(hr) && destination)
                ++allocated;
            else if (FAILED(hr))
                return hr;
        }
        if (!destination)
            return hr;
        PendingTexture pending{stream, destination, &allocated};
        ComPtr<IUnknown> resource;
        ComPtr<ID3D11Texture2D> out;
        ComPtr<IDXGIKeyedMutex> outLock;
        check(destination->get_Resource(&resource));
        if (!resource)
            return E_FAIL;
        check(resource.As(&out));
        check(out.As(&outLock));
        HRESULT outAcquire = outLock->AcquireSync(0, 0);
        if (outAcquire != S_OK)
            return outAcquire == WAIT_TIMEOUT ? S_FALSE : outAcquire;
        {
            OutMutexGuard outGuard{outLock};
            context->CopyResource(out.Get(), source.Get());
            check(outGuard.release());
        }
        auto now = std::chrono::steady_clock::now().time_since_epoch();
        check(destination->put_Timestamp(
            std::chrono::duration_cast<std::chrono::microseconds>(now).count()));
        frame.nextKey = 0;
        if (closed || !stream)
            return E_ABORT;
        HRESULT presentHr = stream->PresentTexture(destination.Get());
        if (SUCCEEDED(presentHr))
            pending.presented = true;
        return presentHr;
    }
};

// Intentionally heap-allocated so DllMain(DLL_PROCESS_DETACH) never runs
// KillTimer / COM stream->Stop() / D3D11 Release under the OS Loader Lock.
// Normal shutdown cleans up via close_preview() on the WebView STA thread.
static std::shared_ptr<Preview> *current = nullptr;

static std::shared_ptr<Preview> &current_slot() {
    if (!current)
        current = new std::shared_ptr<Preview>();
    return *current;
}

static void CALLBACK render(HWND, UINT, UINT_PTR timer, DWORD) {
    auto active = current ? *current : nullptr;
    if (!active || active->closed || active->timer != timer || active->drawing)
        return;
    DrawGuard guard(active->drawing);
    try {
        HRESULT hr = active->draw();
        if (is_fatal_preview_error(hr))
            active->stop_timer();
    } catch (const GraphicsError &e) {
        if (is_fatal_preview_error(e.status))
            active->stop_timer();
    } catch (const std::exception &) { /* device lost; continue publishing unless fatal */
    }
}

extern "C" __declspec(dllexport) HRESULT start_preview_at_fps(IUnknown *environment, const wchar_t *id,
                                                       const wchar_t *origin, DWORD pid,
                                                       uint64_t remoteHandle, LUID luid, UINT fps, int *step) try {
    if (step)
        *step = 0;
    if (!environment || !id || !*id || !origin || !*origin || !step || !fps || fps > 60)
        return E_INVALIDARG;
    auto p = std::make_shared<Preview>();
    // Poll between capture frames as well: missing a ready texture by a single
    // tick must not hold it for another complete frame period.
    p->interval = (1000 + fps) / (2 * fps);
    p->id = id;
    ComPtr<ICoreWebView2ExperimentalEnvironment12> env;
    *step = 1;
    check(environment->QueryInterface(IID_PPV_ARGS(&env)));
    ComPtr<IDXGIFactory1> factory;
    *step = 2;
    check(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
    ComPtr<IDXGIAdapter1> adapter;
    for (UINT i = 0;; ++i) {
        check(factory->EnumAdapters1(i, adapter.ReleaseAndGetAddressOf()));
        DXGI_ADAPTER_DESC1 d{};
        check(adapter->GetDesc1(&d));
        if (d.AdapterLuid.HighPart == luid.HighPart && d.AdapterLuid.LowPart == luid.LowPart)
            break;
    }
    *step = 3;
    check(D3D11CreateDevice(adapter.Get(), D3D_DRIVER_TYPE_UNKNOWN, nullptr,
                            D3D11_CREATE_DEVICE_BGRA_SUPPORT, nullptr, 0, D3D11_SDK_VERSION, &p->device,
                            nullptr, &p->context));
    *step = 4;
    HANDLE process = OpenProcess(PROCESS_DUP_HANDLE, FALSE, pid);
    if (!process)
        return HRESULT_FROM_WIN32(GetLastError());
    HANDLE local = nullptr;
    BOOL ok = DuplicateHandle(process, reinterpret_cast<HANDLE>(remoteHandle), GetCurrentProcess(),
                              &local, 0, FALSE, DUPLICATE_SAME_ACCESS);
    HRESULT status = ok ? S_OK : HRESULT_FROM_WIN32(GetLastError());
    CloseHandle(process);
    check(status);
    *step = 5;
    ComPtr<ID3D11Device1> dev;
    status = p->device.As(&dev);
    if (SUCCEEDED(status))
        status = dev->OpenSharedResource1(local, IID_PPV_ARGS(&p->source));
    CloseHandle(local);
    check(status);
    p->source->GetDesc(&p->desc);
    check(p->source.As(&p->mutex));

    // Reset any existing preview before creating the new stream and timer.
    if (auto old = std::move(current_slot())) {
        old->closed = true;
        old->stop_timer();
    }

    *step = 6;
    check(env->CreateTextureStream(id, p->device.Get(), &p->stream));
    *step = 7;
    check(p->stream->AddAllowedOrigin(origin, FALSE));
    p->timer = SetTimer(nullptr, 0, p->interval, render);
    if (!p->timer) {
        const DWORD err = GetLastError();
        return err ? HRESULT_FROM_WIN32(err) : E_FAIL;
    }
    current_slot() = std::move(p);
    return S_OK;
} catch (const GraphicsError &e) {
    return e.status;
} catch (const std::exception &) {
    return E_FAIL;
}

extern "C" __declspec(dllexport) void set_preview_visible(const wchar_t *id, int visible) {
    if (!id || !current)
        return;
    auto active = *current;
    if (!active || active->closed || active->id != id)
        return;
    if (!visible) {
        active->stop_timer();
    } else if (!active->timer) {
        active->timer = SetTimer(nullptr, 0, active->interval, render);
    }
}

extern "C" __declspec(dllexport) void close_preview(const wchar_t *id) {
    if (!id || !current)
        return;
    if (*current && (*current)->id == id) {
        auto old = std::move(*current);
        old->closed = true;
        old->stop_timer();
    }
}
