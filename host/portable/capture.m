#import <arpa/inet.h>
// 独立子进程持有一个屏幕流和硬编码会话。控制管道仅传递码率或关键帧请求。
#import <ScreenCaptureKit/ScreenCaptureKit.h>
#import <VideoToolbox/VideoToolbox.h>
#import <stdatomic.h>
#import <unistd.h>

static atomic_int target;
static atomic_bool refresh;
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
    if (!sample || (flags & kVTEncodeInfo_FrameDropped)) return;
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
    NSDictionary *opts=force?@{(__bridge NSString *)kVTEncodeFrameOptionKey_ForceKeyFrame:@YES}:nil;
    CMTime pts=CMClockGetTime(CMClockGetHostTimeClock());
    check(VTCompressionSessionEncodeFrame(encoder,image,pts,kCMTimeInvalid,
        (__bridge CFDictionaryRef)opts,NULL,NULL),"submit");
}

@interface Capture : NSObject <SCStreamOutput,SCStreamDelegate>
@property(nonatomic,strong) SCStream *stream;
@property(nonatomic,strong) dispatch_queue_t queue;
@property(nonatomic,strong) dispatch_source_t heartbeat;
@end
@implementation Capture {
    CVPixelBufferRef last;
    uint64_t lastAt;
}
- (void)stream:(SCStream *)stream didStopWithError:(NSError *)error {
    fprintf(stderr,"capture_sck stopped=%ld\n",(long)error.code);
    _exit(1);
}
- (void)stream:(SCStream *)stream didOutputSampleBuffer:(CMSampleBufferRef)sample ofType:(SCStreamOutputType)type {
    @autoreleasepool {
        if (type!=SCStreamOutputTypeScreen || !CMSampleBufferIsValid(sample)) return;
        NSArray *info=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
        if ([info.firstObject[SCStreamFrameInfoStatus] integerValue]!=SCFrameStatusComplete) return;
        CVPixelBufferRef image=CMSampleBufferGetImageBuffer(sample);
        if (!image) return;
        if (last) CVPixelBufferRelease(last);
        last=CVPixelBufferRetain(image);
        lastAt=clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
        submit(last);
    }
}
- (void)beat {
    // 静止桌面没有新样本，低频维持视频心跳并及时响应刷新。
    uint64_t now=clock_gettime_nsec_np(CLOCK_UPTIME_RAW);
    if (last && now-lastAt >= (atomic_load(&refresh)?16000000ULL:400000000ULL)) {
        lastAt=now;
        submit(last);
    }
}
@end

int dl_capture_main(int width,int height,int isHevc,int initial,int fps) {
    @autoreleasepool {
        hevc=isHevc!=0;
        atomic_store(&target,initial);
        NSDictionary *spec=@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES};
        check(VTCompressionSessionCreate(NULL,width,height,hevc?kCMVideoCodecType_HEVC:kCMVideoCodecType_H264,
            (__bridge CFDictionaryRef)spec,NULL,NULL,encoded,NULL,&encoder),"create");
        property(kVTCompressionPropertyKey_RealTime,@YES);
        property(kVTCompressionPropertyKey_AllowFrameReordering,@NO);
        property(kVTCompressionPropertyKey_ExpectedFrameRate,@(fps));
        property(kVTCompressionPropertyKey_MaxKeyFrameInterval,@(2*fps));
        adjust();
        check(VTCompressionSessionPrepareToEncodeFrames(encoder),"prepare");
        dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED,0),^{
            uint8_t b;
            while (read(STDIN_FILENO,&b,1)==1) {
                if (b==0) atomic_store(&refresh,true);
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
        [SCShareableContent getShareableContentExcludingDesktopWindows:NO onScreenWindowsOnly:YES completionHandler:^(SCShareableContent *content,NSError *error){
            SCDisplay *screen=nil;
            for (SCDisplay *d in content.displays) if (d.displayID==CGMainDisplayID()) screen=d;
            if (!screen) {fprintf(stderr,"capture_sck display error=%ld\n",(long)error.code);_exit(1);}
            SCContentFilter *filter=[[SCContentFilter alloc] initWithDisplay:screen excludingWindows:@[]];
            SCStreamConfiguration *cfg=[SCStreamConfiguration new];
            cfg.width=width;cfg.height=height;cfg.minimumFrameInterval=CMTimeMake(1,fps);
            cfg.pixelFormat=kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange;
            cfg.queueDepth=4;cfg.showsCursor=YES;
            Capture *capture=[Capture new];
            capture.queue=dispatch_queue_create("desklink.screen",DISPATCH_QUEUE_SERIAL);
            capture.stream=[[SCStream alloc] initWithFilter:filter configuration:cfg delegate:capture];
            NSError *failure=nil;
            if (![capture.stream addStreamOutput:capture type:SCStreamOutputTypeScreen sampleHandlerQueue:capture.queue error:&failure]) _exit(1);
            capture.heartbeat=dispatch_source_create(DISPATCH_SOURCE_TYPE_TIMER,0,0,capture.queue);
            dispatch_source_set_timer(capture.heartbeat,dispatch_time(DISPATCH_TIME_NOW,50000000),50000000,5000000);
            dispatch_source_set_event_handler(capture.heartbeat,^{@autoreleasepool{[capture beat];}});
            dispatch_resume(capture.heartbeat);
            [capture.stream startCaptureWithCompletionHandler:^(NSError *err){
                if (err){fprintf(stderr,"capture_sck start error=%ld\n",(long)err.code);_exit(1);}
                fprintf(stderr,"capture_sck ready %dx%d target_fps=%d\n",width,height,fps);
            }];
        }];
        dispatch_main();
#endif
    }
}
#ifdef DESKLINK_TEST_PATTERN
int main(int argc,char **argv){return dl_capture_main(3840,2160,argc>1,35,argc>2?120:60);}
#endif
