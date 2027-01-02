// SPDX-License-Identifier: GPL-3.0-or-later
// 只供独立的前台负载程序使用。每次运行只测一块屏，切屏后必须重新采样。
#pragma once
#import <Cocoa/Cocoa.h>
#include <stdatomic.h>
#include <unistd.h>

// 不接管键盘或监听系统输入。只要用户点击测试窗口，就撤掉所有测试画面。
@interface DLTestPanel : NSPanel
@end
@implementation DLTestPanel
- (void)sendEvent:(NSEvent *)event {
    if (event.type == NSEventTypeLeftMouseDown || event.type == NSEventTypeRightMouseDown ||
        event.type == NSEventTypeOtherMouseDown) {
        [self orderOut:nil];
        fprintf(stderr, "scene_cancel reason=click\n");
        exit(8);
    }
    [super sendEvent:event];
}
@end

static atomic_uint dlProgress;
static void dlSceneProgress(void) {
    atomic_fetch_add_explicit(&dlProgress, 1, memory_order_relaxed);
}

// 移除显示器后旧的 displayLink 可能不再回调。独立检查进度，即使主线程
// 或 drawable 阻塞也不会让最后一帧一直盖着桌面。中断的轮次不能记作完成。
static void dlGuardDisplay(NSScreen *screen) {
    NSNumber *number = screen.deviceDescription[@"NSScreenNumber"];
    NSRect frame = screen.frame;
    CGFloat scale = screen.backingScaleFactor;
    NSInteger hz = screen.maximumFramesPerSecond;
    [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidChangeScreenParametersNotification
        object:nil queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
            NSScreen *current = NSScreen.screens.firstObject;
            if (![number isEqual:current.deviceDescription[@"NSScreenNumber"]] ||
                !NSEqualRects(frame, current.frame) || scale != current.backingScaleFactor ||
                hz != current.maximumFramesPerSecond) {
                fprintf(stderr, "scene_cancel reason=display_changed\n");
                exit(9);
            }
        }];
    static dispatch_source_t watchdog;
    watchdog = dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER, 0, 0,
                                     dispatch_get_global_queue(QOS_CLASS_UTILITY, 0));
    __block unsigned last = 0, idle = 0;
    dispatch_source_set_timer(watchdog, dispatch_time(DISPATCH_TIME_NOW, NSEC_PER_SEC),
                              NSEC_PER_SEC, 50 * NSEC_PER_MSEC);
    dispatch_source_set_event_handler(watchdog, ^{
        unsigned count = atomic_load_explicit(&dlProgress, memory_order_relaxed);
        idle = count == last ? idle + 1 : 0;
        last = count;
        if (idle >= (count ? 2 : 8)) {
            static const char msg[] = "scene_cancel reason=no_progress\n";
            write(STDERR_FILENO, msg, sizeof(msg)-1);
            _exit(10);
        }
    });
    dispatch_resume(watchdog);
}
