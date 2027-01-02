// SPDX-License-Identifier: GPL-3.0-or-later
// 在 Mac 主屏实际显示，交给已授权的 DeskLink 主机采集。仅读取生成的测试片。
// 记录绘制时间和显示回调，有些系统返回的 presentedTime 为零。
// 有效显示帧完全由 Windows 对自己窗口内编号的采样确定。
#import <Cocoa/Cocoa.h>
#import <AVFoundation/AVFoundation.h>
#import <CoreVideo/CoreVideo.h>
#import <QuartzCore/QuartzCore.h>
#import <Metal/Metal.h>
#import <stdatomic.h>
#import "live-panel.h"

enum { W = 3840, H = 2160, Queue = 5 };

// 只记自身窗口是否可见及标记位置是否有其他窗口经过，不记录名称、画面或输入。
// 遮挡检查独立于显示回调，避免 WindowServer 的查询延迟直接影响本轮计时。
static void watchPanel(NSPanel *panel, CGFloat scale) {
    CGWindowID number = (CGWindowID)panel.windowNumber;
    CGRect band = CGRectMake((W-768)/2/scale, (H/2-1)/scale, 768/scale, 2/scale);
    dispatch_queue_t queue = dispatch_queue_create("desklink.test.visibility", DISPATCH_QUEUE_SERIAL);
    __block int previous = -1;
    __block unsigned hidden = 0;
    [NSTimer scheduledTimerWithTimeInterval:1 repeats:YES block:^(NSTimer *timer) {
        BOOL visible = panel.isVisible && panel.isOnActiveSpace &&
                       (panel.occlusionState & NSWindowOcclusionStateVisible);
        unsigned frame = atomic_load_explicit(&dlProgress, memory_order_relaxed);
        if (!visible && ++hidden >= 3) {
            fprintf(stderr, "scene_cancel reason=hidden at=%u\n", frame);
            exit(11);
        }
        if (visible) hidden = 0;
        dispatch_async(queue, ^{
            NSArray *list = CFBridgingRelease(CGWindowListCopyWindowInfo(
                kCGWindowListOptionOnScreenAboveWindow, number));
            BOOL overlap = NO;
            for (NSDictionary *entry in list) {
                CGRect bounds;
                NSDictionary *frameInfo = entry[(__bridge id)kCGWindowBounds];
                if (frameInfo && [entry[(__bridge id)kCGWindowAlpha] doubleValue] > .01 &&
                    CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)frameInfo, &bounds) &&
                    CGRectIntersectsRect(band, bounds)) {
                    overlap = YES;
                    break;
                }
            }
            int state = visible | (overlap << 1) | ((list != nil) << 2);
            if (state != previous) {
                fprintf(stderr, "panel at=%u visible=%d overlap=%d checked=%d\n",
                        frame, visible, overlap, list != nil);
                previous = state;
            }
        });
    }];
}

static const char *kernelSource =
"#include <metal_stdlib>\n"
"using namespace metal;\n"
"float3 page(int x,int y){\n"
"  y=y&4095; int row=y/36,col=x/960,v=y%36,u=x%960;\n"
"  float3 pixel=float3(.94,.95,.98);\n"
"  if(u<24)pixel=float3(.79,.81,.85);\n"
"  else if(row%8<3 && u>54 && u<926){float k=((x/8+y/8)*3+row*41)%155/255.;pixel=float3(.17+k,.34+k,.29+k);}\n"
"  else if(v>=6 && v<=24 && u>=56 && u<906-(row*83+col*7)%232){\n"
"    int ink=(row*893+col*537+u/8*2017)>>3;if(ink%7 && u%8)pixel=float3(.12+(ink%53)/255.);}\n"
"  return pixel;\n"
"}\n"
"kernel void picture(texture2d<float,access::write> out [[texture(0)]],\n"
" texture2d<float,access::read> luma [[texture(1)]],texture2d<float,access::read> uv [[texture(2)]],\n"
" constant uint2 &frame [[buffer(0)]],uint2 p [[thread_position_in_grid]]){\n"
" int x=p.x,y=p.y;uint n=frame.y;float3 color;\n"
" if(frame.x==3){\n"
"   float a=(luma.read(p).r-16./255.)*1.164;float2 c=uv.read(p/2).rg-128./255.;\n"
"   color=float3(a+1.596*c.y,a-.392*c.x-.813*c.y,a+2.017*c.x);\n"
" }else if(frame.x==2){\n"
"   int2 d=int2(p)-int2(660+610*sin(n*.071f),400+310*sin(n*.053f));\n"
"   int width=2370+int(180*sin(n*.125f)); color=page(x,y);\n"
"   if(d.x>=0&&d.x<width&&d.y>=0&&d.y<1340)color=(d.y<72||d.y>=1330||d.x<8||d.x>=width-8)?float3(.15,.22,.32):page(d.x,d.y+1456);\n"
" }else{color=page(x,y+int(n*87));}\n"
" if(y>=1064 && y<1096 && x>=1536 && x<2304){\n"
"   uint i=(x-1536)/16,id=(frame.x<<20)|n,ck=(id^(id>>8)^(id>>16)^165)&255;\n"
"   uint bit=i<16?((0xd35au>>i)&1u):i<40?((id>>(i-16))&1u):((ck>>(i-40))&1u);\n"
"   color=frame.x==3?float3(luma.read(uint2(x-1536,y-1064)).r):float3(float(bit));\n"
" }\n"
" out.write(float4(color,1),p);\n"
"}\n";

@interface DLScene : NSObject {
    CAMetalLayer *layer;
    id<MTLCommandQueue> commands;
    id<MTLComputePipelineState> pipeline;
    CVMetalTextureCacheRef cache;
    NSPanel *panel;
    CADisplayLink *link;
    AVAssetReader *reader;
    AVAssetReaderTrackOutput *track;
    dispatch_semaphore_t slots, ready;
    CMSampleBufferRef decoded[Queue];
    int total, scene, frame, last;
    BOOL ending;
    CFTimeInterval began, started;
}
- (BOOL)start:(int)count from:(int)first until:(int)end;
@end

@implementation DLScene
- (BOOL)prepareMovie {
    NSURL *url=[NSURL fileURLWithPath:[NSFileManager.defaultManager.currentDirectoryPath stringByAppendingPathComponent:@"demo.mp4"]];
    AVURLAsset *asset=[AVURLAsset URLAssetWithURL:url options:nil];
    AVAssetTrack *video=[[asset tracksWithMediaType:AVMediaTypeVideo] firstObject];
    if (!video || video.naturalSize.width!=W || video.naturalSize.height!=H ||
         fabs(video.nominalFrameRate-60)>.01) return NO;
    reader=[[AVAssetReader alloc] initWithAsset:asset error:nil];
    track=[[AVAssetReaderTrackOutput alloc] initWithTrack:video outputSettings:@{
        (id)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
        (id)kCVPixelBufferMetalCompatibilityKey:@YES}];
    track.alwaysCopiesSampleData=NO;
    [reader addOutput:track];
    if(![reader startReading])return NO;
    slots=dispatch_semaphore_create(Queue);ready=dispatch_semaphore_create(0);
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
        for(int i=0;i<self->total;i++) @autoreleasepool {
            dispatch_semaphore_wait(self->slots,DISPATCH_TIME_FOREVER);
            CMSampleBufferRef s=[self->track copyNextSampleBuffer];
            if(!s || CMTimeConvertScale(CMSampleBufferGetPresentationTimeStamp(s),60,kCMTimeRoundingMethod_Default).value!=i){
                fprintf(stderr,"video_source_error id=%d\n",i);exit(3);
            }
            self->decoded[i%Queue]=s;dispatch_semaphore_signal(self->ready);
        }
    });
    return YES;
}
- (BOOL)start:(int)count from:(int)first until:(int)end {
    total=count;scene=first;last=end;
    NSScreen *s=NSScreen.screens.firstObject;
    if(!s || NSWidth(s.frame)*s.backingScaleFactor!=W || NSHeight(s.frame)*s.backingScaleFactor!=H)return NO;
    id<MTLDevice> device=MTLCreateSystemDefaultDevice();
    commands=[device newCommandQueue];
    NSError *err=nil;
    id<MTLLibrary> lib=[device newLibraryWithSource:[NSString stringWithUTF8String:kernelSource] options:nil error:&err];
    if(lib)pipeline=[device newComputePipelineStateWithFunction:[lib newFunctionWithName:@"picture"] error:&err];
    if(!pipeline){fprintf(stderr,"shader: %s\n",err.localizedDescription.UTF8String);return NO;}
    if(CVMetalTextureCacheCreate(NULL,NULL,device,NULL,&cache)!=0)return NO;
    if(end==3 && ![self prepareMovie])return NO;
    dlGuardDisplay(s);
    panel=[[DLTestPanel alloc] initWithContentRect:s.frame styleMask:NSWindowStyleMaskBorderless|NSWindowStyleMaskNonactivatingPanel backing:NSBackingStoreBuffered defer:NO];
    panel.hidesOnDeactivate=NO;
    panel.level=NSNormalWindowLevel;
    panel.opaque=YES;panel.hasShadow=NO;
    layer=[CAMetalLayer layer];layer.device=device;layer.framebufferOnly=NO;
    layer.pixelFormat=MTLPixelFormatBGRA8Unorm;layer.displaySyncEnabled=YES;
    layer.contentsScale=s.backingScaleFactor;
    panel.contentView.layer=layer;panel.contentView.wantsLayer=YES;
    [panel orderFrontRegardless];
    watchPanel(panel,s.backingScaleFactor);
    layer.drawableSize=CGSizeMake(W,H);
    started=CACurrentMediaTime();began=started;
    fprintf(stderr,"ready width=%d height=%d scale=%.1f refresh=%ld count=%d scene=%d-%d\n",W,H,s.backingScaleFactor,(long)s.maximumFramesPerSecond,count,first,end);
    link=[s displayLinkWithTarget:self selector:@selector(tick:)];
    link.preferredFrameRateRange=CAFrameRateRangeMake(60,60,60);
    [link addToRunLoop:NSRunLoop.mainRunLoop forMode:NSRunLoopCommonModes];
    return YES;
}
- (void)tick:(CADisplayLink *)sender {
    if(ending)return;
    double now=CACurrentMediaTime();
    if(now-started<.3)return;
    if(frame==total){
        if(now-began<total/60.)return;
        if(scene==last){
            ending=YES;
            [link invalidate];
            dispatch_after(dispatch_time(DISPATCH_TIME_NOW,400*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
                [self->panel orderOut:nil];fprintf(stderr,"finished\n");exit(0);
            });
            return;
        }
        scene++;frame=0;
    }
    if(frame==0)began=now;
    id<CAMetalDrawable> target=[layer nextDrawable];
    if(!target)return;
    CVMetalTextureRef y=NULL,uv=NULL;
    if(scene==3){
        if(dispatch_semaphore_wait(ready,DISPATCH_TIME_NOW))return;
        CMSampleBufferRef sample=decoded[frame%Queue];
        CVPixelBufferRef img=CMSampleBufferGetImageBuffer(sample);
        if(CVMetalTextureCacheCreateTextureFromImage(NULL,cache,img,NULL,MTLPixelFormatR8Unorm,W,H,0,&y) ||
           CVMetalTextureCacheCreateTextureFromImage(NULL,cache,img,NULL,MTLPixelFormatRG8Unorm,W/2,H/2,1,&uv))exit(4);
        CFRelease(sample);dispatch_semaphore_signal(slots);
    }
    id<MTLCommandBuffer> b=[commands commandBuffer];
    id<MTLComputeCommandEncoder> enc=[b computeCommandEncoder];
    [enc setComputePipelineState:pipeline];
    [enc setTexture:target.texture atIndex:0];
    if(y){
        [enc setTexture:CVMetalTextureGetTexture(y) atIndex:1];
        [enc setTexture:CVMetalTextureGetTexture(uv) atIndex:2];
        [b addCompletedHandler:^(id<MTLCommandBuffer> _) {CFRelease(y);CFRelease(uv);}];
    }
    int n=frame++,kind=scene;
    uint32_t args[2]={kind,n};
    [enc setBytes:args length:sizeof(args) atIndex:0];
    [enc dispatchThreads:MTLSizeMake(W,H,1) threadsPerThreadgroup:MTLSizeMake(16,16,1)];
    [enc endEncoding];
    [target addPresentedHandler:^(id<MTLDrawable> drawable) {
        dlSceneProgress();
        fprintf(stdout,"source scene=%d id=%d start_us=%.0f shown_us=%.0f\n",kind,n,now*1e6,drawable.presentedTime*1e6);
    }];
    [b presentDrawable:target]; [b commit];
}
@end

int main(int argc,char **argv){
    @autoreleasepool {
        if(argc!=4)return 1;
        int seconds=atoi(argv[1]),first=atoi(argv[2]),end=atoi(argv[3]);
        if(seconds<1||seconds>900||first<1||end>3||first>end)return 1;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        DLScene *driver=[DLScene new];
        if(![driver start:seconds*60 from:first until:end])return 2;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(seconds*(end-first+1)+15)*NSEC_PER_SEC),dispatch_get_main_queue(),^{exit(5);});
        [NSApp run];
    }
    return 0;
}
