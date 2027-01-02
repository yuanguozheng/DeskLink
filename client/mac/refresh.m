// The window is consulted only by the AppKit thread. The presentation
// worker owns its display link, including startup and teardown.
#import <AppKit/AppKit.h>
#import <CoreVideo/CoreVideo.h>
#import <mach/mach_time.h>
#import <stdatomic.h>

uint32_t dl_refresh_screen(NSWindow *window) {
    if (!window.visible || window.miniaturized) return 0;
    NSScreen *screen = window.screen;
    if (!screen || screen.maximumFramesPerSecond != 60 ||
        screen.minimumRefreshInterval < 0.01660 || screen.maximumRefreshInterval > 0.01675 ||
        screen.maximumRefreshInterval != screen.minimumRefreshInterval) return 0;
    return [screen.deviceDescription[@"NSScreenNumber"] unsignedIntValue];
}

@interface DLRefresh : NSObject {
@public
    CVDisplayLinkRef display;
    mach_timebase_info_data_t scale;
    _Atomic uint64_t stamp;
    _Atomic uint64_t period;
}
@end
@implementation DLRefresh
@end

void dl_refresh_end(void *value) {
    if (!value) return;
    DLRefresh *clock = (__bridge_transfer DLRefresh *)value;
    CVDisplayLinkStop(clock->display);
    CVDisplayLinkRelease(clock->display);
}

void *dl_refresh_start(uint32_t screen) {
    DLRefresh *clock = [DLRefresh new];
    if (!clock) return NULL;
    atomic_init(&clock->stamp, 0);
    atomic_init(&clock->period, 0);
    if (mach_timebase_info(&clock->scale) != KERN_SUCCESS || !clock->scale.numer ||
        !clock->scale.denom ||
        CVDisplayLinkCreateWithCGDisplay(screen, &clock->display) != kCVReturnSuccess)
        return NULL;
    // A callback still in flight keeps its two atomics alive on screen changes.
    CVReturn result = CVDisplayLinkSetOutputHandler(clock->display,
        ^CVReturn(CVDisplayLinkRef link, const CVTimeStamp *now, const CVTimeStamp *next,
                  CVOptionFlags in, CVOptionFlags *out) {
            if ((next->flags & kCVTimeStampHostTimeValid) &&
                (next->flags & kCVTimeStampVideoRefreshPeriodValid) &&
                next->videoTimeScale > 0 && next->videoRefreshPeriod > 0 &&
                next->videoRefreshPeriod < next->videoTimeScale) {
                uint64_t period = (1000000000ull * next->videoRefreshPeriod +
                                   next->videoTimeScale / 2) / next->videoTimeScale;
                atomic_store(&clock->period, period);
                atomic_store(&clock->stamp, next->hostTime);
            } else {
                atomic_store(&clock->stamp, 0);
            }
            return kCVReturnSuccess;
        });
    if (result != kCVReturnSuccess || CVDisplayLinkStart(clock->display) != kCVReturnSuccess) {
        CVDisplayLinkRelease(clock->display);
        return NULL;
    }
    return (__bridge_retained void *)clock;
}

uint64_t dl_refresh_read(void *value, int64_t *relative_ns) {
    DLRefresh *clock = (__bridge DLRefresh *)value;
    uint64_t stamp = atomic_load(&clock->stamp);
    if (!stamp) return 0;
    int64_t ticks = (int64_t)stamp - (int64_t)mach_absolute_time();
    *relative_ns = (int64_t)((__int128)ticks * clock->scale.numer / clock->scale.denom);
    return atomic_load(&clock->period);
}
