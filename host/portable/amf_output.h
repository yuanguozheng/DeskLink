// 编码器取包与桌面等待分离，避免 AcquireNextFrame 阻塞已完成的视频输出。
typedef struct {
    int64_t captured;
    int fresh, present, accumulated;
} PacketStamp;
typedef struct {
    volatile LONG64 sent, received;
    PacketStamp stamp[SLOTS];
    HANDLE submitted, released;
    int64_t freq;
    int eligible;
} Output;

static LONG64 committed(volatile LONG64 *value) {
    return InterlockedCompareExchange64(value, 0, 0);
}
static DWORD WINAPI drain_output(void *arg) {
    Output *out = arg;
    int cost[300], gaps[300], count = 0, fresh = 0, ngaps = 0;
    int updates = 0, accumulated = 0;
    unsigned slow_windows = 0, slow_frames = 0, slow_count = 0;
    int64_t window = ticks(), slow_start = window, last_fresh = 0;
    HANDLE timer = CreateWaitableTimerExW(NULL, NULL, 2, TIMER_ALL_ACCESS);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    for (;;) {
        LONG64 received = committed(&out->received);
        if (received == committed(&out->sent)) {
            WaitForSingleObject(out->submitted, 20);
            continue;
        }
        AMFData *packet = NULL;
        AMF_RESULT status = encoder->pVtbl->QueryOutput(encoder, &packet);
        if (status != AMF_REPEAT && status != AMF_OK)
            CHECK(status);
        if (!packet) {
            {
                LARGE_INTEGER due = {.QuadPart = -2000};
                if (timer && SetWaitableTimer(timer, &due, 0, NULL, NULL, 0))
                    WaitForSingleObject(timer, 2);
                else
                    Sleep(1);
            }
            continue;
        }
        int64_t end = ticks();
        PacketStamp stamp = out->stamp[received % SLOTS];
        updates += stamp.present;
        accumulated += stamp.accumulated;
        if (stamp.fresh) {
            int us = (int)min((end - stamp.captured) * 1000000 / out->freq, INT_MAX);
            cost[fresh++] = us;
            if (last_fresh)
                gaps[ngaps++] = (int)min((end - last_fresh) * 1000000 / out->freq, INT_MAX);
            last_fresh = end;
            if (out->eligible) {
                slow_frames += us > 30000;
                if (++slow_count == 60) {
                    slow_windows = slow_frames >= 32 && end - slow_start > out->freq * 11 / 10
                                       ? slow_windows + 1 : 0;
                    slow_frames = slow_count = 0;
                    slow_start = end;
                    if (slow_windows == 2) {
                        diagnostic("amf contention sustained\n");
                        out->eligible = 0;
                    }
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
        int rc = send_packet(packet);
        packet->pVtbl->Release(packet);
        if (rc)
            return rc;
        // 在写管道完成后才释放槽，后续输入不能覆盖仍在传输的帧元数据。
        InterlockedIncrement64(&out->received);
        SetEvent(out->released);
    }
}
