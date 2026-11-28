#include "screen_output.h"
#include <vector>

// The GLib/GStreamer C functions used here take only opaque objects and
// fixed-width scalars. Resolve them from the runtime beside this executable.
template <class Fn> Fn symbol(HMODULE module, const char *name) {
    if (!module)
        throw std::runtime_error(std::string("Missing module for ") + name);
    auto proc = GetProcAddress(module, name);
    if (!proc)
        throw std::runtime_error(name);
    return reinterpret_cast<Fn>(proc);
}

static HMODULE load_module(const wchar_t *file, const char *label) {
    HMODULE mod = LoadLibraryW(file);
    if (!mod) {
        char msg[160];
        sprintf_s(msg, "Failed to load %s (error %lu)", label, static_cast<unsigned long>(GetLastError()));
        throw std::runtime_error(msg);
    }
    return mod;
}

static unsigned parse_uint_arg(const char *arg, const char *name, unsigned min_val, unsigned max_val) {
    if (!arg || !*arg || arg[0] == '-' || arg[0] == '+')
        throw std::runtime_error(std::string("Invalid ") + name);
    size_t pos = 0;
    unsigned long value = std::stoul(arg, &pos, 10);
    if (arg[pos] != '\0' || value < min_val || value > max_val)
        throw std::runtime_error(std::string("Out-of-range ") + name);
    return static_cast<unsigned>(value);
}

struct GstGuard {
    void *ptr = nullptr;
    void (*unref)(void *) = nullptr;
    ~GstGuard() { reset(); }
    void reset() {
        if (ptr && unref) {
            unref(ptr);
            ptr = nullptr;
        }
    }
};

struct PipelineGuard {
    void *pipeline = nullptr;
    int (*set_state)(void *, int) = nullptr;
    void (*unref)(void *) = nullptr;
    ~PipelineGuard() {
        if (pipeline) {
            if (set_state)
                set_state(pipeline, 1); // GST_STATE_NULL
            if (unref)
                unref(pipeline);
        }
    }
};

int main(int argc, char **argv) try {
    if (argc != 6)
        return 2;
    const unsigned width = parse_uint_arg(argv[2], "width", 64, 7680);
    const unsigned height = parse_uint_arg(argv[3], "height", 64, 4320);
    const unsigned initial = parse_uint_arg(argv[4], "initial bitrate", 128, 20000);
    const unsigned fps = parse_uint_arg(argv[5], "fps", 1, 120);
    SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_APPLICATION_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    auto core = load_module(L"gstreamer-1.0-0.dll", "gstreamer-1.0-0.dll");
    auto app = load_module(L"gstapp-1.0-0.dll", "gstapp-1.0-0.dll");
    auto video = load_module(L"gstvideo-1.0-0.dll", "gstvideo-1.0-0.dll");
    auto d3d = load_module(L"gstd3d11-1.0-0.dll", "gstd3d11-1.0-0.dll");
    auto gobject = load_module(L"gobject-2.0-0.dll", "gobject-2.0-0.dll");
    using Obj = void *;
    auto init = symbol<void (*)(int *, char ***)>(core, "gst_init");
    auto key_unit = symbol<Obj (*)(uint64_t, int, unsigned)>(video, "gst_video_event_new_upstream_force_key_unit");
    auto send_event = symbol<int (*)(Obj, Obj)>(core, "gst_element_send_event");
    auto parse = symbol<Obj (*)(const char *, Obj *)>(core, "gst_parse_launch");
    auto find = symbol<Obj (*)(Obj, const char *)>(core, "gst_bin_get_by_name");
    auto state = symbol<int (*)(Obj, int)>(core, "gst_element_set_state");
    auto obj_unref = symbol<void (*)(Obj)>(core, "gst_object_unref");
    auto pull = symbol<Obj (*)(Obj, uint64_t)>(app, "gst_app_sink_try_pull_sample");
    auto buffer = symbol<Obj (*)(Obj)>(core, "gst_sample_get_buffer");
    auto release = symbol<void (*)(Obj)>(core, "gst_sample_unref");
    auto memory = symbol<Obj (*)(Obj, unsigned)>(core, "gst_buffer_peek_memory");
    auto resource = symbol<ID3D11Resource *(*)(Obj)>(d3d, "gst_d3d11_memory_get_resource_handle");
    auto index = symbol<unsigned (*)(Obj)>(d3d, "gst_d3d11_memory_get_subresource_index");
    auto size = symbol<size_t (*)(Obj)>(core, "gst_buffer_get_size");
    auto extract = symbol<size_t (*)(Obj, size_t, void *, size_t)>(core, "gst_buffer_extract");
    auto parse_caps = symbol<Obj (*)(const char *)>(core, "gst_caps_from_string");
    auto free_caps = symbol<void (*)(Obj)>(core, "gst_caps_unref");
    auto sample_caps = symbol<Obj (*)(Obj)>(core, "gst_sample_get_caps");
    auto structure = symbol<Obj (*)(Obj, unsigned)>(core, "gst_caps_get_structure");
    auto get_int = symbol<int (*)(Obj, const char *, int *)>(core, "gst_structure_get_int");
    auto set_property = symbol<void (*)(Obj, const char *, ...)>(gobject, "g_object_set");
    init(nullptr, nullptr);
    Obj error = nullptr;
    PipelineGuard pipeline{parse(argv[1], &error), state, obj_unref};
    if (error || !pipeline.pipeline)
        throw std::runtime_error("Invalid capture pipeline");
    GstGuard preview{find(pipeline.pipeline, "preview"), obj_unref};
    GstGuard encoded{find(pipeline.pipeline, "encoded"), obj_unref};
    GstGuard encoder{find(pipeline.pipeline, "encoder"), obj_unref};
    GstGuard encode_size{find(pipeline.pipeline, "encode_size"), obj_unref};
    if (!preview.ptr || state(pipeline.pipeline, 4) == 0)
        return 3; // GST_STATE_PLAYING
    PreviewSurface surface;
    std::vector<BYTE> frame;
    bool ready = false;
    unsigned divisor = 1;
    for (;;) {
        if (encoder.ptr) {
            auto control = capture_control();
            if (control.kbps) {
                set_property(encoder.ptr, "bitrate", control.kbps, nullptr);
                const unsigned next = encode_divisor(width, initial, control.kbps, divisor);
                if (next != divisor && encode_size.ptr) {
                    const auto desc = std::string("video/x-raw(memory:D3D11Memory),format=NV12,width=")
                        + std::to_string(scaled_dimension(width, next)) + ",height=" + std::to_string(scaled_dimension(height, next))
                        + ",framerate=" + std::to_string(fps) + "/1";
                    GstGuard caps{parse_caps(desc.c_str()), free_caps};
                    if (!caps.ptr)
                        throw std::runtime_error("Invalid adaptive capture size");
                    set_property(encode_size.ptr, "caps", caps.ptr, nullptr);
                    divisor = next;
                    control.keyframe = true;
                }
            }
            if (control.keyframe && encoded.ptr) {
                auto ev = key_unit(UINT64_MAX, 1, 0);
                if (ev)
                    send_event(encoded.ptr, ev);
            }
        }
        GstGuard sample{encoded.ptr ? pull(encoded.ptr, 4000000000ULL) : nullptr, release};
        if (encoded.ptr && !sample.ptr)
            break;
        GstGuard image{pull(preview.ptr, encoded.ptr && ready ? 0 : 4000000000ULL), release};
        const bool got_image = image.ptr != nullptr;
        if (image.ptr) {
            auto buf = buffer(image.ptr);
            auto mem = buf ? memory(buf, 0) : nullptr;
            auto res = mem ? resource(mem) : nullptr;
            if (res) {
                ComPtr<ID3D11Texture2D> texture;
                check(res->QueryInterface(IID_PPV_ARGS(&texture)));
                surface.submit(texture.Get(), index(mem));
                ready = true;
            }
            image.reset();
        }
        if (!ready)
            throw std::runtime_error("Missing preview texture");
        if (!encoded.ptr) {
            if (!got_image)
                break;
            continue;
        }
        auto packet = buffer(sample.ptr);
        if (!packet)
            continue;
        auto len = size(packet);
        if (len == 0)
            continue;
        if (len > 16 * 1024 * 1024)
            throw std::runtime_error("Encoded frame too large");
        frame.resize(len);
        if (extract(packet, 0, frame.data(), len) != len)
            return 4;
        int w = 0, h = 0;
        auto caps = sample_caps(sample.ptr);
        auto format = caps ? structure(caps, 0) : nullptr;
        if (!format || !get_int(format, "width", &w) || !get_int(format, "height", &h)
            || w < 1 || w > 65535 || h < 1 || h > 65535) {
            continue;
        }
        sample.reset();
        write_sample(frame.data(), static_cast<uint32_t>(len), static_cast<uint16_t>(w), static_cast<uint16_t>(h));
    }
    return 0;
} catch (const std::exception &e) {
    fprintf(stderr, "%s\n", e.what());
    return 1;
}
