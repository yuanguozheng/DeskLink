// SPDX-License-Identifier: GPL-3.0-or-later
// 离线测试只将生成的 NV12 图像和给定的测试片送入主机的
// VideoToolbox 编码函数，不启动 SCStream，也不发送输入。
#import <AVFoundation/AVFoundation.h>
#import <mach/mach_time.h>
#import <pthread.h>
#include "capture.m"

enum { W = 3840, H = 2160, tile = 4096 };
static uint8_t sheet[tile][W];
static bool measureEncoder;

static void measured(void *ctx,void *source,OSStatus status,VTEncodeInfoFlags flags,CMSampleBufferRef sample){
    if(measureEncoder)
        fprintf(stderr,"encoded ticks=%llu flags=%u\n",mach_absolute_time(),(unsigned)flags);
    encoded(ctx,source,status,flags,sample);
}

static void sheet_init(void) {
    for (int y=0; y<tile; ++y) {
        int line = y/36, row = y%36;
        for (int x=0; x<W; ++x) {
            int col=x/960, u=x%960;
            int ink=(int)((line*893u + col*537u + u/8*2017u) >> 3);
            uint8_t pixel = u<24 ? 210 : 230;
            if (line%8 < 3 && u>54 && u<926)
                pixel=54+((x/8+y/8)*3+line*41)%155;
            else if (row>=6 && row<=24 && u>=56 && u<906-(line*83+col*7)%232 &&
                     (ink%7) && u%8 != 0)
                pixel=35+(ink%53);
            sheet[y][x]=pixel;
        }
    }
}

// 沿用 make-video.py 中带校验的 48 格标记。源画面变化时
// 才递增编号，视频计数器由调用方核实。
static void mark(uint8_t *p, size_t stride, unsigned id) {
    unsigned check=(id ^ (id>>8) ^ (id>>16) ^ 0xa5) & 255;
    uint64_t bits=0xd35aULL | ((uint64_t)id<<16) | ((uint64_t)check<<40);
    for (int y=0;y<32;y++)
        for (int i=0;i<48;i++)
            memset(p+y*stride+i*16, bits>>i&1 ? 235:16,16);
}

static void pattern(CVPixelBufferRef b, int scene, int n, bool light) {
    check(CVPixelBufferLockBaseAddress(b,0),"lock");
    size_t sy=CVPixelBufferGetBytesPerRowOfPlane(b,0), sc=CVPixelBufferGetBytesPerRowOfPlane(b,1);
    uint8_t *luma=CVPixelBufferGetBaseAddressOfPlane(b,0), *uv=CVPixelBufferGetBaseAddressOfPlane(b,1);
    if (light) {
        // 保留真实移动的小矩形和逐帧编号，测量降速后只有小更新时的备路。
        for (int y=0;y<H;y++) {
            uint8_t *p=luma+sy*y;
            memset(p,42+(y/60)%4*9,W);
            if (y>440 && y<515) memset(p+350+(n*5)%3000,219,110);
        }
        for (int y=0;y<H/2;y++) memset(uv+sc*y,128,W);
        mark(luma,sy,(scene<<20)|n);
        CVPixelBufferUnlockBaseAddress(b,0);
        return;
    }
    int top=400+310*sin(n*.053), left=660+610*sin(n*.071);
    int width=2370+180*sin(n*.125);
    for (int y=0;y<H;y++) {
        uint8_t *p=luma+sy*y;
        memcpy(p,sheet[(y+(scene!=2 ? n*87 : 0)) % tile],W);
        if (scene==2 && y>=top && y<top+1340) {
            int dy=y-top;
            if (dy<72 || dy>=1330) memset(p+left,48,width);
            else memcpy(p+left,sheet[dy+1456],width);
        }
    }
    for (int y=0;y<H/2;y++) {
        uint8_t *p=uv+sc*y;
        memset(p,128,W);
        if (y>=16 && scene==2 && 2*y>=top && 2*y<top+1340)
            memset(p+(left&~1),157,width&~1);
        if (y>=16 && scene!=2 && ((y*2+n*87)%tile)/36%8 < 3)
            memset(p,104,W);
    }
    mark(luma,sy,(scene<<20)|n);
    CVPixelBufferUnlockBaseAddress(b,0);
}

int main(int argc, char **argv) {
    if (argc!=4) return 2; // test.mp4 frames_per_scene hevc|avc
    @autoreleasepool {
        int count=atoi(argv[2]);
        if (count<1 || count>65535) return 2;
        const char *mode=getenv("DESKLINK_VIEW_LIGHT");
        bool light=mode && !strcmp(mode,"1");
        if (light && count<180) return 2;
        hevc=!strcmp(argv[3],"hevc");
        atomic_store(&target,75);
        measureEncoder=getenv("DESKLINK_VIEW_PROFILE")!=NULL;
        const char *profile=measureEncoder?getenv("DESKLINK_VIEW_PROFILE"):"";
        NSMutableDictionary *spec=[@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES} mutableCopy];
        if (strstr(profile,"low"))
            spec[(__bridge NSString*)kVTVideoEncoderSpecification_EnableLowLatencyRateControl]=@YES;
        check(VTCompressionSessionCreate(NULL,W,H,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)spec,NULL,NULL,measured,NULL,&encoder),"create");
        property(kVTCompressionPropertyKey_RealTime,@YES);
        if (@available(macOS 15.0,*)) {
            const char *peak=strstr(profile,"peak");
            if (peak) property(kVTCompressionPropertyKey_MaximumRealTimeFrameRate,@(atoi(peak+4)));
        }
        if (strstr(profile,"speed")) property(kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,@YES);
        if (strstr(profile,"delay")) property(kVTCompressionPropertyKey_MaxFrameDelayCount,@1);
        property(kVTCompressionPropertyKey_AllowFrameReordering,@NO);
        property(kVTCompressionPropertyKey_ExpectedFrameRate,@60);
        configure_interval(60);
        atomic_store(&longGop,getenv("DESKLINK_VIEW_LONG_GOP")!=NULL);
        adjust();
        check(VTCompressionSessionPrepareToEncodeFrames(encoder),"prepare");
        NSDictionary *nv12=@{(__bridge NSString *)kCVPixelBufferPixelFormatTypeKey:@(kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange),
                              (__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
        NSMutableDictionary *attrs=[nv12 mutableCopy];
        attrs[(__bridge NSString *)kCVPixelBufferWidthKey]=@(W);
        attrs[(__bridge NSString *)kCVPixelBufferHeightKey]=@(H);
        CVPixelBufferPoolRef pool=NULL;
        check(CVPixelBufferPoolCreate(NULL,NULL,(__bridge CFDictionaryRef)attrs,&pool),"pool");
        NSURL *url=[NSURL fileURLWithPath:[NSString stringWithUTF8String:argv[1]]];
        AVURLAsset *asset=[AVURLAsset URLAssetWithURL:url options:nil];
        AVAssetReader *reader=[[AVAssetReader alloc] initWithAsset:asset error:nil];
        AVAssetTrack *track=[asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
        if (!reader || !track) return 3;
        AVAssetReaderTrackOutput *output=[[AVAssetReaderTrackOutput alloc] initWithTrack:track outputSettings:nv12];
        output.alwaysCopiesSampleData=NO;
        [reader addOutput:output];
        sheet_init();
        const bool live=getenv("DESKLINK_VIEW_LIVE") != NULL;
        const char *peakMode=getenv("DESKLINK_VIEW_VIDEO_PEAK");
        const bool videoPeak=peakMode && !strcmp(peakMode,"1");
        if (videoPeak && (!live || light || count!=960 || !hevc)) return 2;
        // 单独保留 macOS 合并休眠的压力测试。
        // 模拟按显示器节奏供帧时，使用主机绝对截止时间。
        const bool paced=getenv("DESKLINK_VIEW_CLOCK")!=NULL;
        fprintf(stderr,"fixture_clock paced=%d encoder_fps=60\n",paced);
        mach_timebase_info_data_t scale;
        if (mach_timebase_info(&scale)!=KERN_SUCCESS || !scale.numer) return 7;
        if (live) {
            pthread_set_qos_class_self_np(QOS_CLASS_USER_INTERACTIVE,0);
            dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
                uint8_t b;
                while(read(STDIN_FILENO,&b,1)==1) {
                    if(!b) atomic_store(&refresh,true);
                    else if(b==1 || b==2) atomic_store(&longGop,b==1);
                    else if(b>=8 && b<=160) atomic_store(&target,b);
                }
            });
        }
        for (int scene=1;scene<=3;scene++) {
            if (!light && scene==3 && ![reader startReading]) return 4;
            atomic_store(&refresh,true);
            CFTimeInterval start=CFAbsoluteTimeGetCurrent();
            uint64_t first=mach_absolute_time();
            for (int n=0;n<count;n++) @autoreleasepool {
                CVPixelBufferRef image=NULL;
                CMSampleBufferRef sample=NULL;
                if (scene==3 && !light) {
                    sample=[output copyNextSampleBuffer];
                    if (!sample) return 5;
                    image=CMSampleBufferGetImageBuffer(sample);
                    if (!image || CVPixelBufferGetWidth(image)!=W || CVPixelBufferGetHeight(image)!=H) return 6;
                } else {
                    check(CVPixelBufferPoolCreatePixelBuffer(NULL,pool,&image),"image");
                    // 先用一秒滚动建立高速链路，末尾两秒再滚动以验证恢复。
                    bool small=light && (scene!=1 || n>=63) && (scene!=3 || n<count-120);
                    pattern(image,scene,n,small);
                }
                if (paced) {
                    uint64_t ns=(uint64_t)(n+1)*1000000000/60;
                    uint64_t due=first+ns*scale.denom/scale.numer;
                    uint64_t margin=1000000ull*scale.denom/scale.numer;
                    uint64_t now=mach_absolute_time();
                    // 一次长休眠被系统合并后可能多等数毫秒。
                    // 按预定时钟供帧，避免这种偏移逐帧累积。
                    while (due>now+margin) {
                        mach_wait_until(MIN(now+margin,due-margin));
                        now=mach_absolute_time();
                    }
                    while(mach_absolute_time()<due) { __asm__ volatile("yield"); }
                } else {
                    double left=start+(n+1)/60.0-CFAbsoluteTimeGetCurrent();
                    if (left>0) usleep((useconds_t)(left*1000000));
                }
                if (live || measureEncoder)
                    fprintf(stderr,"source id=%d ticks=%llu\n",(scene-1)*count+n+1,mach_absolute_time());
                // 只在独立测试源上制造约 450 KB/帧的短时负载。保留主机的限速和反馈。
                if (videoPeak && scene==3) {
                    if (n==300) atomic_store(&target,215);
                    if (n==620) {
                        int peak=215;
                        atomic_compare_exchange_strong(&target,&peak,160);
                    }
                }
                submit(image);
                if (sample) CFRelease(sample);
                else CFRelease(image);
            }
        }
        check(VTCompressionSessionCompleteFrames(encoder,kCMTimeInvalid),"finish");
        VTCompressionSessionInvalidate(encoder);
        CFRelease(encoder);
        CVPixelBufferPoolRelease(pool);
        return 0;
    }
}
