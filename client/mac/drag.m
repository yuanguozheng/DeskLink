// Finder 提供目标 URL 后才读取远端文件。所有文件承诺共用串行队列，不阻塞主线程。
#import <AppKit/AppKit.h>
#import <UniformTypeIdentifiers/UniformTypeIdentifiers.h>
#import <objc/runtime.h>
#import <QuartzCore/QuartzCore.h>

extern bool dl_receive_drop(void *view, void *urls, double x, double y);
extern bool dl_fetch_promise(void *sender, uint64_t token, uint16_t index,
                             const char *name, const char *path);
extern void dl_release_sender(void *sender);

@interface DLFileSource : NSObject <NSFilePromiseProviderDelegate, NSDraggingSource>
@property(nonatomic) void *sender;
@property(nonatomic) uint64_t token;
@property(nonatomic, copy) NSArray<NSString *> *names;
@end

@implementation DLFileSource
- (void)dealloc { if (_sender) dl_release_sender(_sender); }
- (NSDragOperation)draggingSession:(NSDraggingSession *)session
   sourceOperationMaskForDraggingContext:(NSDraggingContext)context {
    return context == NSDraggingContextOutsideApplication ? NSDragOperationCopy : NSDragOperationNone;
}
- (NSOperationQueue *)operationQueueForFilePromiseProvider:(NSFilePromiseProvider *)provider {
    static NSOperationQueue *queue;
    static dispatch_once_t once;
    dispatch_once(&once, ^{
        queue = [NSOperationQueue new];
        queue.maxConcurrentOperationCount = 1;
    });
    return queue;
}
- (NSString *)filePromiseProvider:(NSFilePromiseProvider *)provider fileNameForType:(NSString *)type {
    NSString *name = self.names[[provider.userInfo[1] unsignedIntegerValue]];
    return [name hasSuffix:@"/"] ? [name substringToIndex:name.length - 1] : name;
}
- (void)filePromiseProvider:(NSFilePromiseProvider *)provider writePromiseToURL:(NSURL *)url
          completionHandler:(void (^)(NSError *))complete {
    NSUInteger i = [provider.userInfo[1] unsignedIntegerValue];
    BOOL ok = url.isFileURL && dl_fetch_promise(self.sender, self.token, (uint16_t)i,
                                                self.names[i].UTF8String, url.fileSystemRepresentation);
    complete(ok ? nil : [NSError errorWithDomain:@"DeskLink" code:1
        userInfo:@{NSLocalizedDescriptionKey:@"文件接收失败，请确认连接、权限及目标文件名。"}]);
}
@end

void dl_start_drag(NSView *view, NSEvent *event, void *sender, uint64_t token, NSArray<NSString *> *names) {
    DLFileSource *source = [DLFileSource new];
    source.sender = sender;
    source.names = names;
    source.token = token;
    NSPoint pt = [view convertPoint:event.locationInWindow fromView:nil];
    NSMutableArray *items = [NSMutableArray array];
    for (NSUInteger i = 0; i < names.count; ++i) {
        UTType *type = [names[i] hasSuffix:@"/"] ? UTTypeFolder : ([UTType typeWithFilenameExtension:names[i].pathExtension] ?: UTTypeData);
        NSFilePromiseProvider *provider = [[NSFilePromiseProvider alloc] initWithFileType:type.identifier delegate:source];
        // delegate 是弱引用。将其绑定到承诺对象，允许 Finder 在拖放结束后请求数据。
        provider.userInfo = @[source, @(i)];
        NSDraggingItem *item = [[NSDraggingItem alloc] initWithPasteboardWriter:provider];
        NSImage *icon = [[NSWorkspace sharedWorkspace] iconForContentType:type];
        [item setDraggingFrame:NSMakeRect(pt.x-16,pt.y-16,32,32) contents:icon];
        [items addObject:item];
    }
    [view beginDraggingSessionWithItems:items event:event source:source];
}

static NSDragOperation entered(NSView *view, SEL cmd, id<NSDraggingInfo> info) {
    if (!(info.draggingSourceOperationMask & NSDragOperationCopy) ||
        [info.draggingSource isKindOfClass:DLFileSource.class] || NSApp.modalWindow) return NSDragOperationNone;
    return [info.draggingPasteboard availableTypeFromArray:@[NSPasteboardTypeFileURL]] ?
        NSDragOperationCopy : NSDragOperationNone;
}
static BOOL perform(NSView *view, SEL cmd, id<NSDraggingInfo> info) {
    if (!entered(view,cmd,info)) return NO;
    NSArray *urls = [info.draggingPasteboard readObjectsForClasses:@[NSURL.class]
              options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
    if (!urls.count || urls.count > 256) return NO;
    NSPoint point = [view convertPoint:info.draggingLocation fromView:nil];
    return dl_receive_drop((__bridge void *)view, (__bridge void *)urls, point.x, point.y);
}
static NSRect DLAXFrame(NSView *view, SEL cmd);
void dl_register_drop(Class view) {
    class_addMethod(view,@selector(accessibilityFrame),(IMP)DLAXFrame,"{CGRect={CGPoint=dd}{CGSize=dd}}@:");
    class_addMethod(view,@selector(draggingEntered:),(IMP)entered,"Q@:@");
    class_addMethod(view,@selector(draggingUpdated:),(IMP)entered,"Q@:@");
    class_addMethod(view,@selector(performDragOperation:),(IMP)perform,"B@:@");
}
void dl_enable_drop(NSView *view) {
    [view registerForDraggedTypes:@[NSPasteboardTypeFileURL]];
}

// 使用独立图层，覆盖全屏视频但不参与鼠标命中测试。
void dl_file_notice(NSView *view, NSString *message) {
    static char key;
    CALayer *old = objc_getAssociatedObject(view, &key);
    [old removeFromSuperlayer];
    NSSize size = view.bounds.size;
    if (!view.layer || size.width < 80 || size.height < 50) return;
    NSDictionary *attrs = @{NSFontAttributeName: [NSFont systemFontOfSize:14 weight:NSFontWeightMedium],
                            NSForegroundColorAttributeName: NSColor.whiteColor};
    CGFloat width = MIN(620, size.width - 52);
    NSRect text = [message boundingRectWithSize:NSMakeSize(width, 100)
        options:NSStringDrawingUsesLineFragmentOrigin attributes:attrs];
    CGFloat w = MIN(width, ceil(text.size.width) + 4), h = ceil(text.size.height) + 4;
    CALayer *panel = [CALayer layer];
    panel.frame = CGRectMake(floor((size.width-w-28)/2), 24, w+28, h+16);
    panel.cornerRadius = 10;
    panel.backgroundColor = [NSColor colorWithWhite:0.08 alpha:0.94].CGColor;
    panel.zPosition = 100;
    panel.autoresizingMask = kCALayerMinXMargin | kCALayerMaxXMargin;
    CATextLayer *label = [CATextLayer layer];
    label.frame = CGRectMake(14, 7, w, h);
    label.contentsScale = view.window.backingScaleFactor ?: 2;
    label.wrapped = YES;
    label.alignmentMode = kCAAlignmentCenter;
    label.string = [[NSAttributedString alloc] initWithString:message attributes:attrs];
    [panel addSublayer:label];
    [view.layer addSublayer:panel];
    objc_setAssociatedObject(view, &key, panel, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    __weak NSView *weakView = view;
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 6*NSEC_PER_SEC), dispatch_get_main_queue(), ^{
        NSView *v = weakView;
        if (v && objc_getAssociatedObject(v, &key) == panel) {
            [panel removeFromSuperlayer];
            objc_setAssociatedObject(v, &key, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        }
    });
}

// Host side. The drag pasteboard is separate from the general clipboard.
#import <ApplicationServices/ApplicationServices.h>
static id DLAttribute(AXUIElementRef element, CFStringRef key) {
    CFTypeRef value = NULL;
    if (AXUIElementCopyAttributeValue(element, key, &value) != kAXErrorSuccess) return nil;
    return CFBridgingRelease(value);
}
static BOOL DLLocalURL(NSURL *url) {
    return url.isFileURL && (!url.host.length || [url.host isEqualToString:@"localhost"]);
}
char *dl_finder_directory(uint16_t x, uint16_t y) {
    @autoreleasepool {
        CGRect bounds = CGDisplayBounds(CGMainDisplayID());
        AXUIElementRef system = AXUIElementCreateSystemWide(), hit = NULL;
        AXError result = AXUIElementCopyElementAtPosition(system,
            bounds.origin.x + x * (bounds.size.width - 1) / 65535.,
            bounds.origin.y + y * (bounds.size.height - 1) / 65535., &hit);
        CFRelease(system);
        if (result != kAXErrorSuccess || !hit) return NULL;
        pid_t pid = 0;
        AXUIElementGetPid(hit, &pid);
        NSString *bundle = [NSRunningApplication runningApplicationWithProcessIdentifier:pid].bundleIdentifier;
        if (![bundle isEqualToString:@"com.apple.finder"]) { CFRelease(hit); return NULL; }
        id window = DLAttribute(hit, kAXWindowAttribute);
        NSString *role = DLAttribute(hit, kAXRoleAttribute);
        if (!window && [role isEqualToString:@"AXWindow"]) window = (__bridge id)hit;
        id doc = window ? DLAttribute((__bridge AXUIElementRef)window, kAXDocumentAttribute) : nil;
        CFRelease(hit);
        NSURL *url = nil;
        if ([doc isKindOfClass:NSString.class]) url = [NSURL URLWithString:doc];
        else if ([doc isKindOfClass:NSURL.class]) url = doc;
        if (!window && ([role isEqualToString:@"AXScrollArea"] || [role isEqualToString:@"AXGroup"] ||
                         [role isEqualToString:@"AXList"])) {
            url = [NSFileManager.defaultManager URLsForDirectory:NSDesktopDirectory inDomains:NSUserDomainMask].firstObject;
        }
        return DLLocalURL(url) && url.fileSystemRepresentation ? strdup(url.fileSystemRepresentation) : NULL;
    }
}
int64_t dl_drag_generation(void) {
    @autoreleasepool { return [NSPasteboard pasteboardWithName:NSPasteboardNameDrag].changeCount; }
}
char *dl_drag_items(int64_t before) {
    @autoreleasepool {
        NSPasteboard *board = [NSPasteboard pasteboardWithName:NSPasteboardNameDrag];
        NSInteger current = board.changeCount;
        if (current == before || ![NSWorkspace.sharedWorkspace.frontmostApplication.bundleIdentifier
                                  isEqualToString:@"com.apple.finder"]) return NULL;
        NSArray<NSURL *> *urls = [board readObjectsForClasses:@[NSURL.class]
            options:@{NSPasteboardURLReadingFileURLsOnlyKey:@YES}];
        if (!urls.count || urls.count > 256 || board.changeCount != current) return NULL;
        NSMutableArray *paths = [NSMutableArray array];
        for (NSURL *url in urls) {
            if (!DLLocalURL(url) || !url.path.isAbsolutePath) return NULL;
            [paths addObject:url.path];
        }
        NSData *bytes = [NSJSONSerialization dataWithJSONObject:paths options:0 error:nil];
        NSString *json = [[NSString alloc] initWithData:bytes encoding:NSUTF8StringEncoding];
        return json ? strdup(json.UTF8String) : NULL;
    }
}

#import <CoreImage/CoreImage.h>
#import <CoreMedia/CoreMedia.h>
// NSAccessibility uses screen points with a bottom-left origin. Recompute the
// screen conversion when a window moves, including between Retina displays.
static NSRect DLAXFrame(NSView *view, SEL cmd) {
    NSSize size = view.bounds.size;
    NSSize video = [objc_getAssociatedObject(view, @selector(accessibilityFrame)) sizeValue];
    NSRect rect = view.bounds;
    if (video.width > 0 && video.height > 0) {
        CGFloat scale = MIN(size.width/video.width, size.height/video.height);
        rect = NSMakeRect((size.width-video.width*scale)/2, (size.height-video.height*scale)/2,
                          video.width*scale, video.height*scale);
    }
    return [view.window convertRectToScreen:[view convertRect:rect toView:nil]];
}
void dl_accessible(NSView *view, NSString *host, double w, double h, bool ready) {
    NSSize size = ready ? NSMakeSize(w,h) : NSZeroSize;
    NSValue *prev = objc_getAssociatedObject(view, @selector(accessibilityFrame));
    NSString *label = [@"Remote desktop · " stringByAppendingString:host];
    if (prev && NSEqualSizes(size,prev.sizeValue) && [view.accessibilityLabel isEqualToString:label]) return;
    objc_setAssociatedObject(view,@selector(accessibilityFrame),[NSValue valueWithSize:size],OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.accessibilityElement = YES;
    view.accessibilityIdentifier = @"desklink_remote_desktop";
    view.accessibilityRole = NSAccessibilityGroupRole;
    view.accessibilityLabel = label;
    view.accessibilityHelp = ready ? [NSString stringWithFormat:@"Remote desktop %.0f×%.0f. Click inside the video to control it.",w,h] : @"Waiting for remote video";
    view.accessibilityEnabled = ready;
}
bool dl_frame_rgba(CMSampleBufferRef sample, size_t w, size_t h, void *out) {
    CVImageBufferRef buffer = CMSampleBufferGetImageBuffer(sample);
    if (!buffer || CVPixelBufferGetWidth(buffer)!=w || CVPixelBufferGetHeight(buffer)!=h) return false;
    static CIContext *context;
    static dispatch_once_t once;
    dispatch_once(&once, ^{context = [CIContext contextWithOptions:@{kCIContextCacheIntermediates:@NO}];});
    if (!context) return false;
    CGColorSpaceRef rgb = CGColorSpaceCreateWithName(kCGColorSpaceSRGB);
    CIImage *img = [CIImage imageWithCVPixelBuffer:buffer];
    [context render:img toBitmap:out rowBytes:w*4 bounds:img.extent format:kCIFormatRGBA8 colorSpace:rgb];
    CGColorSpaceRelease(rgb);
    return true;
}

// Opt-in, local recognition. These are read-only lines of text, never
// synthesized AX buttons. Vision and AppKit both use bottom-left coordinates.
#import <Vision/Vision.h>
@interface DLLine : NSAccessibilityElement
@property(nonatomic, weak) NSView *video;
@property(nonatomic) CGRect box;
@end
@implementation DLLine
- (NSRect)accessibilityFrame {
    NSView *view = self.video;
    if (!view) return NSZeroRect;
    NSRect f = view.accessibilityFrame;
    return NSMakeRect(f.origin.x + _box.origin.x*f.size.width,
                      f.origin.y + _box.origin.y*f.size.height,
                      _box.size.width*f.size.width, _box.size.height*f.size.height);
}
@end

static char DLRecognition, DLWeakLines, DLBusy;
void dl_clear_text(NSView *view) {
    objc_setAssociatedObject(view,&DLRecognition,nil,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    objc_setAssociatedObject(view,&DLWeakLines,nil,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    view.accessibilityChildren = @[];
    NSAccessibilityPostNotification(view, NSAccessibilityLayoutChangedNotification);
}
void dl_read_text(NSView *view, CMSampleBufferRef frame) {
    CVPixelBufferRef pixel = CMSampleBufferGetImageBuffer(frame);
    if (!pixel || objc_getAssociatedObject(view,&DLBusy)) return;
    objc_setAssociatedObject(view,&DLBusy,@YES,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    NSObject *request = [NSObject new];
    objc_setAssociatedObject(view,&DLRecognition,request,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    __weak NSView *weak = view;
    CVPixelBufferRetain(pixel);
    CFTimeInterval start = CACurrentMediaTime();
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_UTILITY,0), ^{
        @autoreleasepool {
            VNRecognizeTextRequest *ocr = [VNRecognizeTextRequest new];
            ocr.recognitionLanguages = @[@"zh-Hans", @"en-US"];
            ocr.usesLanguageCorrection = NO;
            ocr.recognitionLevel = VNRequestTextRecognitionLevelAccurate;
            VNImageRequestHandler *handler = [[VNImageRequestHandler alloc] initWithCVPixelBuffer:pixel options:@{}];
            BOOL ok = [handler performRequests:@[ocr] error:nil];
            CVPixelBufferRelease(pixel);
            NSArray *lines = ok ? ocr.results : @[];
            dispatch_async(dispatch_get_main_queue(), ^{
                NSView *v = weak;
                if (!v) return;
                objc_setAssociatedObject(v,&DLBusy,nil,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
                if (objc_getAssociatedObject(v,&DLRecognition) != request) return;
                objc_setAssociatedObject(v,&DLRecognition,nil,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
                if (!v.window.keyWindow || CACurrentMediaTime()-start > 2.0) { dl_clear_text(v); return; }
                NSMutableArray *items = [NSMutableArray array];
                NSDictionary *previous = objc_getAssociatedObject(v,&DLWeakLines);
                NSMutableDictionary *candidates = [NSMutableDictionary dictionary];
                for (VNRecognizedTextObservation *o in lines) {
                    VNRecognizedText *t = [o topCandidates:1].firstObject;
                    if (t.confidence < .5 || !t.string.length) continue;
                    // Medium confidence requires two matching observations at
                    // the same location. Do not promote inferred button roles.
                    if (t.confidence < .65) {
                        NSString *key = [NSString stringWithFormat:@"%.0f %.0f %@",
                            o.boundingBox.origin.x*200, o.boundingBox.origin.y*200, t.string];
                        candidates[key] = @YES;
                        if (!previous[key]) continue;
                    }
                    DLLine *line = [DLLine new];
                    line.video = v;
                    line.box = o.boundingBox;
                    line.accessibilityParent = v;
                    line.accessibilityRole = NSAccessibilityStaticTextRole;
                    line.accessibilityValue = t.string;
                    [items addObject:line];
                    if (items.count == 160) break;
                }
                objc_setAssociatedObject(v,&DLWeakLines,candidates,OBJC_ASSOCIATION_RETAIN_NONATOMIC);
                v.accessibilityChildren = items;
                NSAccessibilityPostNotification(v, NSAccessibilityLayoutChangedNotification);
            });
        }
    });
}

// 只在显式开启场景诊断后采样本应用显示层。先校验 48 个亮度样本，
// 仅在 4K 拖动夹具内额外识别白色窗口的轮廓，不记录坐标或画面。
// 回调时刻与显示周期分开记录，GPU 完成时间只用于诊断观察器开销。
#import <AVFoundation/AVFoundation.h>
#import <Metal/Metal.h>
#import <CoreVideo/CoreVideo.h>
#import <mach/mach_time.h>
#import <stdatomic.h>

API_AVAILABLE(macos(14.4))
@interface DLSceneProbe : NSObject {
    CVDisplayLinkRef _link;
    CVMetalTextureCacheRef _cache;
    id<MTLDevice> _device;
    id<MTLCommandQueue> _queue;
    id<MTLComputePipelineState> _kernel;
    id<MTLBuffer> _buffers[4];
    atomic_bool _busy[4];
    AVSampleBufferVideoRenderer *_renderer;
    uint64_t _ticks, _missed, _empty, _errors, _invalid, _callbackMissed;
    int64_t _videoTime;
    uint32_t _last;
    uint64_t _shape, _unrecognized;
    mach_timebase_info_data_t _timebase;
}
- (BOOL)start:(AVSampleBufferVideoRenderer *)renderer;
- (void)sample:(const CVTimeStamp *)stamp;
- (void)stop;
@end

API_AVAILABLE(macos(14.4))
static CVReturn DLSceneTick(CVDisplayLinkRef link, const CVTimeStamp *now,
                           const CVTimeStamp *output, CVOptionFlags in,
                           CVOptionFlags *out, void *ctx) {
    @autoreleasepool { [(__bridge DLSceneProbe *)ctx sample:output]; }
    return kCVReturnSuccess;
}

@implementation DLSceneProbe
- (BOOL)start:(AVSampleBufferVideoRenderer *)renderer {
    if (![renderer respondsToSelector:@selector(copyDisplayedPixelBuffer)]) return NO;
    _renderer = renderer;
    _device = MTLCreateSystemDefaultDevice();
    _queue = [_device newCommandQueue];
    NSError *error = nil;
    NSString *shader = @"#include <metal_stdlib>\nusing namespace metal;\n"
        "kernel void scene_bar(texture2d<float,access::read> p [[texture(0)]],"
        "device uint *o [[buffer(0)]], uint row [[thread_index_in_threadgroup]]) {"
        "threadgroup uint drag;"
        "if(row==0){uint lo=0,hi=0;"
        " for(uint i=0;i<48;i++){if(p.read(uint2(i*16+8,16)).r>0.5)"
        " {if(i<32)lo|=1u<<i;else hi|=1u<<(i-32);}}o[0]=lo;o[1]=hi;"
        " uint id=(lo>>16)|((hi&255)<<16);"
        " drag=p.get_width()==3840 && p.get_height()==2160 && (id>>20)==2 &&"
        " (lo&65535)==0xd35a && (hi>>8)==((id^(id>>8)^(id>>16)^0xa5)&255);}"
        "threadgroup_barrier(mem_flags::mem_threadgroup);"
        "if(!drag || !row)return;"
        // 与 Windows scene_window 采用相同的行距、亮度阈值与边缘细化规则。
        "uint j=105+(row-1)*23,run=0,best=0,x=0;"
        "for(uint i=64;i<3776;i+=16){run=p.read(uint2(i,j)).r>228.5f/255.f?run+16:0;"
        "if(run>best){best=run;x=i+16-run;}}"
        "uint idx=row*4; o[idx]=0; if(best<420)return;"
        "uint r=x+best-16,t=j,b=j;while(x>0&&p.read(uint2(x-1,j)).r>228.5f/255.f)x--;"
        "while(r<3840&&p.read(uint2(r,j)).r>228.5f/255.f)r++;"
        "while(t>0&&p.read(uint2(x+20,t-1)).r>228.5f/255.f)t--;"
        "while(b+1<2160&&p.read(uint2(x+20,b+1)).r>228.5f/255.f)b++;"
        "o[idx]=best;o[idx+1]=x*4096+r;o[idx+2]=t*2161+b;}";
    id<MTLLibrary> lib = [_device newLibraryWithSource:shader options:nil error:&error];
    _kernel = [_device newComputePipelineStateWithFunction:[lib newFunctionWithName:@"scene_bar"] error:&error];
    if (!_queue || !_kernel || mach_timebase_info(&_timebase) != KERN_SUCCESS ||
        CVMetalTextureCacheCreate(NULL, NULL, _device, NULL, &_cache) != kCVReturnSuccess) {
        fprintf(stderr,"scene_probe unavailable=metal\n");
        return NO;
    }
    for (unsigned i=0;i<4;i++) {
        atomic_init(&_busy[i],false);
        _buffers[i]=[_device newBufferWithLength:88*16 options:MTLResourceStorageModeShared];
        if (!_buffers[i]) return NO;
    }
    if (CVDisplayLinkCreateWithActiveCGDisplays(&_link) != kCVReturnSuccess ||
        CVDisplayLinkSetCurrentCGDisplay(_link,CGMainDisplayID()) != kCVReturnSuccess ||
        CVDisplayLinkSetOutputCallback(_link,DLSceneTick,(__bridge void *)self) != kCVReturnSuccess ||
        CVDisplayLinkStart(_link) != kCVReturnSuccess) return NO;
    fprintf(stderr,"scene_probe source=displayed_pixel_buffer samples=48 drag_rows=87 slots=4 display=%u\n",CGMainDisplayID());
    return YES;
}
- (void)sample:(const CVTimeStamp *)stamp {
    uint64_t ticks=mach_absolute_time();
    uint64_t us=(uint64_t)((__uint128_t)ticks*_timebase.numer/_timebase.denom/1000);
    uint64_t refresh=(stamp->flags & kCVTimeStampHostTimeValid)
        ? (uint64_t)((__uint128_t)stamp->hostTime*_timebase.numer/_timebase.denom/1000) : 0;
    struct timespec wall;clock_gettime(CLOCK_REALTIME,&wall);
    uint64_t wallms=(uint64_t)wall.tv_sec*1000+wall.tv_nsec/1000000;
    @synchronized(self) {
        if (_videoTime && stamp->videoRefreshPeriod>0 && stamp->videoTime-_videoTime>=stamp->videoRefreshPeriod)
            _callbackMissed+=(stamp->videoTime-_videoTime)/stamp->videoRefreshPeriod-1;
        _videoTime=stamp->videoTime;
        if (++_ticks%300==0) fprintf(stderr,"scene_probe ticks=%llu missed=%llu empty=%llu errors=%llu invalid=%llu callback_missed=%llu\n",
            _ticks,_missed,_empty,_errors,_invalid,_callbackMissed);
    }
    unsigned slot=4;
    for (unsigned i=0;i<4;i++) {
        bool free=false;
        if (atomic_compare_exchange_strong_explicit(&_busy[i],&free,true,memory_order_acquire,memory_order_relaxed)) {slot=i;break;}
    }
    if (slot==4) {@synchronized(self){_missed++;}return;}
    CVPixelBufferRef image=NULL;
    if (@available(macOS 14.4,*)) image=[_renderer copyDisplayedPixelBuffer];
    if (!image) {
        @synchronized(self){_empty++;}
        atomic_store_explicit(&_busy[slot],false,memory_order_release);return;
    }
    OSType format=CVPixelBufferGetPixelFormatType(image);
    BOOL bgra=format==kCVPixelFormatType_32BGRA;
    BOOL yuv=format==kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange ||
        format==kCVPixelFormatType_420YpCbCr8BiPlanarFullRange || format==0x26387630 || format==0x26386630;
    size_t w=CVPixelBufferGetWidth(image),h=CVPixelBufferGetHeight(image);
    CVMetalTextureRef surface=NULL;
    CVReturn status=(!bgra && !yuv) || w<768 || h<32 ? kCVReturnInvalidPixelFormat :
        CVMetalTextureCacheCreateTextureFromImage(NULL,_cache,image,NULL,
            bgra?MTLPixelFormatBGRA8Unorm:MTLPixelFormatR8Unorm,w,h,0,&surface);
    id<MTLTexture> texture=surface?CVMetalTextureGetTexture(surface):nil;
    if (status!=kCVReturnSuccess || !texture) {
        @synchronized(self){if (++_errors==1)fprintf(stderr,"scene_probe format=%08x status=%d width=%zu height=%zu\n",format,status,w,h);}
        if(surface)CFRelease(surface);CFRelease(image);
        atomic_store_explicit(&_busy[slot],false,memory_order_release);return;
    }
    id<MTLCommandBuffer> command=[_queue commandBuffer];
    id<MTLComputeCommandEncoder> encoder=[command computeCommandEncoder];
    if(!command || !encoder){
        @synchronized(self){_errors++;}CFRelease(surface);CFRelease(image);
        atomic_store_explicit(&_busy[slot],false,memory_order_release);return;
    }
    [encoder setComputePipelineState:_kernel];
    [encoder setTexture:texture atIndex:0];
    [encoder setBuffer:_buffers[slot] offset:0 atIndex:0];
    [encoder dispatchThreadgroups:MTLSizeMake(1,1,1) threadsPerThreadgroup:MTLSizeMake(88,1,1)];
    [encoder endEncoding];
    // 保留 IOSurface 至 GPU 完成；四槽全忙时丢诊断样本，绝不阻塞呈现。
    [command addCompletedHandler:^(id<MTLCommandBuffer> done){
        @synchronized(self) {
            if(done.status==MTLCommandBufferStatusCompleted){
                const uint32_t *p=self->_buffers[slot].contents;
                uint64_t bits=p[0]|((uint64_t)p[1]<<32);
                uint32_t id=(bits>>16)&0xffffff;
                unsigned check=(id^(id>>8)^(id>>16)^0xa5)&255;
                if((bits&0xffff)==0xd35a && (bits>>40)==check && (id>>20)>=1 && (id>>20)<=4){
                    if(id!=self->_last){
                        self->_last=id;
                        uint64_t cost=(uint64_t)((__uint128_t)(mach_absolute_time()-ticks)*self->_timebase.numer/self->_timebase.denom/1000);
                        fprintf(stderr,"scene_display id=%u us=%llu wall_ms=%llu probe_us=%llu width=%zu height=%zu refresh_us=%llu\n",id,us,wallms,cost,w,h,refresh);
                    } else {
                        // 保留观察区间末端，避免熄屏或冻结时分析器把尾部静止时间裁掉。
                        fprintf(stderr,"scene_hold id=%u us=%llu wall_ms=%llu refresh_us=%llu\n",id,us,wallms,refresh);
                    }
                    // 独立标记层可能和真实窗口分两次合成，编号没有变化时也要检查位移。
                    if ((id>>20)==2 && w==3840 && h==2160) {
                        unsigned best=0;
                        uint64_t shape=0;
                        for (unsigned row=1;row<=87;row++) {
                            const uint32_t *v=p+4*row;
                            if (v[0]>best) {
                                best=v[0];
                                shape=((uint64_t)v[1]<<24)|v[2];
                            }
                        }
                        if (!shape) self->_unrecognized++;
                        else if (shape!=self->_shape) {
                            self->_shape=shape;
                            fprintf(stderr,"scene_motion us=%llu wall_ms=%llu refresh_us=%llu\n",us,wallms,refresh);
                        } else {
                            fprintf(stderr,"scene_motion_hold us=%llu wall_ms=%llu refresh_us=%llu\n",us,wallms,refresh);
                        }
                    } else {
                        self->_shape=0;
                    }
                }else self->_invalid++;
            }else self->_errors++;
        }
        CFRelease(surface);CFRelease(image);
        atomic_store_explicit(&self->_busy[slot],false,memory_order_release);
    }];
    [command commit];
}
- (void)stop {
    if(_link){CVDisplayLinkStop(_link);CVDisplayLinkRelease(_link);_link=NULL;}
    @synchronized(self){fprintf(stderr,"scene_probe stopped ticks=%llu missed=%llu empty=%llu errors=%llu invalid=%llu callback_missed=%llu missing_shape=%llu\n",_ticks,_missed,_empty,_errors,_invalid,_callbackMissed,_unrecognized);}
}
- (void)dealloc {if(_cache)CFRelease(_cache);}
@end

void *dl_scene_start(void *renderer) {
    if (@available(macOS 14.4,*)) {
        DLSceneProbe *probe=[DLSceneProbe new];
        if([probe start:(__bridge AVSampleBufferVideoRenderer *)renderer])return (__bridge_retained void *)probe;
        [probe stop];
    }
    fprintf(stderr,"scene_probe unavailable=renderer\n");return NULL;
}
void dl_scene_stop(void *value) {
    if (@available(macOS 14.4,*)) {
        DLSceneProbe *probe=(__bridge_transfer DLSceneProbe *)value;
        [probe stop];
    }
}
