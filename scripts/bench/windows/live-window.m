// SPDX-License-Identifier: GPL-3.0-or-later
// 在已授权的 Mac 主屏上移动独立的 AppKit 窗口，不生成系统鼠标事件。
// 页面的每一条编号都预先印在图中。只有窗口到达相应位置时，
// 对应编号才会经过屏幕中心，停在同一位置不会继续产生新编号。
#import <Cocoa/Cocoa.h>
#import <QuartzCore/QuartzCore.h>
#import "live-panel.h"

enum { W = 3840, H = 2160, PageW = 2464, PageH = 1360, Steps = 60 };
static BOOL fixedDocument, numberedPages;

// 一秒内的 60 个位置在垂直方向上各占一行。下一秒反向移动，
// 水平方向取另一半正弦曲线。用整点坐标，兼容 1x 与 2x 输出。
static int leftAt(int n) {
    return (W - PageW)/2 + 2 * (int)lround(285.0*sin(M_PI*n/Steps));
}
static int bottomAt(int n) {
    int i = n % Steps;
    // 两种位置对照使用相同轨迹。把返程放在相邻两行之间，120 个位置互不重叠。
    if ((fixedDocument || numberedPages) && (n/Steps)%2)
        return 8 + 12 * (Steps-1-i) + 6;
    // 最高点留出 72 像素，防止 2x 屏幕上 AppKit 将窗口压到菜单栏下方。
    return 8 + 12 * ((n / Steps) % 2 ? Steps - i : i);
}

static CGContextRef bitmap(int w, int h) {
    CGColorSpaceRef rgb = CGColorSpaceCreateDeviceRGB();
    CGContextRef ctx = CGBitmapContextCreate(NULL, w, h, 8, 4*w, rgb,
        kCGImageAlphaNoneSkipLast | kCGBitmapByteOrder32Big);
    CGColorSpaceRelease(rgb);
    if (!ctx) exit(3);
    return ctx;
}

static CGImageRef document(int w, int h) {
    CGContextRef ctx = bitmap(w,h);
    CGContextSetRGBFillColor(ctx, .93,.95,.99,1);
    CGContextFillRect(ctx, CGRectMake(0,0,w,h));
    for (int y=22; y<h-100; y+=38) {
        for (int x=32; x<w-400; x+=530) {
            unsigned v = (unsigned)(x*71 + y*151);
            CGContextSetRGBFillColor(ctx, .12+(v%29)/100.,.29,.43,1);
            for (int i=0; i<32; i++) {
                v = v*1664525u + 1013904223u;
                if (v%5) CGContextFillRect(ctx,CGRectMake(x+i*14,y,10,12+(v%13)));
            }
        }
    }
    CGContextSetRGBFillColor(ctx, .1,.2,.39,1);
    CGContextFillRect(ctx,CGRectMake(0,h-76,w,76));
    for (int i=0; i<3; ++i) {
        CGContextSetRGBFillColor(ctx,1-.38*i,.42+.22*i,.35,1);
        CGContextFillEllipseInRect(ctx,CGRectMake(32+i*38,h-50,24,24));
    }
    CGImageRef image = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return image;
}

static CGImageRef page(CGImageRef base, int first) {
    CGContextRef ctx = bitmap(PageW, PageH);
    CGContextDrawImage(ctx, CGRectMake(0,0,PageW,PageH),base);
    // 换页和移动可能在不同的合成周期生效。对照模式下每页都印有整个
    // 往返轨迹，编号同时标识当前显示的页和此刻的位置，包括上一页。
    BOOL full = fixedDocument || numberedPages;
    int start = full ? 0 : first;
    int pageOffset = numberedPages ? (first/Steps)*(2*Steps) : 0;
    for (int n=start; n<start+(full ? 2*Steps : Steps); ++n) {
        int x = (W-768)/2 - leftAt(n);
        int half = full ? 3 : 5;
        int y = H/2 - bottomAt(n) - half;
        unsigned id = (2u << 20) | (unsigned)(pageOffset+n);
        unsigned checksum = (id ^ (id>>8) ^ (id>>16) ^ 0xa5) & 255;
        uint64_t marker = 0xd35au | ((uint64_t)id<<16) | ((uint64_t)checksum<<40);
        for (int i=0; i<48; ++i) {
            CGContextSetGrayFillColor(ctx,(marker>>i)&1,1);
            CGContextFillRect(ctx,CGRectMake(x+i*16,y,16,2*half));
        }
    }
    CGImageRef image = CGBitmapContextCreateImage(ctx);
    CGContextRelease(ctx);
    return image;
}

static NSPanel *window(NSRect rect, BOOL shadow, CGImageRef image) {
    NSPanel *panel = [[DLTestPanel alloc] initWithContentRect:rect
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    panel.hidesOnDeactivate = NO;
    panel.level = NSNormalWindowLevel;
    panel.hasShadow = shadow;
    panel.opaque = YES;
    CALayer *layer = [CALayer layer];
    layer.contents = (__bridge id)image;
    panel.contentView.layer = layer;
    panel.contentView.wantsLayer = YES;
    [panel orderFrontRegardless];
    return panel;
}

@interface WindowRun : NSObject {
    NSPanel *back, *front;
    NSScreen *screen;
    CADisplayLink *clock;
    int count, index;
    CGFloat scale;
    CFTimeInterval began;
    CGImageRef base, next;
    dispatch_semaphore_t available;
}
@end

@implementation WindowRun
- (BOOL)start:(int)seconds {
    screen = NSScreen.screens.firstObject;
    scale = screen.backingScaleFactor;
    if ((scale!=1 && scale!=2) || NSWidth(screen.frame)*scale!=W ||
        NSHeight(screen.frame)*scale!=H) return NO;
    count = seconds*Steps;
    CGImageRef background = document(W,H);
    dlGuardDisplay(screen);
    back = window(screen.frame, NO, background);
    CGImageRelease(background);
    base = document(PageW,PageH);
    // 编号页尚未放入前先显示普通文档，防止首帧提前计入。
    front = window(NSMakeRect(NSMinX(screen.frame),NSMinY(screen.frame),PageW/scale,PageH/scale),
                   YES, base);
    next = page(base,0);
    available = dispatch_semaphore_create(1);
    clock = [screen displayLinkWithTarget:self selector:@selector(tick:)];
    clock.preferredFrameRateRange = CAFrameRateRangeMake(60,60,60);
    began = CACurrentMediaTime();
    fprintf(stderr,"appkit ready 3840x2160 scale=%.0f count=%d\n",scale,count);
    [clock addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    return YES;
}
- (void)tick:(CADisplayLink *)sender {
    double now = CACurrentMediaTime();
    if (now-began < .4) return;
    NSPoint at = NSMakePoint(NSMinX(screen.frame) + leftAt(index)/scale,
                             NSMinY(screen.frame) + bottomAt(index)/scale);
    [CATransaction begin];
    [CATransaction setDisableActions:YES];
    if (index==0 || (!fixedDocument && index%Steps==0)) {
        if (dispatch_semaphore_wait(available,DISPATCH_TIME_NOW)) exit(4);
        front.contentView.layer.contents = (__bridge id)next;
        CGImageRelease(next);
        int first = index+Steps;
        if (!fixedDocument && first < count) {
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
                self->next = page(self->base,first);
                dispatch_semaphore_signal(self->available);
            });
        }
    }
    [front setFrameOrigin:at];
    [CATransaction commit];
    dlSceneProgress();
    if (!NSEqualPoints(at,front.frame.origin)) {
        fprintf(stderr,"appkit constrained id=%d target=%.1f,%.1f actual=%.1f,%.1f top_margin=%.1f\n",
            index,at.x,at.y,NSMinX(front.frame),NSMinY(front.frame),
            NSMaxY(screen.frame)-NSMaxY(screen.visibleFrame));
        exit(5);
    }
    const char *format = numberedPages ? " cycle=120 page_steps=60" :
                         fixedDocument ? " cycle=120" : "";
    fprintf(stdout,"source scene=2 id=%d start_us=%.0f shown_us=0%s\n",
            index,now*1e6,format);
    if (++index == count) {
        [clock invalidate];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,400*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
            [self->front orderOut:nil]; [self->back orderOut:nil];
            CGImageRelease(self->base);
            fprintf(stderr,"finished count=%d\n",self->index);
            exit(0);
        });
    }
}
@end

int main(int argc,char **argv) {
    @autoreleasepool {
        fixedDocument = argc==3 && !strcmp(argv[2],"fixed");
        numberedPages = argc==3 && !strcmp(argv[2],"pages");
        int seconds = (argc==2 || fixedDocument || numberedPages) ? atoi(argv[1]) : 0;
        if (seconds<1 || seconds>300) return 1;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        WindowRun *driver = [WindowRun new];
        if (![driver start:seconds]) return 2;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(seconds+15)*NSEC_PER_SEC),
                       dispatch_get_main_queue(),^{exit(6);});
        [NSApp run];
    }
    return 0;
}
