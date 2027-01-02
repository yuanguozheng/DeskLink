#include "amf_pressure.h"

// 编码器取包与桌面等待分离，避免 AcquireNextFrame 阻塞已完成的视频输出。
typedef struct {
    int64_t captured;
    int64_t submitting, submitted;
    int fresh, present, accumulated;
} PacketStamp;
typedef struct {
    volatile LONG64 sent, received;
    PacketStamp stamp[SLOTS];
    HANDLE submitted, released;
    int64_t freq;
    int eligible, pace, trace;
} Output;

static LONG64 committed(volatile LONG64 *value) {
    return InterlockedCompareExchange64(value, 0, 0);
}
static DWORD WINAPI drain_output(void *arg) {
    Output *out = arg;
    int cost[300], gaps[300], count = 0, fresh = 0, ngaps = 0;
    int updates = 0, accumulated = 0;
    DesktopPressure pressure = {0};
    EncoderPressure queue_pressure = {0};
    unsigned slow_windows = 0, slow_frames = 0, slow_count = 0;
    int64_t window = ticks(), slow_start = window, last_fresh = 0;
    // 仅追踪桌面呈现，排除单独的指针更新和静态保活。
    const int trace = out->trace;
    const int64_t started = window;
    int64_t first_query = 0, max_query = 0, max_wait = 0;
    if (trace)
        diagnostic("amf present_clock qpc=%lld frequency=%lld\n", started, out->freq);
    unsigned queries = 0;
    FrameClock clock = {0};
    HANDLE timer = CreateWaitableTimerExW(NULL, NULL, 2, TIMER_ALL_ACCESS);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    for (;;) {
        LONG64 received = committed(&out->received);
        if (received == committed(&out->sent)) {
            WaitForSingleObject(out->submitted, 20);
            continue;
        }
        AMFData *packet = NULL;
        queries++;
        int64_t query_at = trace ? ticks() : 0;
        if (trace && !first_query)
            first_query = query_at;
        AMF_RESULT status = encoder->pVtbl->QueryOutput(encoder, &packet);
        int64_t after_query = trace ? ticks() : 0;
        if (trace)
            max_query = max(max_query, after_query - query_at);
        if (status != AMF_REPEAT && status != AMF_OK)
            CHECK(status);
        if (!packet) {
            {
                LARGE_INTEGER due = {.QuadPart = -2000};
                if (timer && SetWaitableTimer(timer, &due, 0, NULL, NULL, 0))
                    WaitForSingleObject(timer, 2);
                else
                    Sleep(1);
                if (trace) {
                    int64_t waited = ticks() - after_query;
                    max_wait = max(max_wait, waited);
                }
            }
            continue;
        }
        int64_t end = ticks();
        PacketStamp stamp = out->stamp[received % SLOTS];
        int64_t ready = end;
        unsigned depth = (unsigned)(committed(&out->sent) - received);
        if (out->pace && timer && stamp.present && end - stamp.captured < out->freq * 3 / 100)
            end = pace_packet(&clock, timer, end, out->freq);
        if (trace && stamp.present)
            diagnostic("amf present=%lld end_us=%lld cost_us=%lld queries=%u merged=%d depth=%u\n",
                       received + 1, (end - started) * 1000000 / out->freq,
                       (end - stamp.captured) * 1000000 / out->freq, queries, stamp.accumulated, depth);
        queries = 0;
        updates += stamp.present;
        accumulated += stamp.accumulated;
        if (stamp.fresh) {
            int us = (int)min((end - stamp.captured) * 1000000 / out->freq, INT_MAX);
            cost[fresh++] = us;
            if (last_fresh)
                gaps[ngaps++] = (int)min((end - last_fresh) * 1000000 / out->freq, INT_MAX);
            last_fresh = end;
            if (out->eligible) {
                int raw_us = (int)min((ready - stamp.captured) * 1000000 / out->freq, INT_MAX);
                int severe = stamp.present && desktop_pressure(&pressure, ready, out->freq, raw_us,
                                                               stamp.accumulated);
                int saturated = out->pace && stamp.present &&
                                encoder_pressure(&queue_pressure, ready, out->freq, raw_us, depth,
                                                 stamp.accumulated);
                slow_frames += raw_us > 30000;
                if (++slow_count == 60) {
                    slow_windows = slow_frames >= 32 && end - slow_start > out->freq * 11 / 10
                                       ? slow_windows + 1 : 0;
                    slow_frames = slow_count = 0;
                    slow_start = end;
                }
                // 保留原有的较长窗口，覆盖没有可靠合帧元数据的驱动。
                if (saturated || severe || slow_windows == 2) {
                    diagnostic("amf contention sustained\n");
                    out->eligible = 0;
                }
            }
        }
        count++;
        if (count == 300 || end - window >= out->freq * 5) {
            qsort(cost, fresh, sizeof(int), compare_us);
            qsort(gaps, ngaps, sizeof(int), compare_us);
            diagnostic("amf output=%d updates=%d accumulated=%d fresh=%d "
                       "capture_to_packet_p50_us=%d p99_us=%d\n", count, updates, accumulated,
                       fresh, fresh ? cost[(fresh-1)/2] : 0,
                       fresh ? cost[(fresh*99-1)/100] : 0);
            diagnostic("amf effective=%d elapsed_us=%lld intervals=%d gap_p99_us=%d gap_max_us=%d\n",
                       fresh, (end-window)*1000000/out->freq, ngaps,
                       ngaps ? gaps[(ngaps*99-1)/100] : 0, ngaps ? gaps[ngaps-1] : 0);
            window = end;
            count = fresh = ngaps = updates = accumulated = 0;
        }
        int64_t writing = trace ? ticks() : 0;
        int rc = send_packet(packet);
        packet->pVtbl->Release(packet);
        if (rc)
            return rc;
        int64_t written = trace ? ticks() : 0;
        // 在写管道完成后才释放槽，后续输入不能覆盖仍在传输的帧元数据。
        InterlockedIncrement64(&out->received);
        SetEvent(out->released);
        if (trace) {
            // 一次计时覆盖同一输入的所有 QueryOutput 重试。只为长尾补充各段耗时，
            // 先释放编码槽，避免诊断本身占用输入队列。
            if (stamp.present && (written - stamp.captured >= out->freq * 30 / 1000 ||
                                  written - end >= out->freq * 8 / 1000)) {
                diagnostic("amf stages=%lld prepare_us=%lld submit_us=%lld queued_us=%lld "
                           "query_us=%lld wait_us=%lld pace_us=%lld log_us=%lld write_us=%lld\n",
                           received + 1, (stamp.submitting - stamp.captured) * 1000000 / out->freq,
                           (stamp.submitted - stamp.submitting) * 1000000 / out->freq,
                           (first_query - stamp.submitted) * 1000000 / out->freq,
                           max_query * 1000000 / out->freq, max_wait * 1000000 / out->freq,
                           (end - ready) * 1000000 / out->freq,
                           (writing - end) * 1000000 / out->freq,
                           (written - writing) * 1000000 / out->freq);
            }
            first_query = max_query = max_wait = 0;
        }
    }
}
