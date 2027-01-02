// SPDX-License-Identifier: GPL-3.0-or-later
// 只加载同目录的离线文档。由浏览器线程执行滚动，不操纵用户的浏览器或输入设备。
#import <Cocoa/Cocoa.h>
#import <WebKit/WebKit.h>
#import "live-panel.h"

@interface ScrollRun : NSObject<WKScriptMessageHandler, WKNavigationDelegate>
@property(nonatomic,strong) NSPanel *panel;
@property(nonatomic,strong) WKWebView *browser;
@property(nonatomic) int count, received;
@end

@implementation ScrollRun
- (BOOL)start:(int)seconds {
    NSScreen *screen = NSScreen.screens.firstObject;
    if (!screen || NSWidth(screen.frame)*screen.backingScaleFactor != 3840 ||
        NSHeight(screen.frame)*screen.backingScaleFactor != 2160) return NO;
    NSString *page = [NSString stringWithContentsOfFile:@"live-web.html"
                                              encoding:NSUTF8StringEncoding error:nil];
    if (!page.length) return NO;
    self.count = seconds*60;
    WKWebViewConfiguration *config = [WKWebViewConfiguration new];
    config.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    [config.userContentController addScriptMessageHandler:self name:@"sample"];
    dlGuardDisplay(screen);
    self.panel = [[DLTestPanel alloc] initWithContentRect:screen.frame
        styleMask:NSWindowStyleMaskBorderless | NSWindowStyleMaskNonactivatingPanel
        backing:NSBackingStoreBuffered defer:NO];
    self.panel.hidesOnDeactivate = NO;
    self.panel.hasShadow = NO;
    self.panel.level = NSNormalWindowLevel;
    self.browser = [[WKWebView alloc] initWithFrame:self.panel.contentView.bounds configuration:config];
    self.browser.navigationDelegate = self;
    self.panel.contentView = self.browser;
    [self.panel orderFrontRegardless];
    [self.browser loadHTMLString:page baseURL:nil];
    return YES;
}
- (void)webView:(WKWebView *)view didFinishNavigation:(WKNavigation *)navigation {
    fprintf(stderr,"webkit ready 3840x2160 count=%d\n",self.count);
    [view evaluateJavaScript:[NSString stringWithFormat:@"begin(%d)",self.count]
           completionHandler:^(id value, NSError *error) {
        if (error) { fprintf(stderr,"script failed code=%ld\n",(long)error.code); exit(3); }
    }];
}
- (void)userContentController:(WKUserContentController *)controller didReceiveScriptMessage:(WKScriptMessage *)msg {
    if (msg.webView != self.browser || !msg.frameInfo.mainFrame ||
        ![msg.body isKindOfClass:NSArray.class] || [(NSArray *)msg.body count] > 120) exit(4);
    for (NSNumber *time in msg.body) {
        if (![time isKindOfClass:NSNumber.class] || self.received >= self.count) exit(4);
        fprintf(stdout,"source scene=1 id=%d start_us=%lld shown_us=0\n",self.received,time.longLongValue);
        self.received++;
        dlSceneProgress();
    }
    if (self.received == self.count) {
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,400*NSEC_PER_MSEC),dispatch_get_main_queue(),^{
            [self.panel orderOut:nil]; fprintf(stderr,"finished count=%d\n",self.received); exit(0);
        });
    }
}
@end

int main(int argc, char **argv) {
    @autoreleasepool {
        int seconds = argc == 2 ? atoi(argv[1]) : 0;
        if (seconds < 1 || seconds > 180) return 1;
        [NSApplication sharedApplication];
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
        [NSApp finishLaunching];
        ScrollRun *run = [ScrollRun new];
        if (![run start:seconds]) return 2;
        dispatch_after(dispatch_time(DISPATCH_TIME_NOW,(seconds*2+10)*NSEC_PER_SEC),
            dispatch_get_main_queue(),^{exit(5);});
        [NSApp run];
    }
    return 0;
}
