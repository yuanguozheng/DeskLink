#import <arpa/inet.h>
// 独立子进程持有一个屏幕流和硬编码会话。控制管道仅传递码率或关键帧请求。
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <stdatomic.h>
#import <unistd.h>

static atomic_int target;
static atomic_bool refresh;
static atomic_bool longGop;
static atomic_uint encodedCount, droppedCount;
static bool diagnostics;
static int periodicFrames=120, idleRefresh=900, submitted;
static bool hevc;
static VTCompressionSessionRef encoder;
static int rate;
static void check(OSStatus status, const char *stage) {
    if (status) {
        fprintf(stderr,"capture_vt stage=%s status=%d\n",stage,(int)status);
        _exit(1);
    }
}
static void emit(const void *data, size_t size) {
    const uint8_t *p=data;
    while (size) {
        ssize_t count=write(STDOUT_FILENO,p,size);
        if (count<0 && errno==EINTR) continue;
        if (count<=0) _exit(0);
        p+=count;
        size-=count;
    }
}
static void encoded(void *ctx, void *source, OSStatus status,
                    VTEncodeInfoFlags flags, CMSampleBufferRef sample) {
    check(status,"encode");
    if (!sample || (flags & kVTEncodeInfo_FrameDropped)) {
        if (diagnostics) atomic_fetch_add_explicit(&droppedCount,1,memory_order_relaxed);
        return;
    }
    if (diagnostics) atomic_fetch_add_explicit(&encodedCount,1,memory_order_relaxed);
    @autoreleasepool {
        NSArray *items=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
        BOOL key=![items.firstObject[(__bridge NSString *)kCMSampleAttachmentKey_NotSync] boolValue];
        CMBlockBufferRef block=CMSampleBufferGetDataBuffer(sample);
        if (!block) _exit(2);
        size_t n=CMBlockBufferGetDataLength(block);
        if (!n || n>16777216) _exit(2);
        NSMutableData *frame=[NSMutableData dataWithCapacity:n+1024];
        uint32_t start=htonl(1);
        // 独立可解码的关键帧携带参数集，不必等下一个 AUD 才能交付。
        if (key) {
            CMFormatDescriptionRef desc=CMSampleBufferGetFormatDescription(sample);
            size_t count=1;
            for (size_t i=0;i<count;i++) {
                const uint8_t *p=NULL;
                size_t len=0;
                int prefix=0;
                OSStatus st=hevc ? CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(desc,i,&p,&len,&count,&prefix)
                    : CMVideoFormatDescriptionGetH264ParameterSetAtIndex(desc,i,&p,&len,&count,&prefix);
                check(st,"params");
                if (prefix!=4 || !p || len>65535) _exit(2);
                [frame appendBytes:&start length:4];
                [frame appendBytes:p length:len];
            }
        }
        size_t offset=frame.length;
        frame.length=offset+n;
        uint8_t *p=(uint8_t *)frame.mutableBytes+offset;
        check(CMBlockBufferCopyDataBytes(block,0,n,p),"copy");
        while (n) {
            if (n<4) _exit(2);
            uint32_t len;
            memcpy(&len,p,4);
            len=ntohl(len);
            if (!len || len>n-4) _exit(2);
            memcpy(p,&start,4);
            p+=4+len;
            n-=4+len;
        }
        uint32_t header=htonl((uint32_t)frame.length | (key?0x80000000U:0));
        emit(&header,4);
        emit(frame.bytes,frame.length);
    }
}
static void property(CFStringRef k,id v){
    check(VTSessionSetProperty(encoder,k,(__bridge CFTypeRef)v),"property");
}
static void configure_interval(int fps){
    // 某些编码器在准备好后修改间隔虽返回成功，实际仍按旧间隔输出。
    // 在准备阶段前设置硬上限。对无法立即反馈丢帧的客户端，
    // 额外提前请求 IDR。
    periodicFrames=2*fps;
    idleRefresh=15*fps;
    if (VTSessionSetProperty(encoder,kVTCompressionPropertyKey_MaxKeyFrameInterval,
                             (__bridge CFTypeRef)@(60*fps))!=noErr)
        property(kVTCompressionPropertyKey_MaxKeyFrameInterval,@(periodicFrames));
}
static void adjust(void){
    int next=atomic_load(&target);
    if (next!=rate) {
        property(kVTCompressionPropertyKey_AverageBitRate,@(next*1000000));
        rate=next;
    }
}
static void submit(CVPixelBufferRef image) {
    adjust();
    bool force=atomic_exchange(&refresh,false);
    if (!atomic_load(&longGop) && submitted>=periodicFrames) force=true;
    submitted=force?1:MIN(submitted+1,idleRefresh);
    NSDictionary *opts=force?@{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame:@YES}:nil;
    CMTime pts=CMClockGetTime(CMClockGetHostTimeClock());
    check(VTCompressionSessionEncodeFrame(encoder,image,pts,kCMTimeInvalid,
        (__bridge CFDictionaryRef)opts,NULL,NULL),"submit");
}

// 热插拔、系统屏幕共享接管或释放虚拟屏时，屏幕列表会暂时为空。
// 只重试明确的采集源消失或恢复期间的空列表。拒绝授权、主动停止、
// 设备错误等都不会进入这条路径。总延时给上层 5 秒无帧保护留出余量。
static unsigned retryDelayMS(NSError *error, BOOL emptyList, unsigned attempt) {
    static const unsigned delay[]={140,280,560,900};
    if (error) {
        if (![error.domain isEqualToString:SCStreamErrorDomain] ||
            error.code!=SCStreamErrorNoCaptureSource) return 0;
    } else if (!emptyList || !attempt) return 0;
    return attempt<sizeof(delay)/sizeof(*delay) ? delay[attempt] : 0;
}

@interface Capture : NSObject <SCStreamOutput,SCStreamDelegate>
@property(nonatomic,strong) SCStream *stream;
@property(nonatomic,strong) dispatch_queue_t queue;
@property(nonatomic,strong) dispatch_source_t heartbeat;
@property(nonatomic) int width,height,fps;
- (void)requestSource;
@end
@implementation Capture {
    CVPixelBufferRef last;
    uint64_t lastAt, lastRetry, lostAt;
    unsigned attempts;
    uint64_t sampleStart, previous, maxGap;
    unsigned realFrames, over25, repeated;
}
- (void)measure:(uint64_t)now {
    if (!sampleStart) sampleStart=now;
    if (previous) {
        uint64_t gap=now-previous;
        if(gap>25000000) over25++;
        if(gap>maxGap) maxGap=gap;
    }
    previous=now;
    realFrames++;
    if (now-sampleStart<5000000000ULL) return;
    fprintf(stderr,"capture_source elapsed_ms=%llu complete=%u heartbeat=%u over25=%u max_us=%llu encoded=%u vt_drop=%u\n",
        (now-sampleStart)/1000000ULL,realFrames,repeated,over25,maxGap/1000ULL,
        atomic_exchange(&encodedCount,0),atomic_exchange(&droppedCount,0));
    sampleStart=now;
    realFrames=over25=repeated=0;
    maxGap=0;
}
// 创建、失效、采样和保活共用同一条串行队列。仅更换 SCStream，
// 不改协商的尺寸、码率、GOP 或编码器，也不继续发送已移除屏幕的旧帧。
- (void)recover:(NSError *)error emptyList:(BOOL)emptyList {
    uint64_t now=clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (last && now-lastRetry>=5000000000ULL) attempts=0;
    unsigned delay=retryDelayMS(error,emptyList,attempts);
    if (!delay) _exit(1);
    self.stream=nil;
    if (last) {
        CVPixelBufferRelease(last);
        last=NULL;
    }
    if (!lostAt) lostAt=now;
    lastRetry=now;
    ++attempts;
    fprintf(stderr,"capture_sck retry=%u delay_ms=%u\n",attempts,delay);
    dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(int64_t)delay*NSEC_PER_MSEC),
        self.queue,^{ [self requestSource]; });
}
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    dispatch_async(self.queue,^{
        if (stream!=self.stream) return;
        fprintf(stderr,"capture_sck stopped=%ld\n",(long)error.code);
        [self recover:error emptyList:NO];
    });
}
- (void)attach:(SCShareableContent *)content error:(NSError *)error {
    SCDisplay *screen=nil;
    CGDirectDisplayID current=CGMainDisplayID();
    for (SCDisplay *d in content.displays) if (d.displayID==current) screen=d;
    if (error || !screen) {
        fprintf(stderr,"capture_sck display error=%ld\n",(long)error.code);
        [self recover:error emptyList:!screen];
        return;
    }
    int width=self.width,height=self.height,fps=self.fps;
    SCContentFilter *filter=[[SCContentFilter alloc] initWithDisplay:screen excludingWindows:@[]];
    SCStreamConfiguration *cfg=[SCStreamConfiguration new];
    cfg.width=width;cfg.height=height;
    // 固定 60 Hz 的屏幕由系统提供刷新时钟，避免再次按 1/60 限速。
    // 可变刷新和高刷输出保留协商上限。fixed 仅用于同机对照。
    CGDisplayModeRef mode=CGDisplayCopyDisplayMode(screen.displayID);
    double hz=mode?CGDisplayModeGetRefreshRate(mode):0;
    if(mode) CGDisplayModeRelease(mode);
    const char *pacing=getenv("DESKLINK_SCK_PACING");
    BOOL native=fps==60 && hz>=59. && hz<=60.01 && !(pacing && !strcmp(pacing,"fixed"));
    cfg.minimumFrameInterval=native?kCMTimeZero:CMTimeMake(1,fps);
    cfg.pixelFormat=kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
    const char *local=getenv("DESKLINK_SCK_LOCAL_CURSOR");
    cfg.queueDepth=4;cfg.showsCursor=!(local && !strcmp(local,"1"));
    SCStream *stream=[[SCStream alloc] initWithFilter:filter configuration:cfg delegate:self];
    self.stream=stream;
    NSError *failure=nil;
    if (![stream addStreamOutput:self type:SCStreamOutputTypeScreen sampleHandlerQueue:self.queue error:&failure]) {
        [self recover:failure emptyList:NO];
        return;
    }
    [stream startCaptureWithCompletionHandler:^(NSError *err){
        dispatch_async(self.queue,^{
            if (stream!=self.stream) return;
            if (err) {
                fprintf(stderr,"capture_sck start error=%ld\n",(long)err.code);
                [self recover:err emptyList:NO];
                return;
            }
            fprintf(stderr,"capture_sck ready %dx%d target_fps=%d hz=%.3f native=%d\n",width,height,fps,hz,native);
        });
    }];
}
- (void)requestSource {
    [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES
        completionHandler:^(SCShareableContent *content,NSError *error) {
            dispatch_async(self.queue,^{ [self attach:content error:error]; });
        }];
}
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    @autoreleasepool {
        if (stream!=self.stream || type!=SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
        NSArray *info=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
        if ([info.firstObject[SCStreamFrameInfoStatus] integerValue]!=SCFrameStatusComplete) return;
        CVPixelBufferRef image=CMSampleBufferGetImageBuffer(sample);
        if (!image) return;
        if (last) CVPixelBufferRelease(last);
        last=CVPixelBufferRetain(image);
        lastAt=clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        if (lostAt) {
            // 只在新屏真正交付第一张图时刷新参考链。
            atomic_store(&refresh,true);
            fprintf(stderr,"capture_sck restored_ms=%llu attempts=%u\n",(lastAt-lostAt)/1000000ULL,attempts);
            lostAt=0;
        }
        if (diagnostics) [self measure:lastAt];
        submit(last);
    }
}
- (void)beat {
    // 静止桌面没有新样本，低频维持视频心跳并及时响应刷新。
    uint64_t now=clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (last && now-lastAt >= (atomic_load(&refresh)?16000000ULL:400000000ULL)) {
        // 拖动期间的定期 IDR 可能超过 1.5 MB。累计 15 秒画面后，
        // 优先等到空闲心跳时再刷新。客户端主动请求仍在下一帧生效，
        // VideoToolbox 的最大间隔限制也继续保留。
        if (atomic_load(&longGop) && submitted>=idleRefresh) atomic_store(&refresh,true);
        lastAt=now;
        if (diagnostics) repeated++;
        submit(last);
    }
}
@end

int dl_capture_main(int width,int height,int isHevc,int initial,int fps) {
    @autoreleasepool {
        hevc=isHevc!=0;
        const char *metrics=getenv("DESKLINK_CAPTURE_METRICS");
        diagnostics=metrics && !strcmp(metrics,"1");
        atomic_store(&target,initial);
        NSDictionary *spec=@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES};
        check(VTCompressionSessionCreate(NULL,width,height,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)spec,NULL,NULL,encoded,NULL,&encoder),"create");
        property(kVTCompressionPropertyKey_RealTime,@YES);
        property(kVTCompressionPropertyKey_AllowFrameReordering,@NO);
        property(kVTCompressionPropertyKey_ExpectedFrameRate,@(fps));
        configure_interval(fps);
        adjust();
        check(VTCompressionSessionPrepareToEncodeFrames(encoder),"prepare");
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
            uint8_t b;
            while (read(STDIN_FILENO,&b,1)==1) {
                if (b==0) atomic_store(&refresh,true);
                else if (b==1 || b==2) atomic_store(&longGop,b==1);
                else if (b>=8 && b<=160) atomic_store(&target,b);
            }
            _exit(0);
        });
#ifdef DESKLINK_TEST_PATTERN
        CVPixelBufferRef image=NULL;
        check(CVPixelBufferCreate(NULL,width,height,kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
            (__bridge CFDictionaryRef)@{(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}},&image),"image");
        for(int i=0;i<180;i++){submit(image);usleep(1000000/fps);}
        check(VTCompressionSessionCompleteFrames(encoder,kCMTimeInvalid),"finish");
        return 0;
#else
        Capture *capture=[Capture new];
        capture.width=width;
        capture.height=height;
        capture.fps=fps;
        capture.queue=dispatch_queue_create("desklink.screen",DISPATCH_QUEUE_SERIAL);
        capture.heartbeat=dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER,0,0,capture.queue);
        dispatch_source_set_timer(capture.heartbeat,dispatch_time(DISPATCH_TIME_NOW,50000000),50000000,5000000);
        dispatch_source_set_event_handler(capture.heartbeat,^{@autoreleasepool{[capture beat];}});
        dispatch_resume(capture.heartbeat);
        [capture requestSource];
        // 采集子进程重新查询主显示器时，也需要处理显示配置通知。
        // 保留一个本地事件源，避免尚未交付第一帧时空 RunLoop 提前退出。
        NSRunLoop *loop=NSRunLoop.mainRunLoop;
        [loop addPort:[NSMachPort port] forMode:NSDefaultRunLoopMode];
        [loop run];
        return 1;
#endif
    }
}
#ifdef DESKLINK_TEST_PATTERN
int main(int argc,char **argv){return dl_capture_main(3840,2160,argc>1,35,argc>2?120:60);}
#endif
