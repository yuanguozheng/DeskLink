#include <x264.h>
__attribute__((target("avx2"))) static void convert(const unsigned char *restrict src, int pitch,
                                                    int w, int h, unsigned char *restrict dest,
                                                    unsigned char *restrict chroma, int stride) {
    for (int y = 0; y < h; y += 2) {
        const unsigned char *a = src + y * pitch, *b = a + pitch;
        unsigned char *yy = dest + y * stride, *uv = chroma + y / 2 * stride;
        for (int x = 0; x < w; x++) {
            yy[x] = 16 + ((16 * a[4 * x] + 157 * a[4 * x + 1] + 47 * a[4 * x + 2] + 128) >> 8);
            yy[stride + x] =
                16 + ((16 * b[4 * x] + 157 * b[4 * x + 1] + 47 * b[4 * x + 2] + 128) >> 8);
        }
        for (int x = 0; x < w; x += 2) {
            int B = a[4 * x] + b[4 * x] + a[4 * x + 4] + b[4 * x + 4];
            int G = a[4 * x + 1] + b[4 * x + 1] + a[4 * x + 5] + b[4 * x + 5];
            int R = a[4 * x + 2] + b[4 * x + 2] + a[4 * x + 6] + b[4 * x + 6];
            uv[x] = 128 + ((112 * B - 86 * G - 26 * R + 512) >> 10);
            uv[x + 1] = 128 + ((112 * R - 102 * G - 10 * B + 512) >> 10);
        }
    }
}
// One DXGI producer and one encoder, in a dedicated capture subprocess.
// A published slot and the encoder's active slot must never be overwritten.
typedef struct {
    unsigned w, h;
    ID3D11Device *dev;
    ID3D11DeviceContext *dc;
    IDXGIOutputDuplication *dup;
    SRWLOCK lock;
    HANDLE published;
    int ready, active;
    uint8_t *pixels[3];
    int64_t stamp[3];
    LONG updates, accumulated, replaced;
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

    LARGE_INTEGER freq;
    QueryPerformanceFrequency(&freq);
    int count = 0;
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
    for (;;) {
        if (pending < 3) {
            DXGI_OUTDUPL_FRAME_INFO info;
            IDXGIResource *desktop = NULL;
            HRESULT hr = IDXGIOutputDuplication_AcquireNextFrame(feed->dup, pending ? 1 : 40, &info,
                                                                 &desktop);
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
                ID3D11Texture2D *image;
                CHECK(IDXGIResource_QueryInterface(desktop, &IID_ID3D11Texture2D, (void **)&image));
                ID3D11DeviceContext_CopyResource(dc, (ID3D11Resource *)ring[dst],
                                                 (ID3D11Resource *)image);
                ID3D11Texture2D_Release(image);
                IDXGIResource_Release(desktop);
                CHECK(IDXGIOutputDuplication_ReleaseFrame(feed->dup));
                ID3D11DeviceContext_Flush(dc);
                pending++;
            }
        }
        if (!pending)
            continue;
        ID3D11Texture2D *stage = ring[head];
        int64_t stamp = stamps[head];
        D3D11_MAPPED_SUBRESOURCE map;
        HRESULT mapped =
            ID3D11DeviceContext_Map(dc, (ID3D11Resource *)stage, 0, D3D11_MAP_READ,
                                    pending < 3 ? D3D11_MAP_FLAG_DO_NOT_WAIT : 0, &map);
        if (mapped == DXGI_ERROR_WAS_STILL_DRAWING)
            continue;
        CHECK(mapped);
        head = (head + 1) % 3;
        pending--;
        AcquireSRWLockShared(&feed->lock);
        int i = 0;
        while (i == feed->active || i == feed->ready)
            i++;
        ReleaseSRWLockShared(&feed->lock);

        int64_t t1 = ticks();
        uint8_t *luma = feed->pixels[i], *chroma = luma + w * h;
        convert(map.pData, map.RowPitch, w, h, luma, chroma, w);
        int64_t t2 = ticks();
        RECT clip = {0}, bounds = {0, 0, w, h};

        CURSORINFO ci = {.cbSize = sizeof(ci)};
        if (pointer && GetCursorInfo(&ci) && (ci.flags & CURSOR_SHOWING)) {
            if (last != ci.hCursor) {
                ICONINFO icon;
                if (GetIconInfo(ci.hCursor, &icon)) {
                    hot = (POINT){icon.xHotspot, icon.yHotspot};
                    if (icon.hbmColor)
                        DeleteObject(icon.hbmColor);
                    if (icon.hbmMask)
                        DeleteObject(icon.hbmMask);
                    last = ci.hCursor;
                }
            }
            LONG x = ci.ptScreenPos.x - hot.x, y = ci.ptScreenPos.y - hot.y;
            // Align the patch to complete 4:2:0 chroma samples.
            RECT rect = {x & ~1L, y & ~1L, (x & ~1L) + ICON, (y & ~1L) + ICON};
            if (IntersectRect(&clip, &rect, &bounds)) {
                for (int j = clip.top; j < clip.bottom; j++) {
                    uint8_t *src = (uint8_t *)map.pData + j * map.RowPitch + clip.left * 4;

                    memcpy(bits + (j - clip.top) * ICON * 4, src, (clip.right - clip.left) * 4);
                }
                DrawIconEx(mem, x - clip.left, y - clip.top, ci.hCursor, 0, 0, 0, NULL, DI_NORMAL);
                GdiFlush();
                convert(bits, ICON * 4, clip.right - clip.left, clip.bottom - clip.top,
                        luma + clip.top * w + clip.left, chroma + clip.top / 2 * w + clip.left, w);
            }
        }
        ID3D11DeviceContext_Unmap(dc, (ID3D11Resource *)stage, 0);
        a += t1 - stamp;
        b += t2 - t1;
        c += ticks() - t2;
        if (++count == 300) {
            diagnostic("amf read_us=%lld conv_us=%lld cursor_us=%lld\n",
                       a * 1000000 / (300 * freq.QuadPart), b * 1000000 / (300 * freq.QuadPart),
                       c * 1000000 / (300 * freq.QuadPart));
            a = b = c = count = 0;
        }
        AcquireSRWLockExclusive(&feed->lock);
        if (feed->ready >= 0)
            InterlockedIncrement(&feed->replaced);
        feed->stamp[i] = stamp;
        feed->ready = i;
        ReleaseSRWLockExclusive(&feed->lock);
        SetEvent(feed->published);
    }
}
static DWORD WINAPI produce(void *arg) { return read_desktop(arg); }
static int run_cpu(ID3D11Device *dev, ID3D11DeviceContext *dc, IDXGIOutputDuplication *dup,
                   unsigned w, unsigned h, unsigned rate) {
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
    feed->dup = dup;
    feed->w = w;
    feed->h = h;
    feed->ready = feed->active = -1;
    for (int i = 0; i < 3; i++)
        if (!(feed->pixels[i] = malloc(w * h * 3 / 2)))
            return 1;
    x264_param_t params;
    CHECK(x264_param_default_preset(&params, "ultrafast", "zerolatency"));
    params.i_csp = X264_CSP_NV12;
    params.i_width = w;
    params.i_height = h;
    params.i_fps_num = 60;
    params.i_fps_den = 1;
    params.i_threads = 16;
    params.i_keyint_max = 60;
    params.b_repeat_headers = params.b_annexb = params.b_aud = 1;
    params.vui.i_colmatrix = 1;
    params.rc.i_rc_method = X264_RC_ABR;
    params.rc.i_bitrate = params.rc.i_vbv_max_bitrate = rate * 1000;
    params.rc.i_vbv_buffer_size = rate * 40;
    x264_t *enc = x264_encoder_open(&params);
    if (!enc)
        return 1;
    HANDLE worker = CreateThread(NULL, 0, produce, feed, 0, NULL);
    if (!worker)
        return 1;
    diagnostic("amf cpu=x264 threads=%d rate=%u\n", params.i_threads, rate);
    LARGE_INTEGER frequency;
    QueryPerformanceFrequency(&frequency);
    int64_t freq = frequency.QuadPart, next = ticks(), index = 0;
    HANDLE control = GetStdHandle(STD_INPUT_HANDLE), pipe = GetStdHandle(STD_OUTPUT_HANDLE);
    HANDLE timer = CreateWaitableTimerExW(NULL, NULL, 2, TIMER_ALL_ACCESS);
    timeBeginPeriod(1);
    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
    const int trace_unique = GetEnvironmentVariableW(L"DESKLINK_TRACE_UNIQUE", NULL, 0) > 0;
    const int64_t started = ticks();
    int force = 1, fresh = 0, cost[300], count = 0;
    int gaps[300], ngaps = 0;
    int64_t last_sent = 0, last_unique = 0, window = ticks();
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
                params.rc.i_vbv_buffer_size = target * 40;
                CHECK(x264_encoder_reconfig(enc, &params));
                rate = target;
                diagnostic("amf rate=%u frame=%llu\n", rate, (unsigned long long)index);
            }
        }
        AcquireSRWLockExclusive(&feed->lock);
        // DXGI can report a new presentation of the same video picture.
        // Only advance on an actual NV12 change. Protect both slots while
        // comparing, before releasing the old active buffer to the producer.
        int changed = feed->ready >= 0 && (feed->active < 0 || memcmp(feed->pixels[feed->active],
                                                                      feed->pixels[feed->ready],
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
        last_sent = now;
        if (now - next > freq / 60)
            next = now;
        next += freq / 60;
        x264_picture_t pic, encoded;
        x264_picture_init(&pic);
        pic.img.i_csp = X264_CSP_NV12;
        pic.img.i_plane = 2;
        pic.img.i_stride[0] = pic.img.i_stride[1] = w;
        pic.img.plane[0] = feed->pixels[i];
        pic.img.plane[1] = pic.img.plane[0] + w * h;
        pic.i_pts = index++;
        pic.i_type = force ? X264_TYPE_IDR : X264_TYPE_AUTO;
        force = 0;
        int nals;
        x264_nal_t *nal;
        int bytes = x264_encoder_encode(enc, &nal, &nals, &pic, &encoded);
        if (bytes <= 0 || !nals)
            return 1;
        if (changed) {
            int64_t end = ticks();
            cost[fresh++] = (int)((end - feed->stamp[i]) * 1000000 / freq);
            if (last_unique)
                gaps[ngaps++] = (int)min((end - last_unique) * 1000000 / freq, INT_MAX);
            if (trace_unique)
                diagnostic("amf unique=%lld end_us=%lld cost_us=%d bytes=%d\n", index,
                           (end - started) * 1000000 / freq, cost[fresh - 1], bytes);
            last_unique = end;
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
        if (write_all(pipe, &hdr, 4) || write_all(pipe, nal[0].p_payload, bytes))
            return 1;
    }
}
