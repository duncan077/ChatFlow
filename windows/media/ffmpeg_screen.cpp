#include "screen_output.h"
#include <climits>
#include <memory>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavfilter/avfilter.h>
#include <libavfilter/buffersink.h>
#include <libavutil/hwcontext_d3d11va.h>
#include <libavutil/opt.h>
#include <libavutil/hwcontext.h>
}

static void avcheck(int result) {
    if (result < 0) {
        char text[AV_ERROR_MAX_STRING_SIZE];
        av_strerror(result, text, sizeof(text));
        throw std::runtime_error(text);
    }
}

static int parse_int_arg(const char *arg, const char *name, int min_val, int max_val) {
    if (!arg || !*arg || arg[0] == '-' || arg[0] == '+')
        throw std::runtime_error(std::string("Invalid ") + name);
    size_t pos = 0;
    long value = std::stol(arg, &pos, 10);
    if (arg[pos] != '\0' || value < min_val || value > max_val)
        throw std::runtime_error(std::string("Out-of-range ") + name);
    return static_cast<int>(value);
}

static int compute_rc_buffer_size(int64_t kbps, int fps) {
    const int64_t eight_frames = (kbps * 8000 + fps - 1) / fps;
    return static_cast<int>((std::min)(eight_frames, kbps * 250));
}

static AVCodecContext *open_encoder(const AVCodec *codec, const std::string &name,
                                    const AVFrame *frame, int fps, int kbps) {
    if (!frame || !frame->hw_frames_ctx || frame->width < 2 || frame->height < 2)
        throw std::runtime_error("Invalid encoder input frame");
    auto enc = avcodec_alloc_context3(codec);
    if (!enc) throw std::bad_alloc();
    enc->width = frame->width;
    enc->height = frame->height;
    enc->time_base = {1, fps};
    enc->framerate = {fps, 1};
    enc->pix_fmt = AV_PIX_FMT_D3D11;
    enc->hw_frames_ctx = av_buffer_ref(frame->hw_frames_ctx);
    if (!enc->hw_frames_ctx) {
        avcodec_free_context(&enc);
        throw std::bad_alloc();
    }
    enc->bit_rate = enc->rc_max_rate = static_cast<int64_t>(kbps) * 1000;
    enc->rc_buffer_size = compute_rc_buffer_size(kbps, fps);
    enc->gop_size = fps * 2; // An IDR every two seconds; joins and loss still force one at once.
    enc->max_b_frames = 0;
    enc->colorspace = AVCOL_SPC_BT709;
    enc->color_primaries = AVCOL_PRI_BT709;
    enc->color_trc = AVCOL_TRC_BT709;
    enc->color_range = AVCOL_RANGE_MPEG;
    AVDictionary *opts = nullptr;
    if (codec->id == AV_CODEC_ID_H264)
        av_dict_set(&opts, "profile", "baseline", 0);
    if (name.ends_with("_nvenc")) {
        av_dict_set(&opts, "rc", "cbr", 0);
        av_dict_set(&opts, "strict_gop", "1", 0);
        av_dict_set(&opts, "multipass", "qres", 0);
        av_dict_set(&opts, "tune", "ull", 0);
        av_dict_set(&opts, "zerolatency", "1", 0);
        av_dict_set(&opts, "forced-idr", "1", 0);
    }
    if (name.ends_with("_amf"))
        av_dict_set(&opts, "rc", "cbr", 0);
    if (name == "h264_mf") {
        av_dict_set(&opts, "rate_control", "cbr", 0);
        av_dict_set(&opts, "hw_encoding", "1", 0);
    }
    const auto status = avcodec_open2(enc, codec, &opts);
    av_dict_free(&opts);
    if (status < 0) avcodec_free_context(&enc);
    avcheck(status);
    return enc;
}

// Only the encoder branch is resized. The original D3D11 frame remains available to the preview.
class FrameScaler {
    AVBufferRef *pool = nullptr;
    ComPtr<ID3D11VideoDevice> device;
    ComPtr<ID3D11VideoContext> context;
    ComPtr<ID3D11VideoProcessorEnumerator> formats;
    ComPtr<ID3D11VideoProcessor> processor;
    int inputWidth = 0;
    int inputHeight = 0;
  public:
    FrameScaler(const AVFrame *frame, unsigned divisor, unsigned fps) {
        if (!frame || !frame->data[0] || !frame->hw_frames_ctx || frame->width < 64 || frame->height < 64)
            throw std::runtime_error("Invalid scaler input frame");
        inputWidth = frame->width;
        inputHeight = frame->height;
        auto source = reinterpret_cast<ID3D11Texture2D *>(frame->data[0]);
        ComPtr<ID3D11Device> gpu;
        ComPtr<ID3D11DeviceContext> immediate;
        source->GetDevice(&gpu);
        if (!gpu) throw std::runtime_error("Missing D3D11 device");
        gpu->GetImmediateContext(&immediate);
        if (!immediate) throw std::runtime_error("Missing D3D11 device context");
        check(gpu.As(&device));
        check(immediate.As(&context));
        D3D11_VIDEO_PROCESSOR_CONTENT_DESC desc{};
        desc.InputFrameFormat = D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE;
        desc.InputWidth = static_cast<UINT>(frame->width);
        desc.InputHeight = static_cast<UINT>(frame->height);
        desc.OutputWidth = scaled_dimension(static_cast<unsigned>(frame->width), divisor);
        desc.OutputHeight = scaled_dimension(static_cast<unsigned>(frame->height), divisor);
        if (desc.OutputWidth < 64 || desc.OutputHeight < 64)
            throw std::runtime_error("Scaled dimensions too small");
        desc.InputFrameRate = desc.OutputFrameRate = {fps, 1};
        desc.Usage = D3D11_VIDEO_USAGE_PLAYBACK_NORMAL;
        check(device->CreateVideoProcessorEnumerator(&desc, &formats));
        check(device->CreateVideoProcessor(formats.Get(), 0, &processor));
        D3D11_VIDEO_PROCESSOR_COLOR_SPACE input{}, output{};
        input.RGB_Range = 0; // Full range, matching PreviewSurface
        input.YCbCr_Matrix = output.YCbCr_Matrix = 1;
        context->VideoProcessorSetStreamColorSpace(processor.Get(), 0, &input);
        context->VideoProcessorSetOutputColorSpace(processor.Get(), &output);
        context->VideoProcessorSetStreamFrameFormat(processor.Get(), 0,
                                                    D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        auto captured = reinterpret_cast<AVHWFramesContext *>(frame->hw_frames_ctx->data);
        if (!captured || !captured->device_ref)
            throw std::runtime_error("Missing hardware device context");
        pool = av_hwframe_ctx_alloc(captured->device_ref);
        if (!pool) throw std::bad_alloc();
        auto frames = reinterpret_cast<AVHWFramesContext *>(pool->data);
        frames->width = static_cast<int>(desc.OutputWidth);
        frames->height = static_cast<int>(desc.OutputHeight);
        frames->format = AV_PIX_FMT_D3D11;
        frames->sw_format = AV_PIX_FMT_NV12;
        reinterpret_cast<AVD3D11VAFramesContext *>(frames->hwctx)->BindFlags = D3D11_BIND_RENDER_TARGET;
        const auto status = av_hwframe_ctx_init(pool);
        if (status < 0) av_buffer_unref(&pool);
        avcheck(status);
    }
    ~FrameScaler() { av_buffer_unref(&pool); }
    bool matches(const AVFrame *frame) const {
        return frame && frame->width == inputWidth && frame->height == inputHeight;
    }
    void scale(const AVFrame *src, AVFrame *dst) {
        if (!src || !src->data[0] || !dst)
            throw std::runtime_error("Invalid frame for scaling");
        avcheck(av_hwframe_get_buffer(pool, dst, 0));
        auto dstTex = reinterpret_cast<ID3D11Texture2D *>(dst->data[0]);
        if (!dstTex)
            throw std::runtime_error("Missing scaled D3D11 texture");
        D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC in{};
        in.ViewDimension = D3D11_VPIV_DIMENSION_TEXTURE2D;
        in.Texture2D.ArraySlice = static_cast<UINT>(reinterpret_cast<uintptr_t>(src->data[1]));
        ComPtr<ID3D11VideoProcessorInputView> input;
        check(device->CreateVideoProcessorInputView(reinterpret_cast<ID3D11Texture2D *>(src->data[0]), formats.Get(), &in, &input));
        D3D11_TEXTURE2D_DESC dstDesc{};
        dstTex->GetDesc(&dstDesc);
        D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC out{};
        if (dstDesc.ArraySize > 1) {
            out.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY;
            out.Texture2DArray.MipSlice = 0;
            out.Texture2DArray.FirstArraySlice = static_cast<UINT>(reinterpret_cast<uintptr_t>(dst->data[1]));
            out.Texture2DArray.ArraySize = 1;
        } else {
            out.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2D;
            out.Texture2D.MipSlice = 0;
        }
        ComPtr<ID3D11VideoProcessorOutputView> output;
        check(device->CreateVideoProcessorOutputView(dstTex, formats.Get(), &out, &output));
        D3D11_VIDEO_PROCESSOR_STREAM stream{};
        stream.Enable = TRUE;
        stream.pInputSurface = input.Get();
        check(context->VideoProcessorBlt(processor.Get(), output.Get(), 0, 1, &stream));
        dst->pts = src->pts;
    }
};

struct GraphDeleter { void operator()(AVFilterGraph *p) const { avfilter_graph_free(&p); } };
struct FrameDeleter { void operator()(AVFrame *p) const { av_frame_free(&p); } };
struct PacketDeleter { void operator()(AVPacket *p) const { av_packet_free(&p); } };
struct CodecDeleter { void operator()(AVCodecContext *p) const { avcodec_free_context(&p); } };

// This process owns one capture graph and one encoder. Both the preview and
// the encoder reference the very same AVFrame before it is returned to FFmpeg.
int main(int argc, char **argv) try {
    if (argc != 7 && argc != 6)
        return 2;
    const int width = parse_int_arg(argv[2], "width", 64, 7680);
    const int height = argc == 7
        ? parse_int_arg(argv[6], "height", 64, 4320)
        : (std::clamp)(width * 9 / 16, 64, 4320);
    const int fps = parse_int_arg(argv[3], "fps", 1, 120);
    const int kbps = parse_int_arg(argv[4], "kbps", 128, 20000);
    const std::string name = argv[5];
    std::unique_ptr<AVFilterGraph, GraphDeleter> graph(avfilter_graph_alloc());
    if (!graph) throw std::bad_alloc();
    const AVFilter *captureFilter = avfilter_get_by_name("gfxcapture");
    const AVFilter *sinkFilter = avfilter_get_by_name("buffersink");
    if (!captureFilter || !sinkFilter)
        throw std::runtime_error("Required FFmpeg filters unavailable");
    AVFilterContext *source = nullptr, *sink = nullptr;
    std::string options = std::string(argv[1]) + ":width=" + std::to_string(width) +
                          ":height=" + std::to_string(height) + ":max_framerate=" + std::to_string(fps) +
                          ":resize_mode=scale_aspect";
    avcheck(avfilter_graph_create_filter(&source, captureFilter, "screen",
                                         options.c_str(), nullptr, graph.get()));
    avcheck(avfilter_graph_create_filter(&sink, sinkFilter, "frames", nullptr,
                                         nullptr, graph.get()));
    avcheck(avfilter_link(source, 0, sink, 0));
    avcheck(avfilter_graph_config(graph.get(), nullptr));
    std::unique_ptr<AVFrame, FrameDeleter> frame(av_frame_alloc());
    if (!frame) throw std::bad_alloc();
    avcheck(av_buffersink_get_frame(sink, frame.get()));
    if (frame->format != AV_PIX_FMT_D3D11 || !frame->hw_frames_ctx || !frame->data[0])
        return 3;
    if (name == "texture") {
        PreviewSurface surface;
        for (;;) {
            if (frame->data[0]) {
                surface.submit(reinterpret_cast<ID3D11Texture2D *>(frame->data[0]),
                               static_cast<UINT>(reinterpret_cast<uintptr_t>(frame->data[1])));
            }
            av_frame_unref(frame.get());
            avcheck(av_buffersink_get_frame(sink, frame.get()));
        }
    }
    auto codec = avcodec_find_encoder_by_name(name.c_str());
    if (!codec)
        return 4;
    std::unique_ptr<AVCodecContext, CodecDeleter> enc;
    std::unique_ptr<FrameScaler> scaler;
    std::unique_ptr<AVFrame, FrameDeleter> scaled(av_frame_alloc());
    if (!scaled) throw std::bad_alloc();
    unsigned divisor = 1, target = static_cast<unsigned>(kbps);
    unsigned unavailable = 0;
    PreviewSurface preview;
    std::unique_ptr<AVPacket, PacketDeleter> pkt(av_packet_alloc());
    if (!pkt) throw std::bad_alloc();
    for (int64_t i = 0;; ++i) {
        if (!frame->data[0]) {
            av_frame_unref(frame.get());
            avcheck(av_buffersink_get_frame(sink, frame.get()));
            continue;
        }
        preview.submit(reinterpret_cast<ID3D11Texture2D *>(frame->data[0]),
                       static_cast<UINT>(reinterpret_cast<uintptr_t>(frame->data[1])));
        frame->pts = i;
        auto control = capture_control();
        if (control.kbps) target = control.kbps;
        const unsigned frameWidth = frame->width > 0 ? static_cast<unsigned>(frame->width) : static_cast<unsigned>(width);
        auto next = encode_divisor(frameWidth, static_cast<unsigned>(kbps), target, divisor);
        if (frame->width < 128 || frame->height < 128)
            next = 1;
        if (unavailable & (1u << next)) next = 1;
        if (next != divisor) {
            enc.reset();
            scaler.reset();
            divisor = next;
            control.keyframe = true;
        }
        if (scaler && !scaler->matches(frame.get())) {
            enc.reset();
            scaler.reset();
            control.keyframe = true;
        }
        AVFrame *input = frame.get();
        if (divisor > 1) {
            try {
                if (!scaler) scaler = std::make_unique<FrameScaler>(frame.get(), divisor, static_cast<unsigned>(fps));
                scaler->scale(frame.get(), scaled.get());
                if (!enc) enc.reset(open_encoder(codec, name, scaled.get(), fps, static_cast<int>(target)));
                input = scaled.get();
            } catch (const std::exception &error) {
                fprintf(stderr, "Adaptive D3D11 size unavailable: %s\n", error.what());
                unavailable |= 1u << divisor;
                divisor = 1;
                scaler.reset();
                enc.reset();
                av_frame_unref(scaled.get());
                control.keyframe = true;
            }
        }
        if (!enc) enc.reset(open_encoder(codec, name, input, fps, static_cast<int>(target)));
        else if (control.kbps) {
            enc->bit_rate = enc->rc_max_rate = static_cast<int64_t>(target) * 1000;
            enc->rc_buffer_size = compute_rc_buffer_size(target, fps);
        }
        input->colorspace = enc->colorspace;
        input->color_range = enc->color_range;
        input->color_primaries = enc->color_primaries;
        input->color_trc = enc->color_trc;
        // The encoder schedules its own GOP. An explicit refresh must not be
        // followed by a second forced I-frame on the old schedule.
        input->pict_type = control.keyframe ? AV_PICTURE_TYPE_I : AV_PICTURE_TYPE_NONE;
        avcheck(avcodec_send_frame(enc.get(), input));
        av_frame_unref(scaled.get());
        av_frame_unref(frame.get());
        int ret;
        while ((ret = avcodec_receive_packet(enc.get(), pkt.get())) >= 0) {
            if (pkt->size > 0 && enc->width > 0 && enc->width <= 65535 && enc->height > 0 && enc->height <= 65535) {
                write_sample(pkt->data, static_cast<uint32_t>(pkt->size),
                             static_cast<uint16_t>(enc->width), static_cast<uint16_t>(enc->height));
            }
            av_packet_unref(pkt.get());
        }
        if (ret != AVERROR(EAGAIN))
            avcheck(ret);
        avcheck(av_buffersink_get_frame(sink, frame.get()));
    }
} catch (const std::exception &e) {
    fprintf(stderr, "%s\n", e.what());
    return 1;
}
