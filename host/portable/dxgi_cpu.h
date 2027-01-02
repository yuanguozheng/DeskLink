#include <x264.h>
#include "nv12.h"
#include "desktop_source.h"
#include "readback.h"
#include "nv12_gpu.h"
#include "scene_trace.h"
#include "amf_pressure.h"

static void convert_region(D3D11_MAPPED_SUBRESOURCE map, uint8_t *y, uint8_t *uv, int w, RECT r) {
    if (r.right > r.left && r.bottom > r.top)
        convert((uint8_t *)map.pData + r.top * map.RowPitch + r.left * 4, map.RowPitch,
                r.right - r.left, r.bottom - r.top, y + r.top * w + r.left,
                uv + r.top / 2 * w + r.left, w);
}

// One capture process owns one pool. Only the producer touches the D3D context.
// Workers consume disjoint pairs of rows between Map and Unmap.
enum { CONVERT_HELPERS = 3 };
typedef struct {
    HANDLE start, done;
    D3D11_MAPPED_SUBRESOURCE map;
    uint8_t *y, *uv;
    int stride;
    RECT rect;
} ConvertJob;
typedef struct {
    ConvertJob jobs[CONVERT_HELPERS];
    HANDLE done[CONVERT_HELPERS];
    int count;
} ConvertPool;

static DWORD WINAPI convert_rows(void *arg) {
    ConvertJob *job = arg;
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    while (WaitForSingleObject(job->start, INFINITE) == WAIT_OBJECT_0) {
        convert_region(job->map, job->y, job->uv, job->stride, job->rect);
        if (!SetEvent(job->done))
            break;
    }
    return 1;
}

static void start_converters(ConvertPool *pool, unsigned w, unsigned h) {
    if (w * h < 3840 * 2160 || !use_vnni(w) || GetActiveProcessorCount(ALL_PROCESSOR_GROUPS) < 24)
        return;
    for (int i = 0; i < CONVERT_HELPERS; i++) {
        ConvertJob *job = &pool->jobs[i];
        job->start = CreateEventW(NULL, FALSE, FALSE, NULL);
        job->done = CreateEventW(NULL, FALSE, FALSE, NULL);
        HANDLE worker = job->start && job->done
                            ? CreateThread(NULL, 0, convert_rows, job, 0, NULL)
                            : NULL;
        if (!worker) {
            if (job->start)
                CloseHandle(job->start);
            if (job->done)
                CloseHandle(job->done);
            break;
        }
        CloseHandle(worker);
        pool->done[pool->count++] = job->done;
    }
}

static int convert_desktop(ConvertPool *pool, D3D11_MAPPED_SUBRESOURCE map, uint8_t *y,
                           uint8_t *uv, int stride, RECT r) {
    // Cursor and small damage are cheaper to handle on the producer.
    if (!pool->count || (r.right - r.left) * (r.bottom - r.top) < 1500000) {
        convert_region(map, y, uv, stride, r);
        return 0;
    }
    RECT band = r;
    for (int i = 0; i < pool->count; i++) {
        ConvertJob *job = &pool->jobs[i];
        band.bottom = r.top + nv12_row(r.bottom - r.top, i + 1, pool->count + 1);
        job->map = map;
        job->y = y;
        job->uv = uv;
        job->stride = stride;
        job->rect = band;
        if (!SetEvent(job->start))
            return 1;
        band.top = band.bottom;
    }
    band.bottom = r.bottom;
    convert_region(map, y, uv, stride, band);
    return WaitForMultipleObjects(pool->count, pool->done, TRUE, 1000) != WAIT_OBJECT_0;
}

typedef struct {
    HCURSOR handle;
    LONG x, y;
    RECT clip;
} CursorPatch;

static CursorPatch cursor_patch(int visible, RECT bounds, HCURSOR *last, POINT *hot) {
    CURSORINFO ci = {.cbSize = sizeof(ci)};
    if (!visible || !GetCursorInfo(&ci) || !(ci.flags & CURSOR_SHOWING))
        return (CursorPatch){0};
    if (*last != ci.hCursor) {
        ICONINFO icon;
        if (!GetIconInfo(ci.hCursor, &icon))
            return (CursorPatch){0};
        *hot = (POINT){icon.xHotspot, icon.yHotspot};
        if (icon.hbmColor)
            DeleteObject(icon.hbmColor);
        if (icon.hbmMask)
            DeleteObject(icon.hbmMask);
        *last = ci.hCursor;
    }
    LONG x = ci.ptScreenPos.x - hot->x, y = ci.ptScreenPos.y - hot->y;
    RECT rect = {x & ~1L, y & ~1L, (x & ~1L) + ICON, (y & ~1L) + ICON}, clip;
    if (!IntersectRect(&clip, &rect, &bounds))
        return (CursorPatch){0};
    return (CursorPatch){ci.hCursor, x, y, clip};
}

// One DXGI producer and one encoder, in a dedicated capture subprocess.
// A published slot and the encoder's active slot must never be overwritten.
typedef struct {
    unsigned w, h;
    ID3D11Device *dev;
    ID3D11DeviceContext *dc;
    DesktopSource source;
    int monitor_clock[3];
    SRWLOCK lock;
    HANDLE published;
    int ready, active;
    uint8_t *pixels[3]; // writable storage for conversion and cursor composition
    uint8_t *view[3];   // published NV12, read-only for the lifetime of the slot
    int64_t stamp[3];
    LONG updates, accumulated, replaced;
    ConvertPool pool;
    GpuConvert compute;
} Feed;
static int read_desktop(Feed *feed) {
    unsigned w = feed->w, h = feed->h;
    ID3D11DeviceContext *dc = feed->dc;
    D3D11_TEXTURE2D_DESC desc = {w,
                                 h,
                                 1,
                                 1,
                                 DXGI_FORMAT_B8G8R8A8_UNORM,
                                 {1, 0},
                                 D3D11_USAGE_STAGING,
                                 0,
                                 D3D11_CPU_ACCESS_READ,
                                 0};
    ID3D11Texture2D *ring[3];
    int64_t stamps[3];
    int pending = 0, head = 0;
    // GPU 和编码槽的复用顺序不同。每个槽单独累积自上次使用以来的变化。
    RECT bounds = {0, 0, w, h}, changes[3], cursor_area[3] = {0};
    RECT gpu[3] = {bounds, bounds, bounds}, cpu[3] = {bounds, bounds, bounds};
    int packed[3];
    CursorPatch cursors[3];

    LARGE_INTEGER freq;
    QueryPerformanceFrequency(&freq);
    int count = 0, computed = 0, mapped_frames = 0;
    int64_t a = 0, b = 0, c = 0;
    for (int k = 0; k < 3; k++)
        CHECK(ID3D11Device_CreateTexture2D(feed->dev, &desc, NULL, &ring[k]));
    // Compose the pointer in a small CPU bitmap. No full frame GPU render pass.
    HDC mem = CreateCompatibleDC(NULL);
    BITMAPINFO bi = {.bmiHeader = {sizeof(BITMAPINFOHEADER), ICON, -ICON, 1, 32, BI_RGB}};
    uint8_t *bits = NULL;
    HBITMAP dib = CreateDIBSection(mem, &bi, DIB_RGB_COLORS, (void **)&bits, NULL, 0);
    if (!mem || !dib)
        return 1;
    SelectObject(mem, dib);
    HCURSOR last = NULL;
    POINT hot = {0};
    int pointer = 0;
    DesktopSource *src = &feed->source;
    CHECK(source_open(src));
    // Only the producer uses the immediate context. A mapped NV12 staging
    // buffer goes with its encoder slot, not with the GPU queue head. Recycle
    // it only after the slot is neither pending publication nor being encoded.
    ID3D11Buffer *held[3] = {0};
    int borrow = src->wgc.pool && feed->compute.enabled;
    Readback completion = {0};
    if (src->wgc.pool) {
        readback_init(&completion, feed->dev, dc);
        diagnostic("amf fence=%d\n", completion.enabled);
    }
    for (;;) {
        if (pending < 3) {
            DXGI_OUTDUPL_FRAME_INFO info;
            ID3D11Texture2D *image = NULL;
            DWORD timeout = !pending ? 40 : completion.enabled ? 0 : 1;
            HRESULT hr = source_acquire(src, timeout, &info, &image);
            if (hr != DXGI_ERROR_WAIT_TIMEOUT) {
                CHECK(hr);
                int dst = (head + pending) % 3;
                stamps[dst] = ticks();
                if (info.LastPresentTime.QuadPart) {
                    InterlockedIncrement(&feed->updates);
                    if (info.AccumulatedFrames > 1)
                        InterlockedExchangeAdd(&feed->accumulated, info.AccumulatedFrames - 1);
                }
                if (info.LastMouseUpdateTime.QuadPart)
                    pointer = info.PointerPosition.Visible;
                cursors[dst] = cursor_patch(pointer, bounds, &last, &hot);
                changes[dst] = src->wgc.pool ? bounds : info.LastPresentTime.QuadPart
                                ? desktop_damage(src->dup, bounds) : (RECT){0};
                for (int k = 0; k < 3; k++)
                    gpu[k] = damage_union(gpu[k], changes[dst]);
                // Keep small moves on the incremental path. A compute dispatch
                // doesn't refresh the corresponding BGRA staging slot. Leave
                // its damage pending until that slot is actually copied.
                RECT r = changes[dst];
                packed[dst] = feed->compute.enabled &&
                              (r.right - r.left) * (r.bottom - r.top) >= (LONG)(w * h / 2) &&
                              gpu_convert(&feed->compute, feed->dev, dc, image, w, h, dst,
                                          cursors[dst].clip);
                if (!packed[dst]) {
                    copy_region(dc, ring[dst], image, gpu[dst], bounds);
                    gpu[dst] = (RECT){0};
                }
                CHECK(source_release(src, image));
                if (!src->wgc.pool)
                    completion.enabled = 0;
                readback_signal(&completion, dst);
                ID3D11DeviceContext_Flush(dc);
                pending++;
            }
        }
        if (!pending)
            continue;
        int nv12 = packed[head];
        ID3D11Resource *stage = nv12 ? (ID3D11Resource *)feed->compute.readback[head]
                                     : (ID3D11Resource *)ring[head];
        int64_t stamp = stamps[head];
        D3D11_MAPPED_SUBRESOURCE map;
        HRESULT mapped =
            ID3D11DeviceContext_Map(dc, stage, 0, D3D11_MAP_READ,
                                    pending < 3 ? D3D11_MAP_FLAG_DO_NOT_WAIT : 0, &map);
        if (mapped == DXGI_ERROR_WAS_STILL_DRAWING) {
            if (completion.enabled)
                readback_wait(&completion, head, src->wgc.signal->arrived);
            continue;
        }
        CHECK(mapped);
        for (int k = 0; k < 3; k++)
            cpu[k] = damage_union(cpu[k], changes[head]);
        CursorPatch icon = cursors[head];
        int slot = head;
        head = (head + 1) % 3;
        pending--;
        AcquireSRWLockShared(&feed->lock);
        int i = 0;
        while (i == feed->active || i == feed->ready)
            i++;
        ReleaseSRWLockShared(&feed->lock);

        int64_t t1 = ticks();
        uint8_t *luma = feed->pixels[i], *chroma = luma + w * h;
        int pinned = 0;
        if (borrow && nv12 && !icon.handle) {
            ID3D11Buffer *fresh = held[i];
            if (fresh) {
                ID3D11DeviceContext_Unmap(dc, (ID3D11Resource *)fresh, 0);
            } else {
                D3D11_BUFFER_DESC desc;
                ID3D11Buffer_GetDesc((ID3D11Buffer *)stage, &desc);
                if (FAILED(ID3D11Device_CreateBuffer(feed->dev, &desc, NULL, &fresh)))
                    borrow = 0;
            }
            if (borrow) {
                held[i] = (ID3D11Buffer *)stage;
                feed->compute.readback[slot] = fresh;
                pinned = 1;
                mapped_frames++;
            }
        }
        feed->view[i] = pinned ? map.pData : luma;
        if (nv12) {
            if (!pinned)
                memcpy(luma, map.pData, w * h * 3 / 2);
            computed++;
        } else {
            if (convert_desktop(&feed->pool, map, luma, chroma, w, cpu[i]))
                return 1;
            // Clear the last cursor even when only its position changed.
            convert_region(map, luma, chroma, w, cursor_area[i]);
        }
        // The writable NV12 copy is stale whenever the encoder borrowed a
        // buffer. Force a full conversion on the next incremental CPU update.
        cpu[i] = pinned ? bounds : (RECT){0};
        cursor_area[i] = icon.clip;
        int64_t t2 = ticks();
        if (icon.handle) {
            RECT clip = icon.clip;
            const uint8_t *patch = (const uint8_t *)map.pData +
                                 (nv12 ? w * h * 3 / 2 : clip.top * map.RowPitch + clip.left * 4);
            UINT pitch = nv12 ? ICON * 4 : map.RowPitch;
            for (int j = 0; j < clip.bottom - clip.top; ++j)
                memcpy(bits + j * ICON * 4, patch + j * pitch, (clip.right - clip.left) * 4);
            DrawIconEx(mem, icon.x - clip.left, icon.y - clip.top, icon.handle, 0, 0, 0, NULL,
                       DI_NORMAL);
            GdiFlush();
            convert(bits, ICON * 4, clip.right - clip.left, clip.bottom - clip.top,
                    luma + clip.top * w + clip.left, chroma + clip.top / 2 * w + clip.left, w);
        }
        if (!pinned)
            ID3D11DeviceContext_Unmap(dc, stage, 0);
        a += t1 - stamp;
        b += t2 - t1;
        c += ticks() - t2;
        if (++count == 300) {
            diagnostic("amf read_us=%lld conv_us=%lld cursor_us=%lld compute_frames=%d mapped_frames=%d\n",
                       a * 1000000 / (300 * freq.QuadPart), b * 1000000 / (300 * freq.QuadPart),
                       c * 1000000 / (300 * freq.QuadPart), computed, mapped_frames);
            a = b = c = count = computed = mapped_frames = 0;
        }
        AcquireSRWLockExclusive(&feed->lock);
        if (feed->ready >= 0)
            InterlockedIncrement(&feed->replaced);
        feed->stamp[i] = stamp;
        feed->monitor_clock[i] = !!src->wgc.pool;
        feed->ready = i;
        ReleaseSRWLockExclusive(&feed->lock);
        SetEvent(feed->published);
    }
}
static DWORD WINAPI produce(void *arg) { return read_desktop(arg); }

static int run_cpu(ID3D11Device *dev, ID3D11DeviceContext *dc, DesktopSource source,
                   unsigned w, unsigned h, unsigned rate, unsigned device, int reader_paces) {
    if (!__builtin_cpu_supports("avx2"))
        return 1;
    Feed *feed = calloc(1, sizeof(Feed));
    if (!feed)
        return 1;
    feed->published = CreateEventW(NULL, FALSE, FALSE, NULL);
    if (!feed->published)
        return 1;
    feed->dev = dev;
    feed->dc = dc;
    feed->source = source;
    feed->w = w;
    feed->h = h;
    feed->ready = feed->active = -1;
    for (int i = 0; i < 3; i++)
        if (!(feed->pixels[i] = malloc(w * h * 3 / 2)))
            return 1;
    x264_param_t params;
    CHECK(x264_param_default_preset(&params, "ultrafast", "zerolatency"));
    const int trace_scene = GetEnvironmentVariableW(L"DESKLINK_SCENE_TRACE", NULL, 0) > 0;
    params.b_full_recon = trace_scene;
    params.i_csp = X264_CSP_NV12;
    params.i_width = w;
    params.i_height = h;
    params.i_fps_num = 60;
    params.i_fps_den = 1;
    params.i_threads = source.prefer_wgc ? 12 : 16;
    // A full 4K IDR can take several extra milliseconds on the wire even
    // on a fast LAN. Space out unsolicited IDRs on the high-throughput
    // path. Loss, decoder refresh and the first frame still force an IDR.
    params.i_keyint_max = source.prefer_wgc ? 300 : 60;
    params.b_repeat_headers = params.b_annexb = params.b_aud = 1;
    params.vui.i_colmatrix = 1;
    params.rc.i_rc_method = X264_RC_ABR;
    params.rc.i_bitrate = params.rc.i_vbv_max_bitrate = rate * 1000;
    params.rc.i_vbv_buffer_size = cpu_vbv_kbit(rate, source.prefer_wgc);
    x264_t *enc = x264_encoder_open(&params);
    if (!enc)
        return 1;
    start_converters(&feed->pool, w, h);
    if (device == 0x13c0 && w * h >= 3840 * 2160)
        init_gpu_convert(&feed->compute, dev, w, h);
    diagnostic("amf cpu=x264 threads=%d rate=%u conversion=%s lanes=%d compute=%d keyint=%d reader_paces=%d\n",
               params.i_threads, rate, use_vnni(w) ? "vnni" : "avx2", feed->pool.count + 1,
               feed->compute.enabled, params.i_keyint_max, reader_paces);
    HANDLE worker = CreateThread(NULL, 0, produce, feed, 0, NULL);
    if (!worker)
        return 1;
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    int64_t freq = frequency.QuadPart, next = ticks(), index = 0;
    HANDLE control = GetStdHandle(STD_INPUT_HANDLE), pipe = GetStdHandle(STD_OUTPUT_HANDLE);
    HANDLE timer = CreateWaitableTimerExW(NULL, NULL, 2, TIMER_ALL_ACCESS);
    FrameClock clock = {0};
    int paced = timer && feed->pool.count;
    timeBeginPeriod(1);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    const int trace_unique = GetEnvironmentVariableW(L"DESKLINK_TRACE_UNIQUE", NULL, 0) > 0;
    const int trace_cpu = trace_scene || trace_unique;
    uint64_t last_window = 0;
    const int64_t started = ticks();
    if (trace_scene)
        diagnostic("amf scene_clock qpc=%lld frequency=%lld\n", started, freq);
    int force = 1, fresh = 0, cost[300], count = 0;
    int gaps[300], ngaps = 0;
    int64_t last_sent = 0, last_unique = 0, window = ticks();
    DesktopIdle idle = {0};
    for (;;) {
        if (WaitForSingleObject(worker, 0) != WAIT_TIMEOUT)
            return 1;
        int64_t now = ticks();
        if (now < next) {
            LARGE_INTEGER due = {.QuadPart = -(next - now) * 10000000 / freq};
            if (timer && SetWaitableTimer(timer, &due, 0, NULL, NULL, 0))
                WaitForSingleObject(timer, 20);
            else
                Sleep(1);
            continue;
        }
        DWORD n = 0;
        if (!PeekNamedPipe(control, NULL, 0, NULL, &n, NULL))
            return 0;
        if (n) {
            BYTE buf[64];
            if (!ReadFile(control, buf, n > 64 ? 64 : n, &n, NULL))
                return 0;
            unsigned target = rate;
            for (DWORD j = 0; j < n; j++) {
                if (!buf[j])
                    force = 1;
                else
                    target = buf[j];
            }
            if (target != rate) {
                params.rc.i_bitrate = params.rc.i_vbv_max_bitrate = target * 1000;
                params.rc.i_vbv_buffer_size = cpu_vbv_kbit(target, source.prefer_wgc);
                CHECK(x264_encoder_reconfig(enc, &params));
                rate = target;
                diagnostic("amf rate=%u frame=%llu\n", rate, (unsigned long long)index);
            }
        }
        AcquireSRWLockExclusive(&feed->lock);
        // DXGI can report a new presentation of the same video picture.
        // Only advance on an actual NV12 change. Protect both slots while
        // comparing, before releasing the old active buffer to the producer.
        int changed = feed->ready >= 0 &&
                      (feed->active < 0 || memcmp(feed->view[feed->active], feed->view[feed->ready],
                                                  (size_t)w * h * 3 / 2) != 0);
        if (changed)
            feed->active = feed->ready;
        feed->ready = -1;
        int i = feed->active;
        ReleaseSRWLockExclusive(&feed->lock);
        // IDRs and idle keepalives are never included in effective cadence
        // unless they also carry new pixels. Wake immediately on publication.
        if (i < 0 || (!changed && !force && now - last_sent < freq / 2)) {
            WaitForSingleObject(feed->published, 8);
            continue;
        }
        if (!changed && force && feed->monitor_clock[i]) {
            unsigned wait = refresh_wait_ms(now, last_sent, freq);
            if (wait) {
                WaitForSingleObject(feed->published, wait);
                continue;
            }
        }
        if (source.prefer_wgc) {
            int signal = desktop_idle(&idle, now, freq, changed);
            if (signal)
                diagnostic(signal > 0 ? "amf desktop idle\n" : "amf desktop active\n");
        }
        last_sent = now;
        if (paced) {
            // A late frame followed by an on-time WGC frame must not shift
            // every subsequent encode by up to a full display period.
            next = feed->monitor_clock[i] ? now : sample_limit(next, now, freq);
        } else {
            if (now - next > freq / 60)
                next = now;
            next += freq / 60;
        }
        x264_picture_t pic, encoded;
        x264_picture_init(&pic);
        pic.img.i_csp = X264_CSP_NV12;
        pic.img.i_plane = 2;
        pic.img.i_stride[0] = pic.img.i_stride[1] = w;
        pic.img.plane[0] = feed->view[i];
        pic.img.plane[1] = pic.img.plane[0] + w * h;
        pic.i_pts = index++;
        pic.i_type = force ? X264_TYPE_IDR : X264_TYPE_AUTO;
        force = 0;
        int nals;
        x264_nal_t *nal;
        int64_t encode_start = trace_cpu ? ticks() : 0;
        int bytes = x264_encoder_encode(enc, &nal, &nals, &pic, &encoded);
        if (bytes <= 0 || !nals)
            return 1;
        int64_t encoded_at = (changed || trace_cpu) ? ticks() : 0;
        if (changed) {
            int64_t end = encoded_at;
            // 读取线程已有高精度时钟时立即写入，允许下一帧同时开始编码。
            if (paced && !reader_paces)
                end = pace_packet(&clock, timer, end, freq);
            cost[fresh++] = (int)((end - feed->stamp[i]) * 1000000 / freq);
            if (last_unique)
                gaps[ngaps++] = (int)min((end - last_unique) * 1000000 / freq, INT_MAX);
            if (trace_scene) {
                unsigned scene = scene_marker(feed->view[i], w, h);
                uint64_t window_id = (scene >> 20) == 2 ? scene_window(feed->view[i], w, h) : 0;
                unsigned recon = scene_marker_pitch(encoded.img.plane[0], w, h, encoded.img.i_stride[0]);
                diagnostic("amf unique=%lld end_us=%lld cost_us=%d bytes=%d scene=%u move=%d recon=%u\n",
                           index, (end - started) * 1000000 / freq, cost[fresh - 1], bytes,
                           scene, window_id ? window_id != last_window : -1, recon);
                if (window_id)
                    last_window = window_id;
            } else if (trace_unique) {
                diagnostic("amf unique=%lld end_us=%lld cost_us=%d bytes=%d\n", index,
                           (end - started) * 1000000 / freq, cost[fresh - 1], bytes);
            }
            last_unique = end;
        } else if (trace_scene) {
            // Keep the packet index aligned for decoder comparisons across a
            // refresh or idle keepalive. Never count the repeated picture.
            diagnostic("amf repeat=%lld scene=%u recon=%u key=%d\n", index,
                       scene_marker(feed->view[i], w, h),
                       scene_marker_pitch(encoded.img.plane[0], w, h, encoded.img.i_stride[0]),
                       !!encoded.b_keyframe);
        }
        if (++count == 300) {
            qsort(cost, fresh, sizeof(int), compare_us);
            diagnostic("amf frames=300 updates=%ld accumulated=%ld capture_to_packet_p50_us=%d "
                       "p99_us=%d fresh=%d replaced=%ld\n",
                       InterlockedExchange(&feed->updates, 0),
                       InterlockedExchange(&feed->accumulated, 0),
                       fresh ? cost[(fresh - 1) / 2] : 0, fresh ? cost[(fresh * 99 - 1) / 100] : 0,
                       fresh, InterlockedExchange(&feed->replaced, 0));
            int64_t end = ticks();
            qsort(gaps, ngaps, sizeof(int), compare_us);
            diagnostic(
                "amf effective=%d elapsed_us=%lld intervals=%d gap_p99_us=%d gap_max_us=%d\n",
                fresh, (end - window) * 1000000 / freq, ngaps,
                ngaps ? gaps[(ngaps * 99 - 1) / 100] : 0, ngaps ? gaps[ngaps - 1] : 0);
            window = end;
            count = fresh = ngaps = 0;
        }
        DWORD hdr = __builtin_bswap32((uint32_t)bytes | ((uint32_t)!!encoded.b_keyframe << 31));
        int64_t writing = trace_cpu ? ticks() : 0;
        if (write_all(pipe, &hdr, 4))
            return 1;
        int64_t payload = trace_cpu ? ticks() : 0;
        if (write_all(pipe, nal[0].p_payload, bytes))
            return 1;
        if (trace_cpu) {
            int64_t written = ticks();
            if (written - encoded_at >= freq * 8 / 1000 ||
                (changed && encoded_at - feed->stamp[i] >= freq * 30 / 1000)) {
                diagnostic("amf cpu_stages=%lld encode_us=%lld post_us=%lld header_us=%lld "
                           "payload_us=%lld\n", index,
                           (encoded_at - encode_start) * 1000000 / freq,
                           (writing - encoded_at) * 1000000 / freq,
                           (payload - writing) * 1000000 / freq, (written - payload) * 1000000 / freq);
            }
        }
    }
}
