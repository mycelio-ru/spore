#include <gnuradio/analog/quadrature_demod_cf.h>
#include <gnuradio/filter/firdes.h>
#include <gnuradio/filter/freq_xlating_fir_filter.h>
#include <gnuradio/io_signature.h>
#include <gnuradio/sync_block.h>
#include <gnuradio/top_block.h>
#include <algorithm>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstring>
#include <memory>
#include <mutex>

namespace {
constexpr int rate = 192000, decimation = 4;
static_assert(sizeof(float) == 4);

// The buffers are borrowed for one call. No scheduler thread retains them after return.
struct Transfer {
    std::mutex mutex;
    std::condition_variable changed;
    const int8_t* input = nullptr;
    uint8_t* output = nullptr;
    uint8_t* carrier = nullptr;
    size_t unread = 0, pending = 0;
    float threshold = 0;
    bool stopped = false, primed = false;
};

class Source final : public gr::sync_block {
    Transfer& t;

public:
    explicit Source(Transfer& t)
        : sync_block("spore_iq", gr::io_signature::make(0, 0, 0),
                     gr::io_signature::make(1, 1, sizeof(gr_complex))), t(t) {}

    int work(int n, gr_vector_const_void_star&, gr_vector_void_star& out) override {
        std::unique_lock lock(t.mutex);
        t.changed.wait(lock, [&] { return t.unread || t.stopped; });
        if (t.stopped) return WORK_DONE;
        auto iq = static_cast<gr_complex*>(out[0]);
        n = std::min<size_t>(n, t.unread);
        for (int i = 0; i < n; ++i) {
            iq[i] = gr_complex(t.input[0], t.input[1]) / 128.f;
            t.input += 2;
        }
        t.unread -= n;
        if (!t.unread) t.changed.notify_all();
        return n;
    }
};

class Sink final : public gr::sync_block {
    Transfer& t;

public:
    explicit Sink(Transfer& t)
        : sync_block("spore_pcm",
                     gr::io_signature::makev(2, 2, {sizeof(gr_complex), sizeof(float)}),
                     gr::io_signature::make(0, 0, 0)), t(t) {}

    int work(int n, gr_vector_const_void_star& in, gr_vector_void_star&) override {
        std::lock_guard lock(t.mutex);
        if (t.stopped || size_t(n) > t.pending) {
            t.stopped = true;
            t.changed.notify_all();
            return WORK_DONE;
        }
        auto iq = static_cast<const gr_complex*>(in[0]);
        auto pcm = static_cast<const float*>(in[1]);
        for (int i = 0; i < n; ++i) {
            const bool open = t.primed && std::norm(iq[i]) >= t.threshold;
            if (t.carrier) {
                const float level = open ? 1.f : 0.f;
                std::memcpy(t.carrier, &level, sizeof(level));
                t.carrier += sizeof(level);
            }
            float sample = open ? std::clamp(pcm[i], -1.f, 1.f) : 0.f;
            std::memcpy(t.output, &sample, sizeof(sample));
            t.output += sizeof(sample);
            t.primed = true;
        }
        t.pending -= n;
        if (!t.pending) t.changed.notify_all();
        return n;
    }
};

struct Graph {
    Transfer t;
    gr::top_block_sptr graph = gr::make_top_block("spore_nfm");

    explicit Graph(double offset) {
        auto source = gnuradio::make_block_sptr<Source>(t);
        auto taps = gr::filter::firdes::low_pass(1., rate, 6250., 3000.);
        auto channel = gr::filter::freq_xlating_fir_filter_ccf::make(decimation, taps, offset, rate);
        auto demod = gr::analog::quadrature_demod_cf::make(
            (rate / decimation) / (2.f * M_PI * 2500.f));
        auto sink = gnuradio::make_block_sptr<Sink>(t);
        graph->connect(source, 0, channel, 0);
        graph->connect(channel, 0, demod, 0);
        graph->connect(channel, 0, sink, 0);
        graph->connect(demod, 0, sink, 1);
    }

    ~Graph() {
        {
            std::lock_guard lock(t.mutex);
            t.stopped = true;
            t.changed.notify_all();
        }
        graph->stop();
        graph->wait();
    }
};
}

extern "C" Graph* nfm_open(double offset) noexcept {
    try {
        auto instance = std::make_unique<Graph>(offset);
        instance->graph->start();
        return instance.release();
    } catch (...) {
        return nullptr;
    }
}

extern "C" void nfm_close(Graph* instance) noexcept { delete instance; }

extern "C" bool nfm_process(Graph* instance, const int8_t* iq, size_t frames,
                            float threshold, uint8_t* pcm, uint8_t* carrier, size_t expected) noexcept {
    auto& t = instance->t;
    std::unique_lock lock(t.mutex);
    t.input = iq;
    t.output = pcm;
    t.carrier = carrier;
    t.unread = frames;
    t.pending = expected;
    t.threshold = threshold;
    t.changed.notify_all();
    if (!t.changed.wait_for(lock, std::chrono::seconds(2),
                            [&] { return t.stopped || (!t.unread && !t.pending); })) {
        t.stopped = true;
        t.changed.notify_all();
    }
    t.input = nullptr;
    t.output = nullptr;
    t.carrier = nullptr;
    return !t.stopped;
}
