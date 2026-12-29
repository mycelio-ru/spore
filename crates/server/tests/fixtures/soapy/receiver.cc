// Test-only SoapySDR driver. No USB, clocks or sound devices are needed.
#include <SoapySDR/Device.hpp>
#include <SoapySDR/Errors.hpp>
#include <SoapySDR/Registry.hpp>
#include <cmath>
#include <cstdint>
#include <fstream>
#include <thread>
#include <stdexcept>

namespace {
using namespace SoapySDR;

// The echo test reopens the same half-duplex device for every RX and TX.
unsigned replies = 0;

class Receiver final : public Device {
    const std::string profile;
    double rate = 0, center = 0;
    size_t position = 0;
    bool active = false;
    bool overflow = true;
    bool tx = false;
    double gain = -1;
    std::string trace;
    std::ofstream samples;
    std::ifstream voice;
    double modulation = 0;
    unsigned writes = 0;
    bool underflow = true;

    void event(const char *name) {
        if (!trace.empty()) std::ofstream(trace, std::ios::app) << name << '\n';
    }

public:
    explicit Receiver(const Kwargs& args) : profile(args.at("profile")) {
        if (args.at("serial") != "0007") throw std::runtime_error("wrong serial");
        if (args.count("trace")) trace = args.at("trace");
        if (profile == "echo" && args.count("voice")) {
            voice.open(args.at("voice"), std::ios::binary);
            if (!voice) throw std::runtime_error("missing echo test voice");
        }
    }

    size_t getNumChannels(int direction) const override {
        return direction == SOAPY_SDR_TX && profile == "rx_only" ? 0 : 1;
    }
    std::string getNativeStreamFormat(int, size_t, double& scale) const override {
        scale = profile == "scale" ? 127 : 128;
        return profile == "unsigned" ? "CU8" : "CS8";
    }
    RangeList getSampleRateRange(int direction, size_t) const override {
        if (direction == SOAPY_SDR_TX) return {Range(192000, 192000), Range(12e6, 12e6)};
        if (profile == "echo") return {Range(192000, 192000)};
        if (profile == "wide") return {Range(1e6, 20e6, 1e6)};
        if (profile == "rate") return {Range(1e6, 1e6)};
        return {Range(900001, 3200000)};
    }
    void setSampleRate(int, size_t, double value) override { rate = value; }
    double getSampleRate(int, size_t) const override {
        return profile == "rounded" ? rate + 1 : rate;
    }
    void setFrequency(int, size_t, double hz, const Kwargs&) override {
        center = profile == "echo" ? hz : std::round(hz / 1000.) * 1000.;
    }
    double getFrequency(int, size_t) const override { return center; }
    void setGain(int direction, size_t, double value) override {
        if (direction != SOAPY_SDR_TX) throw std::runtime_error("unexpected RX gain");
        gain = value;
    }
    double getGain(int, size_t) const override { return profile == "badgain" ? 1 : gain; }

    Stream* setupStream(int direction, const std::string& format,
                        const std::vector<size_t>& channels, const Kwargs&) override {
        tx = direction == SOAPY_SDR_TX;
        if (format != "CS8" || channels != std::vector<size_t>{0})
            throw std::runtime_error("unexpected stream binding");
        if (tx && (trace.empty() || gain != 0 || center != (profile == "echo" ? 445949200 : 433512000)))
            throw std::runtime_error("wrong TX settings");
        if (profile == "rounded") throw std::runtime_error("opened incompatible stream");
        event(tx ? "setup tx" : "setup rx");
        return reinterpret_cast<Stream*>(this);
    }
    void closeStream(Stream*) override { event(active ? "still active" : tx ? "close tx" : "close rx"); }
    size_t getStreamMTU(Stream*) const override {
        if (profile == "echo") return size_t(rate / 100);
        return tx ? 509 : size_t(rate / 200) + 1;
    }
    int activateStream(Stream*, int, long long, size_t) override {
        if (tx) {
            std::string name = trace;
            if (profile == "echo") name += std::to_string(++replies);
            samples.open(name + ".cs8", std::ios::binary);
        }
        event(tx ? "start tx" : "start rx");
        active = true;
        return 0;
    }
    int deactivateStream(Stream*, int, long long) override {
        event(tx ? "stop tx" : "stop rx");
        if (tx && profile == "stop_error" && active) {
            active = false;
            return SOAPY_SDR_STREAM_ERROR;
        }
        if (tx) samples.close();
        active = false;
        return 0;
    }
    int writeStream(Stream* stream, const void* const* buffers, size_t count,
                    int& flags, long long time, long timeout) override {
        if (!active || !tx || !samples || count > getStreamMTU(stream) || flags || time || timeout <= 0)
            return SOAPY_SDR_STREAM_ERROR;
        if (profile == "unplug") throw std::runtime_error("transmitter unplugged");
        if (profile == "stall") {
            std::this_thread::sleep_for(std::chrono::microseconds(timeout));
            return SOAPY_SDR_TIMEOUT;
        }
        if (++writes == 1) return SOAPY_SDR_TIMEOUT;
        if (writes == 2) return 0;
        count = std::min(count, size_t(193));
        samples.write(static_cast<const char*>(buffers[0]), count * 2);
        return int(count);
    }
    int readStreamStatus(Stream*, size_t&, int&, long long&, long timeout) override {
        if (!active || !tx || timeout != 0) return SOAPY_SDR_STREAM_ERROR;
        if (profile == "async_error") return SOAPY_SDR_CORRUPTION;
        if (profile != "bench") return SOAPY_SDR_NOT_SUPPORTED;
        if (!underflow) return SOAPY_SDR_TIMEOUT;
        underflow = false;
        event("underflow");
        return SOAPY_SDR_UNDERFLOW;
    }
    int readStream(Stream* stream, void* const* buffers, size_t count,
                   int& flags, long long& time, long) override {
        if (!active || count != getStreamMTU(stream)) return SOAPY_SDR_STREAM_ERROR;
        if (position && center == 433500000) {
            if (profile == "disconnect") throw std::runtime_error("receiver unplugged");
            if (profile == "corrupt") return SOAPY_SDR_CORRUPTION;
        }
        if (profile == "overflow" && overflow) {
            overflow = false;
            return SOAPY_SDR_OVERFLOW;
        }
        flags = SOAPY_SDR_HAS_TIME;
        time = 1000000000LL + std::llround(position * 1e9 / rate);
        if (profile == "echo") {
            auto iq = static_cast<int8_t*>(buffers[0]);
            const auto tick = position / count; // 10 ms
            if (voice.is_open()) {
                // Mono S16, four 192 kHz IQ pairs per 48 kHz sample.
                int16_t pcm[480] = {};
                if (count != 1920) return SOAPY_SDR_STREAM_ERROR;
                // Start over after 1.5 s and 350 ms of silence. The pending
                // answer to the fragment must not interrupt the full phrase.
                if (!replies && tick == 180) {
                    voice.seekg(0);
                    event("carrier off");
                }
                bool busy = !replies && ((tick >= 30 && tick < 180) || tick >= 215) && !voice.eof();
                if (busy) {
                    voice.read(reinterpret_cast<char*>(pcm), sizeof pcm);
                    busy = voice.gcount() > 0;
                    if (voice.eof()) event("carrier off");
                }
                for (size_t i = 0; i < count; ++i) {
                    modulation += 2 * M_PI * 2500 * (pcm[i / 4] / 32768.) / rate;
                    double phase = 2 * M_PI * (445949200 - center) * (position + i) / rate + modulation;
                    iq[2 * i] = busy ? std::lround(80 * std::cos(phase)) : 0;
                    iq[2 * i + 1] = busy ? std::lround(80 * std::sin(phase)) : 0;
                }
                position += count;
                return int(count);
            }
            const auto end = replies == 0 ? 120u : 1080u;
            const bool busy = replies < 2 && (tick == 15 || (tick >= 30 && tick < end));
            const bool pause = replies == 0 && tick >= 50 && tick < 100;
            if (tick == end && replies < 2) event("carrier off");
            for (size_t i = 0; i < count; ++i) {
                double t = 2 * M_PI * (position + i) / rate;
                double phase = (445949200 - center) * t + (pause ? 0 : std::sin(900 * t));
                iq[2 * i] = busy ? std::lround(80 * std::cos(phase)) : 0;
                iq[2 * i + 1] = busy ? std::lround(80 * std::sin(phase)) : 0;
            }
            position += count;
            return int(count);
        }
        // Return a short read at a non-integral decimation boundary every other call.
        if (position % (size_t(rate) / 100)) count -= 2;
        auto iq = static_cast<int8_t*>(buffers[0]);
        for (size_t i = 0; i < count; ++i) {
            double t = 2 * M_PI * (position + i) / rate;
            double phase = (433512500 - center) * t + 2.5 * std::sin(1000 * t);
            iq[2 * i] = std::lround(80 * std::cos(phase));
            iq[2 * i + 1] = std::lround(80 * std::sin(phase));
        }
        position += count;
        return int(count);
    }
};

Registry registration("spore_test",
    [](const Kwargs& args) -> KwargsList { return {args}; },
    [](const Kwargs& args) -> Device* { return new Receiver(args); },
    SOAPY_SDR_ABI_VERSION);
}
