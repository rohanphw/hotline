#include "BroadcastAudioCore.h"
#include "BroadcastListenerAudio.h"
#include "BroadcastMediaIO.h"
#include "BroadcastPartHeader.h"

extern "C" {
#include <libavformat/avformat.h>
#include <libavcodec/avcodec.h>
#include <libswresample/swresample.h>
}

// RTMP parts carry AAC in the same container as video. Listener parts
// instead have a separate Ogg Opus track with Telegram's speaker map.
bool enqueueAudio(broadcast_audio::Core &core, int64_t timestamp, const std::vector<uint8_t> &bytes) {
    using namespace broadcast_media;
    auto header = parsePartHeader(bytes.data(), bytes.size());
    if (!header) {
        auto audio = decodeListenerAudio(bytes.data(), bytes.size());
        return audio && enqueueListenerAudio(core, timestamp, *audio);
    }
    MemoryIO io(bytes.data() + header->sliceOffset, header->sliceSize);
    auto format = avformat_alloc_context();
    AVCodecContext *codec = nullptr;
    AVPacket *packet = av_packet_alloc();
    AVFrame *frame = av_frame_alloc();
    SwrContext *resampler = nullptr;
    std::vector<int16_t> samples(48000);
    int count = 0;
    auto input = av_find_input_format(header->container.c_str());
    if (format && input && io.context() && packet && frame) {
        format->pb = io.context();
        if (avformat_open_input(&format, "", input, nullptr) >= 0) {
            avformat_find_stream_info(format, nullptr);
            const AVCodec *decoder = nullptr;
            int index = av_find_best_stream(format, AVMEDIA_TYPE_AUDIO, -1, -1, &decoder, 0);
            if (index >= 0 && (codec = avcodec_alloc_context3(decoder)) &&
                avcodec_parameters_to_context(codec, format->streams[index]->codecpar) >= 0 &&
                avcodec_open2(codec, decoder, nullptr) >= 0) {
                AVChannelLayout mono = AV_CHANNEL_LAYOUT_MONO;
                while (count < samples.size() && av_read_frame(format, packet) >= 0) {
                    if (packet->stream_index == index && avcodec_send_packet(codec, packet) >= 0) {
                        while (avcodec_receive_frame(codec, frame) >= 0) {
                            if (!resampler && (swr_alloc_set_opts2(&resampler, &mono, AV_SAMPLE_FMT_S16, 48000,
                                &frame->ch_layout, (AVSampleFormat)frame->format, frame->sample_rate, 0, nullptr) < 0 ||
                                swr_init(resampler) < 0)) {
                                swr_free(&resampler);
                                break;
                            }
                            auto dst = reinterpret_cast<uint8_t *>(samples.data() + count);
                            int n = swr_convert(resampler, &dst, samples.size() - count,
                                (const uint8_t **)frame->extended_data, frame->nb_samples);
                            if (n > 0) count += n;
                        }
                    }
                    av_packet_unref(packet);
                }
            }
        }
    }
    swr_free(&resampler);
    av_packet_free(&packet);
    av_frame_free(&frame);
    avcodec_free_context(&codec);
    avformat_close_input(&format);
    broadcast_audio::ChannelSamples channel{1, samples.data(), size_t(count), 0};
    return count && core.enqueueSegment(timestamp, &channel, 1);
}
