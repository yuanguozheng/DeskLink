// SPDX-License-Identifier: GPL-3.0-or-later
// 直接播放含中心编号的本地测试片，不做自定义渲染或逐帧补画。
#import <Cocoa/Cocoa.h>
#import "live-panel.h"
#import <AVFoundation/AVFoundation.h>
#import <QuartzCore/QuartzCore.h>

// 使用压缩样本的 PTS 定义输入序列。它不代表 Mac 实际显示的帧。
// AVPlayer 跳过的帧在 Windows 端自然计为缺帧。
static BOOL checkInput(AVAsset *asset, int frames) {
    AVAssetTrack *track = [asset tracksWithMediaType:AVMediaTypeVideo].firstObject;
    if (!track || track.naturalSize.width!=3840 || track.naturalSize.height!=2160 ||
        fabs(track.nominalFrameRate-60)>.01) return NO;
    AVAssetReader *reader = [[AVAssetReader alloc] initWithAsset:asset error:nil];
    AVAssetReaderTrackOutput *out = [AVAssetReaderTrackOutput assetReaderTrackOutputWithTrack:track
        outputSettings:nil];
    out.alwaysCopiesSampleData = NO;
    if (![reader canAddOutput:out]) return NO;
    [reader addOutput:out];
    if (![reader startReading]) return NO;
    NSMutableIndexSet *seen = [NSMutableIndexSet indexSet];
    CMSampleBufferRef sample;
    while ((sample = [out copyNextSampleBuffer])) {
        // 分段标识可能没有媒体样本。B 帧的轨道时间包含重排偏移，
        // 编号应使用编辑列表生效后的电影播放时间。
        CMItemCount samples = CMSampleBufferGetNumSamples(sample);
        CMTime pts = CMSampleBufferGetOutputPresentationTimeStamp(sample);
        CFRelease(sample);
        if (samples==0) continue;
        if (samples!=1 || !CMTIME_IS_NUMERIC(pts)) return NO;
        int64_t n = CMTimeConvertScale(pts,60,kCMTimeRoundingMethod_Default).value;
        if (n<0 || n>=frames || [seen containsIndex:n] ||
            CMTimeCompare(pts,CMTimeMake(n,60))!=0) return NO;
        [seen addIndex:n];
        int64_t us = CMTimeConvertScale(pts,1000000,kCMTimeRoundingMethod_Default).value;
        fprintf(stdout,"source scene=3 id=%lld start_us=%lld shown_us=0 media_pts=1\n",n,us);
    }
    return seen.count==frames && reader.status==AVAssetReaderStatusCompleted;
}

int main(int argc,char **argv) {
    @autoreleasepool {
        int seconds = argc==2 ? atoi(argv[1]) : 0;
        if (seconds<1 || seconds>300) return 1;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        NSScreen *screen = NSScreen.screens.firstObject;
        if (!screen || NSWidth(screen.frame)*screen.backingScaleFactor!=3840 ||
            NSHeight(screen.frame)*screen.backingScaleFactor!=2160) return 2;
        NSURL *url = [NSURL fileURLWithPath:@"center.mp4"];
        AVAsset *asset = [AVURLAsset URLAssetWithURL:url options:nil];
        if (!checkInput(asset,seconds*60)) return 3;
        AVPlayerItem *item = [AVPlayerItem playerItemWithAsset:asset];
        AVPlayer *player = [AVPlayer playerWithPlayerItem:item];
        player.muted = YES;
        NSPanel *panel = [[DLTestPanel alloc] initWithContentRect:screen.frame
            styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
            backing:NSBackingStoreBuffered defer:NO];
        panel.hidesOnDeactivate = NO;
        panel.hasShadow = NO;
        panel.level = NSNormalWindowLevel;
        AVPlayerLayer *layer = [AVPlayerLayer playerLayerWithPlayer:player];
        layer.contentsScale = screen.backingScaleFactor;
        layer.videoGravity = AVLayerVideoGravityResizeAspect;
        panel.contentView.layer = layer;
        panel.contentView.wantsLayer = YES;
        __block CFTimeInterval started = 0;
        // 播放时钟推进才算有进度，暂停时的重复通知不能重置超时。
        __block CMTime previous = kCMTimeZero;
        id observer = [player addPeriodicTimeObserverForInterval:CMTimeMake(1,4)
            queue:dispatch_get_main_queue() usingBlock:^(CMTime time) {
                if (started && CMTIME_IS_NUMERIC(time) && CMTimeCompare(time,previous)>0) {
                    previous = time;
                    dlSceneProgress();
                }
            }];
        [NSNotificationCenter.defaultCenter addObserverForName:AVPlayerItemDidPlayToEndTimeNotification
            object:item queue:NSOperationQueue.mainQueue usingBlock:^(NSNotification *note) {
            [player removeTimeObserver:observer];
            if (!started || player.error || item.error) exit(4);
            fprintf(stdout,"playback scene=3 elapsed_us=%.0f\n",(CACurrentMediaTime()-started)*1e6);
            [panel orderOut:nil];
            fprintf(stderr,"finished avplayer\n");
            exit(0);
        }];
        // 播放前完成准备，不把元数据读取时间算作播放时间。
        [NSTimer scheduledTimerWithTimeInterval:.02 repeats:YES block:^(NSTimer *timer) {
            if (player.status==AVPlayerStatusFailed || item.status==AVPlayerItemStatusFailed) exit(5);
            if (player.status!=AVPlayerStatusReadyToPlay || item.status!=AVPlayerItemStatusReadyToPlay) return;
            [timer invalidate];
            [player prerollAtRate:1 completionHandler:^(BOOL ok) {
                dispatch_async(dispatch_get_main_queue(),^{
                    if (!ok) exit(6);
                    dlGuardDisplay(screen);
                    [panel orderFrontRegardless];
                    fprintf(stderr,"avplayer ready 3840x2160 count=%d\n",seconds*60);
                    started = CACurrentMediaTime();
                    [player play];
                });
            }];
        }];
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(seconds+20)*NSEC_PER_SEC),
                       dispatch_get_main_queue(),^{exit(7);});
        [NSApp run];
    }
    return 0;
}
