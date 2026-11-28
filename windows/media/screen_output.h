#pragma once
#include <windows.h>
#include <d3d11_1.h>
#include <d3d10.h>
#include <dxgi1_2.h>
#include <wrl/client.h>
#include <cstdint>
#include <stdexcept>
#include <cstdio>
#include <string>
#include <chrono>
#include <algorithm>
using Microsoft::WRL::ComPtr;

struct GraphicsError : public std::runtime_error {
    HRESULT status;
    GraphicsError(HRESULT value, const char *message) : std::runtime_error(message), status(value) {}
};
inline void check(HRESULT value) {
    if (FAILED(value)) {
        char error[64];
        sprintf_s(error, "D3D11/WebView2 HRESULT 0x%08lx", static_cast<unsigned long>(value));
        throw GraphicsError(value, error);
    }
}

inline void write_pipe(const void *data, DWORD size) {
    auto src = static_cast<const BYTE *>(data);
    while (size) {
        DWORD written;
        if (!WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), src, size, &written, nullptr) || !written)
            throw std::runtime_error("Capture pipe closed");
        src += written;
        size -= written;
    }
}

inline void write_sample(const void *data, uint32_t size, uint16_t width, uint16_t height) {
    if (!size || size > 16 * 1024 * 1024)
        throw std::runtime_error("Invalid encoded frame length");
    auto elapsed = std::chrono::steady_clock::now().time_since_epoch();
    uint64_t micros = std::chrono::duration_cast<std::chrono::microseconds>(elapsed).count();
    write_pipe(&micros, sizeof(micros));
    write_pipe(&size, sizeof(size));
    write_pipe(&width, sizeof(width));
    write_pipe(&height, sizeof(height));
    write_pipe(data, size);
}

// Only the parent owns the write end. Coalesce refresh requests while a frame is encoding.
struct CaptureControl { bool keyframe = false; uint32_t kbps = 0; };
// Reduce the encoded image while the capture and its local preview keep their size.
inline unsigned encode_divisor(unsigned width, unsigned initial, unsigned target, unsigned current) {
    // A larger picture needs a new IDR. Wait for real headroom before switching back.
    if (width >= 1280 && (target * 5 <= initial || (current == 4 && target * 3 < initial))) return 4;
    if (width >= 960 && (target * 3 <= initial * 2 || (current >= 2 && target * 5 < initial * 4))) return 2;
    return 1;
}
inline unsigned scaled_dimension(unsigned pixels, unsigned divisor) {
    if (!divisor)
        divisor = 1;
    const unsigned even = pixels & ~1u;
    const unsigned scaled = (pixels / divisor) & ~1u;
    if (even <= 64u)
        return even >= 2u ? even : 2u;
    return (std::max)(64u, scaled);
}
inline CaptureControl capture_control() {
    HANDLE control = GetStdHandle(STD_INPUT_HANDLE);
    CaptureControl result;
    if (!control || control == INVALID_HANDLE_VALUE)
        return result;
    for (;;) {
        DWORD pending = 0, read = 0;
        if (!PeekNamedPipe(control, nullptr, 0, nullptr, &pending, nullptr)) {
            const DWORD err = GetLastError();
            if (err == ERROR_BROKEN_PIPE || err == ERROR_PIPE_NOT_CONNECTED)
                throw std::runtime_error("Control pipe closed");
            break;
        }
        if (pending < sizeof(uint32_t))
            break;
        uint32_t messages[16];
        const DWORD to_read = (std::min)(pending & ~DWORD(3), DWORD(sizeof(messages)));
        if (!ReadFile(control, messages, to_read, &read, nullptr)) {
            const DWORD err = GetLastError();
            if (err == ERROR_BROKEN_PIPE || err == ERROR_PIPE_NOT_CONNECTED)
                throw std::runtime_error("Control pipe closed");
            break;
        }
        if (read < sizeof(uint32_t))
            break;
        for (size_t i = 0; i < read / sizeof(uint32_t); ++i) {
            if (messages[i] == 0)
                result.keyframe = true;
            else if (messages[i] >= 128 && messages[i] <= 20000)
                result.kbps = messages[i];
        }
    }
    return result;
}

struct KeyedMutexGuard {
    ComPtr<IDXGIKeyedMutex> mutex;
    UINT64 fallbackKey = 0;
    bool locked = false;
    bool try_acquire(const ComPtr<IDXGIKeyedMutex> &m, UINT64 acquireKey, UINT64 onErrorKey) {
        if (!m || m->AcquireSync(acquireKey, 0) != S_OK)
            return false;
        mutex = m;
        fallbackKey = onErrorKey;
        locked = true;
        return true;
    }
    HRESULT release(UINT64 key) {
        if (!locked)
            return S_OK;
        locked = false;
        return mutex->ReleaseSync(key);
    }
    ~KeyedMutexGuard() {
        if (locked && mutex)
            mutex->ReleaseSync(fallbackKey);
    }
};

// The parent duplicates this unnamed NT handle from its own child process.
// A texture waiting for display is never overwritten or queued behind the encoder.
class PreviewSurface {
    ComPtr<ID3D11DeviceContext> context;
    ComPtr<ID3D11Texture2D> shared;
    ComPtr<IDXGIKeyedMutex> mutex;
    HANDLE handle = nullptr;
    ComPtr<ID3D11VideoDevice> video;
    ComPtr<ID3D11VideoContext> videoContext;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    ComPtr<ID3D11VideoProcessor> convert;
    ComPtr<ID3D11VideoProcessorOutputView> nv12;
    DXGI_FORMAT sourceFormat = DXGI_FORMAT_UNKNOWN;
    UINT sourceWidth = 0;
    UINT sourceHeight = 0;
    UINT targetWidth = 0;
    UINT targetHeight = 0;

    static void create_conversion(ID3D11Device *device,
                                  const ComPtr<ID3D11DeviceContext> &ctx,
                                  const ComPtr<ID3D11Texture2D> &targetTex,
                                  UINT inWidth,
                                  UINT inHeight,
                                  UINT outWidth,
                                  UINT outHeight,
                                  ComPtr<ID3D11VideoDevice> &outVideo,
                                  ComPtr<ID3D11VideoContext> &outVideoContext,
                                  ComPtr<ID3D11VideoProcessorEnumerator> &outFormats,
                                  ComPtr<ID3D11VideoProcessor> &outConvert,
                                  ComPtr<ID3D11VideoProcessorOutputView> &outNv12) {
        check(device->QueryInterface(IID_PPV_ARGS(&outVideo)));
        check(ctx.As(&outVideoContext));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC content{};
        content.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        content.InputWidth = inWidth;
        content.InputHeight = inHeight;
        content.OutputWidth = outWidth;
        content.OutputHeight = outHeight;
        content.InputFrameRate = content.OutputFrameRate = {30, 1};
        content.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(outVideo->CreateVideoProcessorEnumerator(&content, &outFormats));
        check(outVideo->CreateVideoProcessor(outFormats.Get(), 0, &outConvert));
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC target{};
        target.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
        check(outVideo->CreateVideoProcessorOutputView(targetTex.Get(), outFormats.Get(), &target, &outNv12));
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE rgb{}, yuv{};
        yuv.YCbCr_Matrix = 1; // BT.709
        outVideoContext->VideoProcessorSetStreamColorSpace(outConvert.Get(), 0, &rgb);
        outVideoContext->VideoProcessorSetOutputColorSpace(outConvert.Get(), &yuv);
        outVideoContext->VideoProcessorSetStreamFrameFormat(outConvert.Get(), 0,
                                                            D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
    }

  public:
    ~PreviewSurface() {
        if (handle)
            CloseHandle(handle);
    }
    void submit(ID3D11Texture2D *source, UINT subresource = 0) {
        if (!source)
            throw std::runtime_error("Missing capture texture");
        D3D11_TEXTURE2D_DESC srcDesc{};
        source->GetDesc(&srcDesc);
        const UINT mips = srcDesc.MipLevels ? srcDesc.MipLevels : 1u;
        const UINT slices = srcDesc.ArraySize ? srcDesc.ArraySize : 1u;
        if (subresource >= mips * slices)
            return;
        if (!shared) {
            const bool rgb = srcDesc.Format == DXGI_FORMAT_B8G8R8A8_UNORM;
            if (!rgb && srcDesc.Format != DXGI_FORMAT_NV12)
                throw std::runtime_error("Unsupported capture texture");
            const UINT alignedWidth = srcDesc.Width & ~1u;
            const UINT alignedHeight = srcDesc.Height & ~1u;
            if (alignedWidth < 2 || alignedHeight < 2)
                throw std::runtime_error("Invalid capture texture dimensions");

            ComPtr<ID3D11Device> device;
            source->GetDevice(&device);
            if (!device)
                throw std::runtime_error("Missing D3D11 device");
            ComPtr<ID3D11DeviceContext> localContext;
            device->GetImmediateContext(&localContext);
            if (!localContext)
                throw std::runtime_error("Missing D3D11 device context");
            ComPtr<ID3D10Multithread> threads;
            check(localContext.As(&threads));
            threads->SetMultithreadProtected(TRUE);

            D3D11_TEXTURE2D_DESC desc = srcDesc;
            desc.Width = alignedWidth;
            desc.Height = alignedHeight;
            desc.Format = DXGI_FORMAT_NV12;
            desc.ArraySize = desc.MipLevels = 1;
            desc.MiscFlags = D3D11_RESOURCE_MISC_SHARED_NTHANDLE | D3D11_RESOURCE_MISC_SHARED_KEYEDMUTEX;
            desc.BindFlags = rgb ? D3D11_BIND_RENDER_TARGET : 0;
            desc.Usage = D3D11_USAGE_DEFAULT;
            desc.CPUAccessFlags = 0;

            ComPtr<ID3D11Texture2D> localShared;
            check(device->CreateTexture2D(&desc, nullptr, &localShared));

            ComPtr<ID3D11VideoDevice> localVideo;
            ComPtr<ID3D11VideoContext> localVideoContext;
            ComPtr<ID3D11VideoProcessorEnumerator> localFormats;
            ComPtr<ID3D11VideoProcessor> localConvert;
            ComPtr<ID3D11VideoProcessorOutputView> localNv12;
            if (rgb) {
                create_conversion(device.Get(), localContext, localShared,
                                  srcDesc.Width, srcDesc.Height, alignedWidth, alignedHeight,
                                  localVideo, localVideoContext, localFormats, localConvert, localNv12);
            }

            ComPtr<IDXGIKeyedMutex> localMutex;
            check(localShared.As(&localMutex));
            ComPtr<IDXGIResource1> resource;
            check(localShared.As(&resource));

            struct HandleGuard {
                HANDLE h = nullptr;
                ~HandleGuard() {
                    if (h)
                        CloseHandle(h);
                }
                HANDLE release() {
                    HANDLE out = h;
                    h = nullptr;
                    return out;
                }
            } localHandle;
            check(resource->CreateSharedHandle(
                nullptr, DXGI_SHARED_RESOURCE_READ | DXGI_SHARED_RESOURCE_WRITE, nullptr, &localHandle.h));

            ComPtr<IDXGIDevice> dxgi;
            ComPtr<IDXGIAdapter> adapter;
            DXGI_ADAPTER_DESC info{};
            check(device.As(&dxgi));
            check(dxgi->GetAdapter(&adapter));
            check(adapter->GetDesc(&info));
            write_pipe("D3P3", 4);
            write_pipe(&info.AdapterLuid, sizeof(LUID));
            uint64_t raw = reinterpret_cast<uintptr_t>(localHandle.h);
            write_pipe(&raw, sizeof(raw));

            // Commit atomically only after every D3D11/DXGI/pipe step succeeds.
            context = std::move(localContext);
            shared = std::move(localShared);
            mutex = std::move(localMutex);
            handle = localHandle.release();
            video = std::move(localVideo);
            videoContext = std::move(localVideoContext);
            formats = std::move(localFormats);
            convert = std::move(localConvert);
            nv12 = std::move(localNv12);
            sourceFormat = srcDesc.Format;
            sourceWidth = srcDesc.Width;
            sourceHeight = srcDesc.Height;
            targetWidth = alignedWidth;
            targetHeight = alignedHeight;
        } else {
            if (srcDesc.Format != sourceFormat || (srcDesc.Width & ~1u) < 2 || (srcDesc.Height & ~1u) < 2)
                return;
            if (srcDesc.Width != sourceWidth || srcDesc.Height != sourceHeight) {
                if (convert) {
                    ComPtr<ID3D11Device> device;
                    source->GetDevice(&device);
                    if (!device)
                        return;
                    ComPtr<ID3D11VideoDevice> localVideo;
                    ComPtr<ID3D11VideoContext> localVideoContext;
                    ComPtr<ID3D11VideoProcessorEnumerator> localFormats;
                    ComPtr<ID3D11VideoProcessor> localConvert;
                    ComPtr<ID3D11VideoProcessorOutputView> localNv12;
                    try {
                        create_conversion(device.Get(), context, shared,
                                          srcDesc.Width, srcDesc.Height, targetWidth, targetHeight,
                                          localVideo, localVideoContext, localFormats, localConvert, localNv12);
                        video = std::move(localVideo);
                        videoContext = std::move(localVideoContext);
                        formats = std::move(localFormats);
                        convert = std::move(localConvert);
                        nv12 = std::move(localNv12);
                        sourceWidth = srcDesc.Width;
                        sourceHeight = srcDesc.Height;
                    } catch (const std::exception &) {
                        return;
                    }
                } else {
                    return;
                }
            }
        }
        // Replace an unread texture with the most recent capture when the
        // WebView is between draws. Never wait for an in-progress GPU read.
        KeyedMutexGuard lock;
        if (!lock.try_acquire(mutex, 0, 0) && !lock.try_acquire(mutex, 1, 0))
            return;
        if (convert) {
            D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC view{};
            view.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
            view.Texture2D.ArraySlice = subresource;
            ComPtr<ID3D11VideoProcessorInputView> input;
            check(video->CreateVideoProcessorInputView(source, formats.Get(), &view, &input));
            D3D11_VIDEO_PROCESSOR_STREAM stream{};
            stream.Enable = TRUE;
            stream.pInputSurface = input.Get();
            check(videoContext->VideoProcessorBlt(convert.Get(), nv12.Get(), 0, 1, &stream));
        } else {
            D3D11_BOX box{0, 0, 0, targetWidth, targetHeight, 1};
            context->CopySubresourceRegion(shared.Get(), 0, 0, 0, 0, source, subresource, &box);
        }
        check(lock.release(1));
    }
};
