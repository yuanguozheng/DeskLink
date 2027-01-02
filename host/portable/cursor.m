#import <AppKit/AppKit.h>
#include <math.h>

// 只取当前光标形状，排除桌面画面和本地光标坐标。
// 协议使用从上到下排列的预乘 BGRA，每点对应两个像素。
size_t dl_pointer_shape(uint8_t *dst, size_t capacity) {
    @autoreleasepool {
        NSCursor *cursor = NSCursor.currentSystemCursor;
        NSImage *image = cursor.image;
        NSSize size = image.size;
        NSPoint hot = cursor.hotSpot;
        if (!image || !isfinite(size.width) || !isfinite(size.height) ||
            size.width <= 0 || size.height <= 0 || !isfinite(hot.x) || !isfinite(hot.y))
            return 0;
        double scale = MIN(2.0, 128.0 / MAX(size.width, size.height));
        int w = MAX(1, (int)lround(size.width * scale));
        int h = MAX(1, (int)lround(size.height * scale));
        size_t length = 4 + 4 * w * h;
        if (!dst || w > 128 || h > 128 || capacity < length) return 0;
        NSRect bounds = NSMakeRect(0, 0, size.width, size.height);
        CGImageRef src = [image CGImageForProposedRect:&bounds context:nil hints:nil];
        if (!src) return 0;
        CGColorSpaceRef rgb = CGColorSpaceCreateDeviceRGB();
        if (!rgb) return 0;
        CGContextRef context = CGBitmapContextCreate(dst + 4, w, h, 8, w * 4, rgb,
            kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(rgb);
        if (!context) return 0;
        CGContextSetBlendMode(context, kCGBlendModeCopy);
        CGContextDrawImage(context, CGRectMake(0, 0, w, h), src);
        CGContextRelease(context);
        dst[0] = w;
        dst[1] = h;
        dst[2] = lround(MIN(w - 1, MAX(0, hot.x * scale)));
        dst[3] = lround(MIN(h - 1, MAX(0, hot.y * scale)));
        return length;
    }
}
