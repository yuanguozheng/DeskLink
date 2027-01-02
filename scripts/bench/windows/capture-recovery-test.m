// SPDX-License-Identifier: GPL-3.0-or-later
// 仅向测试对象提交合成像素和模拟的流结束通知。不会申请录屏权限或切换显示器。
#import "../../../host/portable/capture.m"
#include <assert.h>

@interface SourceTest : Capture
@property(nonatomic) unsigned requests;
@property(nonatomic,strong) dispatch_semaphore_t requested;
@end

@implementation SourceTest
- (void)requestSource {
    ++self.requests;
    dispatch_semaphore_signal(self.requested);
}
@end

static NSError *stopped(NSInteger code) {
    return [NSError errorWithDomain:SCStreamErrorDomain code:code userInfo:nil];
}

static atomic_uint frames, keyframes;
static void countFrame(void *ctx, void *ref, OSStatus status, VTEncodeInfoFlags flags,
                       CMSampleBufferRef sample) {
    assert(!status && sample && !(flags & kVTEncodeInfo_FrameDropped));
    NSArray *items=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,false);
    if (![items.firstObject[(__bridge NSString *)kCMSampleAttachmentKey_NotSync] boolValue])
        atomic_fetch_add(&keyframes,1);
    atomic_fetch_add(&frames,1);
}

// 按采集流相同的类型投递一帧 NV12 灰色测试图。每次同步等待压缩结果，
// 因此能准确区分恢复前、空档和恢复后的硬编输出。
static void deliver(Capture *capture, SCStream *stream, unsigned char gray) {
    CVPixelBufferRef image=NULL;
    NSDictionary *attrs=@{(__bridge NSString *)kCVPixelBufferIOSurfacePropertiesKey:@{}};
    check(CVPixelBufferCreate(NULL,3840,2160,kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange,
        (__bridge CFDictionaryRef)attrs,&image),"image");
    check(CVPixelBufferLockBaseAddress(image,0),"lock");
    for (int i=0;i<2;++i)
        memset(CVPixelBufferGetBaseAddressOfPlane(image,i),i==0 ? gray : 128,
               CVPixelBufferGetBytesPerRowOfPlane(image,i)*CVPixelBufferGetHeightOfPlane(image,i));
    check(CVPixelBufferUnlockBaseAddress(image,0),"unlock");
    CMVideoFormatDescriptionRef desc=NULL;
    check(CMVideoFormatDescriptionCreateForImageBuffer(NULL,image,&desc),"format");
    CMSampleTimingInfo timing={CMTimeMake(1,60),CMClockGetTime(CMClockGetHostTimeClock()),kCMTimeInvalid};
    CMSampleBufferRef sample=NULL;
    check(CMSampleBufferCreateReadyWithImageBuffer(NULL,image,desc,&timing,&sample),"sample");
    NSArray *info=(__bridge NSArray *)CMSampleBufferGetSampleAttachmentsArray(sample,true);
    ((NSMutableDictionary *)info.firstObject)[SCStreamFrameInfoStatus]=@(SCFrameStatusComplete);
    dispatch_sync(capture.queue,^{
        [capture stream:stream didOutputSampleBuffer:sample ofType:SCStreamOutputTypeScreen];
    });
    check(VTCompressionSessionCompleteFrames(encoder,kCMTimeInvalid),"finish");
    CFRelease(sample);
    CFRelease(desc);
    CVPixelBufferRelease(image);
}

int main(void) {
    @autoreleasepool {
        NSError *lost=stopped(SCStreamErrorNoCaptureSource);
        assert(retryDelayMS(lost,NO,0)==140);
        assert(retryDelayMS(nil,YES,1)==280);
        assert(retryDelayMS(lost,NO,2)==560);
        assert(retryDelayMS(lost,NO,3)==900);
        assert(!retryDelayMS(lost,NO,4));
        assert(!retryDelayMS(nil,YES,0));
        assert(!retryDelayMS(nil,NO,1));
        assert(!retryDelayMS(stopped(SCStreamErrorUserDeclined),YES,1));
        assert(!retryDelayMS(stopped(SCStreamErrorUserStopped),NO,1));
        NSError *unrelated=[NSError errorWithDomain:NSCocoaErrorDomain
            code:SCStreamErrorNoCaptureSource userInfo:nil];
        assert(!retryDelayMS(unrelated,NO,0));

        SourceTest *capture=[SourceTest new];
        capture.queue=dispatch_queue_create("test.screen",DISPATCH_QUEUE_SERIAL);
        capture.requested=dispatch_semaphore_create(0);
        // 仅比较流的身份。不在这些占位对象上调用 ScreenCaptureKit 方法。
        SCStream *old=(SCStream *)[NSObject new];
        SCStream *current=(SCStream *)[NSObject new];
        NSDictionary *spec=@{(__bridge NSString *)kVTVideoEncoderSpecification_RequireHardwareAcceleratedVideoEncoder:@YES};
        check(VTCompressionSessionCreate(NULL,3840,2160,kCMVideoCodecType_HEVC,
            (__bridge CFDictionaryRef)spec,NULL,NULL,countFrame,NULL,&encoder),"create");
        property(kVTCompressionPropertyKey_RealTime,@YES);
        property(kVTCompressionPropertyKey_AllowFrameReordering,@NO);
        configure_interval(60);
        atomic_store(&target,75);
        adjust();
        check(VTCompressionSessionPrepareToEncodeFrames(encoder),"prepare");
        capture.stream=old;
        deliver(capture,old,32);
        assert(atomic_load(&frames)==1 && atomic_load(&keyframes)==1);
        [capture stream:old didStopWithError:lost];
        [capture stream:old didStopWithError:lost];
        dispatch_sync(capture.queue,^{ assert(!capture.stream); });
        assert(!dispatch_semaphore_wait(capture.requested,dispatch_time(DISPATCH_TIME_NOW,NSEC_PER_SEC)));
        atomic_store(&refresh,true);
        dispatch_sync(capture.queue,^{ [capture beat]; });
        check(VTCompressionSessionCompleteFrames(encoder,kCMTimeInvalid),"gap");
        assert(atomic_load(&frames)==1);
        atomic_store(&refresh,false);
        dispatch_sync(capture.queue,^{ capture.stream=current; });
        deliver(capture,old,128);
        assert(atomic_load(&frames)==1);
        deliver(capture,current,33);
        assert(atomic_load(&frames)==2 && atomic_load(&keyframes)==2 && submitted==1);
        // 新流已经可用时，旧的终止通知不能再撤下新流。
        [capture stream:old didStopWithError:stopped(SCStreamErrorUserStopped)];
        dispatch_sync(capture.queue,^{
            assert(capture.stream==current);
            assert(capture.requests==1);
        });
        assert(dispatch_semaphore_wait(capture.requested,
            dispatch_time(DISPATCH_TIME_NOW,350*NSEC_PER_MSEC))!=0);
        VTCompressionSessionInvalidate(encoder);
        CFRelease(encoder);
        puts("4K HEVC hardware, lost source, no stale output, new keyframe and stale callbacks OK");
    }
}
