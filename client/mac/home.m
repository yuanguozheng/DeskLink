#import <AppKit/AppKit.h>

// A single home window stays alive across access management and connections.
extern int dl_home_running(void *handle);

@interface DLHome : NSObject <NSWindowDelegate>
@property(strong) NSWindow *window;
@property(strong) NSTextField *field, *status, *tip;
@property(strong) NSButton *check, *share;
@end

@implementation DLHome
- (void)performAction:(NSButton *)sender {
    [NSApp stopModalWithCode:sender.tag];
}
- (BOOL)windowShouldClose:(NSWindow *)sender {
    [NSApp stopModalWithCode:1001];
    return NO;
}
- (NSButton *)button:(NSString *)title tag:(NSInteger)tag frame:(NSRect)rect {
    NSButton *b = [NSButton buttonWithTitle:title target:self action:@selector(performAction:)];
    b.frame = rect;
    b.tag = tag;
    [self.window.contentView addSubview:b];
    return b;
}
- (NSTextField *)label:(NSString *)title frame:(NSRect)rect heading:(BOOL)heading {
    NSTextField *label = [NSTextField wrappingLabelWithString:title];
    label.frame = rect;
    if (heading) label.font = [NSFont boldSystemFontOfSize:19];
    else label.textColor = NSColor.secondaryLabelColor;
    [self.window.contentView addSubview:label];
    return label;
}
- (instancetype)init {
    if (!(self = [super init])) return nil;
    self.window = [[NSWindow alloc] initWithContentRect:NSMakeRect(0,0,690,282)
            styleMask:NSWindowStyleMaskTitled|NSWindowStyleMaskClosable|NSWindowStyleMaskMiniaturizable
            backing:NSBackingStoreBuffered defer:NO];
    self.window.releasedWhenClosed = NO;
    self.window.restorable = NO;
    self.window.delegate = self;
    self.window.title = @"DeskLink";
    [self.window center];
    NSBox *divider = [[NSBox alloc] initWithFrame:NSMakeRect(301,24,1,234)];
    divider.boxType = NSBoxSeparator;
    [self.window.contentView addSubview:divider];
    [self label:@"本机共享" frame:NSMakeRect(26,221,250,30) heading:YES];
    [self label:@"本机名称" frame:NSMakeRect(26,182,250,20) heading:NO];
    NSTextField *machine = [self label:NSProcessInfo.processInfo.hostName frame:NSMakeRect(26,146,250,31) heading:NO];
    machine.selectable = YES;
    machine.textColor = NSColor.labelColor;
    self.status = [self label:@"" frame:NSMakeRect(26,65,250,72) heading:NO];
    self.share = [self button:@"开启共享" tag:1002 frame:NSMakeRect(20,22,122,36)];
    [self button:@"管理访问" tag:1003 frame:NSMakeRect(149,22,122,36)];
    [self label:@"连接远程桌面" frame:NSMakeRect(328,221,330,30) heading:YES];
    [self label:@"IP 或主机名" frame:NSMakeRect(328,182,330,20) heading:NO];
    self.field = [[NSTextField alloc] initWithFrame:NSMakeRect(328,148,332,28)];
    self.field.placeholderString = @"desktop.local";
    self.field.font = [NSFont systemFontOfSize:15];
    [self.window.contentView addSubview:self.field];
    self.check = [NSButton checkboxWithTitle:@"自动同步剪贴板" target:nil action:nil];
    self.check.frame = NSMakeRect(326,114,332,24);
    [self.window.contentView addSubview:self.check];
    self.tip = [self label:@"优先使用 SSH 密钥，失败时自动直连。" frame:NSMakeRect(328,62,332,42) heading:NO];
    NSButton *connect = [self button:@"连接" tag:1000 frame:NSMakeRect(542,22,124,36)];
    connect.keyEquivalent = @"\r";
    self.window.initialFirstResponder = self.field;
    return self;
}
- (void)setInformativeText:(NSString *)message {
    self.tip.stringValue = message;
}
- (NSInteger)runHome:(void *)handle {
    self.share.title = handle ? @"停止共享" : @"开启共享";
    self.status.stringValue = handle ? @"正在共享 · TCP 49215\n可最小化窗口，关闭窗口将停止共享。" : @"未共享 · TCP 49215";
    NSTimer *timer = nil;
    if (handle) {
        timer = [NSTimer timerWithTimeInterval:1 repeats:YES block:^(NSTimer *t) {
            if (NSApp.modalWindow == self.window && !dl_home_running(handle))
                [NSApp stopModalWithCode:1004];
        }];
        [NSRunLoop.mainRunLoop addTimer:timer forMode:NSModalPanelRunLoopMode];
    }
    NSInteger result = [NSApp runModalForWindow:self.window];
    [timer invalidate];
    if (result == 1001 || result < 0) [self.window orderOut:nil];
    return result;
}
- (void)dealloc {
    [_window orderOut:nil];
}
@end
