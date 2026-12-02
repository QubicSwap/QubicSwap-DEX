#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void (*QSPasswordCallback)(void *, const uint8_t *, size_t);

static NSColor *QSColor(unsigned rgb) {
    return [NSColor colorWithSRGBRed:((rgb >> 16) & 255) / 255.0
                              green:((rgb >> 8) & 255) / 255.0
                               blue:(rgb & 255) / 255.0 alpha:1];
}

static void QSRemoveFocusRings(NSView *view) {
    view.focusRingType = NSFocusRingTypeNone;
    for (NSView *child in view.subviews) QSRemoveFocusRings(child);
}

@interface QSDialogView : NSView
@end
@implementation QSDialogView
- (BOOL)isFlipped { return YES; }
@end

static __weak id QSActiveNativeDialog;

// One native surface owns input while the existing app window remains the only window.
@interface QSNativeOverlay : QSDialogView
@property(nonatomic, weak) id owner;
@property(nonatomic, weak) NSWindow *parent;
@property(nonatomic, strong) NSScrollView *scroll;
@property(nonatomic, strong) QSDialogView *canvas;
@property(nonatomic, strong) QSDialogView *body;
@property(nonatomic) BOOL transactionPresentation;
@property(nonatomic, strong) NSView *backgroundView;
@property(nonatomic, strong) NSArray<NSView *> *coveredViews;
@property(nonatomic, strong) NSArray<NSNumber *> *hiddenStates;
@property(nonatomic, weak) NSResponder *previousResponder;
@property(nonatomic, strong) NSButtonCell *previousDefault;
@property(nonatomic, strong) NSView *initialFocus;
@property(nonatomic, strong) NSArray<NSView *> *focusViews;
@property(nonatomic, strong) NSMutableArray *observers;
@property(nonatomic, strong) id eventMonitor;
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner height:(CGFloat)height;
- (void)begin;
- (void)finish;
- (void)containFocus;
@end

@implementation QSNativeOverlay
- (BOOL)isOpaque { return NO; }
- (BOOL)acceptsFirstResponder { return YES; }
- (void)cancelOperation:(id)sender { [self.owner cancel:sender]; }
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner height:(CGFloat)height {
    self = [super initWithFrame:parent.contentView.bounds];
    if (!self) return nil;
    self.parent = parent;
    self.owner = owner;
    self.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    self.wantsLayer = YES;
    self.layer.backgroundColor = [NSColor colorWithWhite:0 alpha:0.6].CGColor;
    if (@available(macOS 10.14, *)) {
        self.appearance = [NSAppearance appearanceNamed:NSAppearanceNameDarkAqua];
    } else {
        self.appearance = [NSAppearance appearanceNamed:NSAppearanceNameVibrantDark];
    }
    self.scroll = [[NSScrollView alloc] initWithFrame:self.bounds];
    self.scroll.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    self.scroll.hasVerticalScroller = YES;
    self.scroll.hasHorizontalScroller = YES;
    self.scroll.autohidesScrollers = YES;
    self.scroll.drawsBackground = NO;
    self.canvas = [[QSDialogView alloc] initWithFrame:NSMakeRect(0, 0, 680, height)];
    self.body = [[QSDialogView alloc] initWithFrame:self.canvas.bounds];
    [self.canvas addSubview:self.body];
    self.scroll.documentView = self.canvas;
    [self addSubview:self.scroll];
    return self;
}
- (NSView *)focusedView {
    NSResponder *responder = self.parent.firstResponder;
    if ([responder isKindOfClass:NSTextView.class] && [(NSTextView *)responder isFieldEditor]) {
        id delegate = [(NSTextView *)responder delegate];
        if ([delegate isKindOfClass:NSView.class]) return delegate;
    }
    return [responder isKindOfClass:NSView.class] ? (NSView *)responder : nil;
}
- (void)containFocus {
    NSView *focused = [self focusedView];
    if (self.parent.isKeyWindow && (!focused || ![focused isDescendantOf:self]))
        [self.parent makeFirstResponder:self.initialFocus];
}
- (void)begin {
    NSWindow *parent = self.parent;
    QSRemoveFocusRings(self);
    NSMutableArray<NSView *> *background = [NSMutableArray array];
    if (self.transactionPresentation) {
        if (!self.backgroundView || self.backgroundView == parent.contentView ||
            ![self.backgroundView isDescendantOf:parent.contentView])
            [NSException raise:NSInvalidArgumentException format:@"Transaction background is outside the app window"];
        for (NSView *view = self.backgroundView; view != parent.contentView; view = view.superview)
            [background addObject:view];
    }
    self.previousResponder = [self focusedView];
    self.previousDefault = parent.defaultButtonCell;
    parent.defaultButtonCell = nil;
    NSMutableArray<NSView *> *covered = [parent.contentView.subviews mutableCopy];
    for (NSView *view in background)
        for (NSView *sibling in view.superview.subviews)
            if (![covered containsObject:sibling]) [covered addObject:sibling];
    self.coveredViews = covered;
    NSMutableArray *states = [NSMutableArray array];
    for (NSView *view in self.coveredViews) {
        [states addObject:@(view.hidden)];
        if (self.transactionPresentation) view.hidden = ![background containsObject:view];
    }
    self.hiddenStates = states;
    [parent addObserver:self forKeyPath:@"visible" options:0 context:NULL];
    [parent.contentView addSubview:self positioned:NSWindowAbove relativeTo:nil];
    [self resizeSubviewsWithOldSize:self.bounds.size];
    __weak QSNativeOverlay *weakSelf = self;
    self.eventMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:NSEventMaskKeyDown handler:^NSEvent *(NSEvent *event) {
        QSNativeOverlay *overlay = weakSelf;
        if (!overlay || event.window != overlay.parent) return event;
        [overlay containFocus];
        if (event.keyCode == 53) { [overlay.owner cancel:nil]; return nil; }
        if (event.keyCode == 36 || event.keyCode == 76) {
            // Password fields can submit; transaction approval still needs an explicit click.
            NSSecureTextField *field = (NSSecureTextField *)[overlay focusedView];
            if ([field isKindOfClass:NSSecureTextField.class]) [field sendAction:field.action to:field.target];
            return nil;
        }
        if (event.keyCode == 48) {
            NSArray *views = overlay.focusViews;
            if (!views.count) return nil;
            NSUInteger current = [views indexOfObject:[overlay focusedView]];
            BOOL backwards = (event.modifierFlags & NSEventModifierFlagShift) != 0;
            NSUInteger next = current == NSNotFound ? (backwards ? views.count - 1 : 0) :
                (current + (backwards ? views.count - 1 : 1)) % views.count;
            NSView *view = views[next];
            [view scrollRectToVisible:view.bounds];
            [overlay.parent makeFirstResponder:view];
            return nil;
        }
        return event;
    }];
    self.observers = [NSMutableArray array];
    void (^cancel)(NSNotification *) = ^(NSNotification *note) { (void)note; [weakSelf.owner cancel:nil]; };
    for (NSNotificationName name in @[NSWindowWillCloseNotification, NSWindowWillMiniaturizeNotification]) {
        id token = [NSNotificationCenter.defaultCenter addObserverForName:name object:parent queue:NSOperationQueue.mainQueue usingBlock:cancel];
        [self.observers addObject:@[NSNotificationCenter.defaultCenter, token]];
    }
    id hideToken = [NSNotificationCenter.defaultCenter addObserverForName:NSApplicationDidHideNotification
        object:nil queue:NSOperationQueue.mainQueue usingBlock:cancel];
    [self.observers addObject:@[NSNotificationCenter.defaultCenter, hideToken]];
    [parent makeKeyAndOrderFront:nil];
    [parent makeFirstResponder:self.initialFocus];
}
- (void)observeValueForKeyPath:(NSString *)keyPath ofObject:(id)object change:(NSDictionary *)change context:(void *)context {
    (void)keyPath; (void)object; (void)change; (void)context;
    if (!self.parent.isVisible) [self.owner cancel:nil];
}
- (void)finish {
    if (!self.coveredViews) return;
    [self.parent removeObserver:self forKeyPath:@"visible"];
    if (self.eventMonitor) [NSEvent removeMonitor:self.eventMonitor];
    for (NSArray *entry in self.observers) [entry[0] removeObserver:entry[1]];
    [self.parent makeFirstResponder:nil];
    [self removeFromSuperview];
    [self.coveredViews enumerateObjectsUsingBlock:^(NSView *view, NSUInteger index, BOOL *stop) {
        (void)stop;
        view.hidden = self.hiddenStates[index].boolValue;
    }];
    self.parent.defaultButtonCell = self.previousDefault;
    NSView *previous = [self.previousResponder isKindOfClass:NSView.class] ? (NSView *)self.previousResponder : nil;
    if (previous.window == self.parent && !previous.isHiddenOrHasHiddenAncestor) [self.parent makeFirstResponder:previous];
    self.coveredViews = nil;
    self.owner = nil;
}
@end

// Native validation and submission share one temporary buffer, wiped before returning.
static BOOL QSWithPasswordBytes(NSString *value, void (^action)(const uint8_t *, size_t)) {
    NSUInteger length = [value lengthOfBytesUsingEncoding:NSUTF8StringEncoding];
    uint8_t *bytes = malloc(MAX(length, (NSUInteger)1));
    if (!bytes) return NO;
    BOOL encoded = [value getBytes:bytes maxLength:length usedLength:NULL
                         encoding:NSUTF8StringEncoding options:0
                            range:NSMakeRange(0, value.length) remainingRange:NULL];
    if (encoded) action(bytes, length);
    volatile uint8_t *wipe = bytes;
    for (NSUInteger index = 0; index < MAX(length, (NSUInteger)1); index++) wipe[index] = 0;
    free(bytes);
    return encoded;
}

@interface QSSecurityDialog : NSObject
@property(nonatomic, strong) NSSecureTextField *password;
@property(nonatomic, strong) NSTextField *error;
@property(nonatomic) QSPasswordCallback callback;
@property(nonatomic) void *callbackContext;
@property(nonatomic) int result;
@property(nonatomic) BOOL cancelled;
@property(nonatomic, weak) NSWindow *panel;
@property(nonatomic, weak) QSNativeOverlay *overlay;
- (void)accept:(id)sender;
- (void)cancel:(id)sender;
- (void)clearSecret;
+ (void)cancelActive:(id)sender;
@end


@implementation QSSecurityDialog
+ (void)cancelActive:(id)sender {
    if ([QSActiveNativeDialog isKindOfClass:self]) [QSActiveNativeDialog cancel:sender];
}
- (void)accept:(id)sender {
    (void)sender;
    if (self.cancelled) return;
    [self.password.window makeFirstResponder:nil];
    if (self.password) {
        BOOL encoded = QSWithPasswordBytes(self.password.stringValue, ^(const uint8_t *bytes, size_t length) {
            self.callback(self.callbackContext, bytes, length);
        });
        self.result = encoded ? 1 : -1;
        self.password.stringValue = @"";
    } else {
        self.result = 1;
    }
    [NSApp stopModal];
}
- (void)clearSecret {
    if (self.overlay.superview) {
        NSText *editor = [self.panel fieldEditor:NO forObject:self.password];
        editor.string = @"";
        [self.panel makeFirstResponder:nil];
    }
    self.password.stringValue = @"";
}
- (void)cancel:(id)sender {
    (void)sender;
    self.cancelled = YES;
    [self clearSecret];
    [self.overlay finish];
    if (NSApp.modalWindow == self.panel) [NSApp abortModal];
}
@end

static NSTextField *QSText(NSString *value, NSRect frame, CGFloat size, NSColor *color) {
    NSTextField *field = [NSTextField wrappingLabelWithString:value];
    field.frame = frame;
    field.font = [NSFont systemFontOfSize:size];
    field.textColor = color;
    field.selectable = YES;
    field.lineBreakMode = NSLineBreakByCharWrapping;
    field.cell.wraps = YES;
    field.cell.scrollable = NO;
    return field;
}

static CGFloat QSTextHeight(NSString *value, CGFloat width, CGFloat size) {
    NSMutableParagraphStyle *paragraph = [[NSMutableParagraphStyle alloc] init];
    paragraph.lineBreakMode = NSLineBreakByCharWrapping;
    return ceil([value boundingRectWithSize:NSMakeSize(width - 6, CGFLOAT_MAX)
                                   options:NSStringDrawingUsesLineFragmentOrigin | NSStringDrawingUsesFontLeading
                                attributes:@{NSFontAttributeName: [NSFont systemFontOfSize:size],
                                             NSParagraphStyleAttributeName: paragraph}].size.height) + 6;
}

static void QSCard(NSView *view) {
    view.wantsLayer = YES;
    view.layer.cornerRadius = 14;
    view.layer.backgroundColor = QSColor(0x171f29).CGColor;
    view.layer.borderColor = QSColor(0x2b3742).CGColor;
    view.layer.borderWidth = 1;
}

static NSButton *QSButton(NSString *title, NSRect frame, id target, SEL action, BOOL primary, BOOL approval) {
    NSButton *button = [NSButton buttonWithTitle:title target:target action:action];
    button.frame = frame;
    button.bordered = NO;
    button.font = [NSFont systemFontOfSize:12 weight:NSFontWeightSemibold];
    button.wantsLayer = YES;
    button.layer.cornerRadius = 20;
    button.layer.backgroundColor = QSColor(primary ? (approval ? 0xff6b6b : 0x66f6ff) : 0x202628).CGColor;
    button.layer.borderWidth = primary ? 0 : 1;
    button.layer.borderColor = QSColor(0x465058).CGColor;
    button.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSForegroundColorAttributeName: QSColor(primary && !approval ? 0x12282b : 0xf8f9fa),
        NSFontAttributeName: button.font
    }];
    button.keyEquivalent = @"";
    return button;
}

void qs_cancel_security_dialog(void) {
    if (NSThread.isMainThread) [QSSecurityDialog cancelActive:nil];
    else [QSSecurityDialog performSelectorOnMainThread:@selector(cancelActive:) withObject:nil waitUntilDone:NO
        modes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode, NSEventTrackingRunLoopMode]];
}

@interface QSPasswordCell : NSSecureTextFieldCell
@end
@implementation QSPasswordCell
- (NSRect)drawingRectForBounds:(NSRect)bounds {
    NSRect rect = [super drawingRectForBounds:bounds];
    CGFloat height = ceil(self.font.ascender - self.font.descender + self.font.leading);
    return NSMakeRect(rect.origin.x + 14, rect.origin.y + (rect.size.height - height) / 2,
                      rect.size.width - 28, height);
}
- (void)editWithFrame:(NSRect)frame inView:(NSView *)view editor:(NSText *)editor delegate:(id)delegate event:(NSEvent *)event {
    [super editWithFrame:[self drawingRectForBounds:frame] inView:view editor:editor delegate:delegate event:event];
}
- (void)selectWithFrame:(NSRect)frame inView:(NSView *)view editor:(NSText *)editor delegate:(id)delegate start:(NSInteger)start length:(NSInteger)length {
    [super selectWithFrame:[self drawingRectForBounds:frame] inView:view editor:editor delegate:delegate start:start length:length];
}
@end

@interface QSPasswordField : NSSecureTextField
@property(nonatomic) BOOL workspacePresentation;
@end
@implementation QSPasswordField
+ (Class)cellClass { return QSPasswordCell.class; }
- (void)textDidBeginEditing:(NSNotification *)notification {
    [super textDidBeginEditing:notification];
    self.layer.borderColor = QSColor(self.workspacePresentation ? 0x66f6ff : 0x36bed5).CGColor;
}
- (void)textDidEndEditing:(NSNotification *)notification {
    [super textDidEndEditing:notification];
    self.layer.borderColor = QSColor(self.workspacePresentation ? 0x2c3033 : 0x364858).CGColor;
}
@end

static QSPasswordField *QSMakePasswordField(QSSecurityDialog *owner, BOOL workspace) {
    QSPasswordField *field = [[QSPasswordField alloc] initWithFrame:NSZeroRect];
    field.workspacePresentation = workspace;
    field.font = [NSFont systemFontOfSize:workspace ? 13.5 : 14];
    field.textColor = QSColor(0xf8f9fa);
    field.bordered = NO;
    field.bezeled = NO;
    field.drawsBackground = NO;
    field.wantsLayer = YES;
    field.layer.backgroundColor = QSColor(workspace ? 0x14181c : 0x111b24).CGColor;
    field.layer.borderColor = QSColor(workspace ? 0x2c3033 : 0x364858).CGColor;
    field.layer.borderWidth = 1;
    field.layer.cornerRadius = workspace ? 8 : 10;
    field.placeholderString = @"Enter password";
    field.target = owner;
    field.action = @selector(accept:);
    owner.password = field;
    return field;
}

@interface QSPrimaryButtonCell : NSButtonCell
@end
@implementation QSPrimaryButtonCell
- (NSRect)titleRectForBounds:(NSRect)bounds {
    NSRect rect = [super titleRectForBounds:bounds];
    rect.origin.x += 18;
    rect.size.width -= 36;
    return rect;
}
- (NSRect)imageRectForBounds:(NSRect)bounds {
    NSRect rect = [super imageRectForBounds:bounds];
    rect.origin.x -= 18;
    return rect;
}
@end

static NSButton *QSPrimaryButton(NSString *title, id target, SEL action) {
    NSButton *button;
    button = QSButton(title, NSZeroRect, target, action, YES, NO);
    button.cell = [[QSPrimaryButtonCell alloc] initTextCell:title];
    button.target = target;
    button.action = action;
    button.bordered = NO;
    button.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
    button.alignment = NSTextAlignmentLeft;
    button.layer.cornerRadius = 10;
    button.layer.backgroundColor = QSColor(0x36bed5).CGColor;
    button.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSForegroundColorAttributeName: QSColor(0x082028), NSFontAttributeName: button.font
    }];
    button.image = [NSImage imageWithSize:NSMakeSize(20, 20) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        [QSColor(0x082028) setStroke];
        NSBezierPath *arrow = [NSBezierPath bezierPath];
        [arrow moveToPoint:NSMakePoint(3, 10)]; [arrow lineToPoint:NSMakePoint(17, 10)];
        [arrow moveToPoint:NSMakePoint(11, 4)]; [arrow lineToPoint:NSMakePoint(17, 10)];
        [arrow lineToPoint:NSMakePoint(11, 16)];
        arrow.lineWidth = 1.5;
        arrow.lineCapStyle = NSLineCapStyleRound;
        arrow.lineJoinStyle = NSLineJoinStyleRound;
        [arrow stroke];
        return YES;
    }];
    button.imagePosition = NSImageRight;
    button.imageHugsTitle = NO;
    return button;
}

static NSButton *QSTextButton(NSString *title, id target, SEL action, CGFloat size) {
    NSButton *button = QSButton(title, NSZeroRect, target, action, NO, NO);
    button.layer.backgroundColor = NSColor.clearColor.CGColor;
    button.layer.borderWidth = 0;
    button.font = [NSFont systemFontOfSize:size];
    button.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSForegroundColorAttributeName: QSColor(0x98a9b7), NSFontAttributeName: button.font
    }];
    return button;
}

// Keep both actions readable when a card becomes narrow.
static CGFloat QSCardActions(NSButton *cancel, NSButton *confirm, CGFloat inset, CGFloat y, CGFloat width) {
    cancel.frame = NSMakeRect(inset - 4, y, 88, 48);
    confirm.frame = width < 260 ? NSMakeRect(inset, y + 56, width, 48) :
        NSMakeRect(inset + 104, y, width - 104, 48);
    return NSMaxY(confirm.frame);
}

@interface QSCardOverlay : QSNativeOverlay
@property(nonatomic, strong) NSTextField *heading;
@property(nonatomic, strong) NSTextField *context;
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner config:(NSDictionary *)config;
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact;
- (CGFloat)cardWidth;
@end

@implementation QSCardOverlay
- (CGFloat)cardWidth { return 680; }
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner config:(NSDictionary *)config {
    self = [super initWithParent:parent owner:owner height:740];
    if (!self) return nil;
    self.transactionPresentation = [config[@"transaction"] boolValue];
    self.scroll.autoresizingMask = NSViewNotSizable;
    self.scroll.hasHorizontalScroller = NO;
    self.scroll.scrollerStyle = NSScrollerStyleOverlay;
    self.scroll.wantsLayer = YES;
    self.scroll.drawsBackground = YES;
    self.scroll.backgroundColor = QSColor(0x101820);
    self.scroll.layer.backgroundColor = QSColor(0x101820).CGColor;
    self.scroll.layer.cornerRadius = 18;
    self.scroll.layer.masksToBounds = YES;
    self.scroll.layer.borderColor = QSColor(0x2b3742).CGColor;
    self.scroll.layer.borderWidth = 1;
    self.heading = QSText(config[@"title"], NSZeroRect, 40, QSColor(0xf8f9fa));
    self.heading.lineBreakMode = NSLineBreakByWordWrapping;
    [self.body addSubview:self.heading];
    self.context = QSText(config[@"context"], NSZeroRect, 15.2, QSColor(0xa6b9ce));
    [self.body addSubview:self.context];
    return self;
}
- (void)resizeSubviewsWithOldSize:(NSSize)oldSize {
    [super resizeSubviewsWithOldSize:oldSize];
    if (!self.heading) return;
    CGFloat width = MAX(1, MIN(self.cardWidth, self.bounds.size.width - 48));
    CGFloat availableHeight = MAX(1, self.bounds.size.height - 48);
    self.scroll.frame = NSMakeRect((self.bounds.size.width - width) / 2, 24, width, availableHeight);
    CGFloat innerWidth = width - 56, y = 28;
    self.heading.font = [NSFont systemFontOfSize:24 weight:NSFontWeightSemibold];
    CGFloat headingHeight = MAX(30,
        ceil([self.heading.cell cellSizeForBounds:NSMakeRect(0, 0, innerWidth, CGFLOAT_MAX)].height));
    self.heading.frame = NSMakeRect(28, y, innerWidth, headingHeight);
    y += headingHeight + 8;
    CGFloat contextHeight = QSTextHeight(self.context.stringValue, innerWidth, 15.2);
    self.context.frame = NSMakeRect(28, y, innerWidth, contextHeight);
    y += contextHeight + 20;
    CGFloat height = [self layoutContentAtY:y inset:28 width:innerWidth compact:innerWidth <= 450];
    CGFloat visibleHeight = MIN(height, availableHeight);
    self.scroll.frame = NSMakeRect((self.bounds.size.width - width) / 2,
        (self.bounds.size.height - visibleHeight) / 2, width, visibleHeight);
    self.canvas.frame = NSMakeRect(0, 0, width, height);
    self.body.frame = self.canvas.bounds;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    (void)inset; (void)width; (void)compact;
    return y;
}
@end

static NSString *const QSRecoveryTitle = @"Show recovery seed";

// Keep the recovery pane aligned with the wallet workspace underneath it.
@interface QSRecoveryOverlay : QSNativeOverlay
@property(nonatomic, strong) NSView *workspaceBar;
@property(nonatomic, strong) NSTextField *breadcrumb;
@property(nonatomic, strong) NSView *barDivider;
@property(nonatomic, strong) NSTextField *heading;
@property(nonatomic, strong) NSTextField *addressLabel;
@property(nonatomic, strong) NSTextField *publicAddress;
@property(nonatomic, strong) NSButton *back;
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner config:(NSDictionary *)config;
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width;
@end

@implementation QSRecoveryOverlay
- (instancetype)initWithParent:(NSWindow *)parent owner:(id)owner config:(NSDictionary *)config {
    NSString *accountName = config[@"accountName"];
    NSString *publicAddress = config[@"publicAddress"];
    if (![accountName isKindOfClass:NSString.class] || ![publicAddress isKindOfClass:NSString.class]) return nil;
    self = [super initWithParent:parent owner:owner height:0];
    if (!self) return nil;
    self.layer.backgroundColor = NSColor.clearColor.CGColor;
    self.scroll.autoresizingMask = NSViewNotSizable;
    self.scroll.hasHorizontalScroller = NO;
    self.scroll.scrollerStyle = NSScrollerStyleOverlay;
    self.scroll.drawsBackground = YES;
    self.scroll.backgroundColor = QSColor(0x1b1f23);
    self.scroll.clipsToBounds = YES;
    self.scroll.automaticallyAdjustsContentInsets = NO;
    self.workspaceBar = [[QSDialogView alloc] initWithFrame:NSZeroRect];
    self.workspaceBar.wantsLayer = YES;
    self.workspaceBar.layer.backgroundColor = QSColor(0x1b1f23).CGColor;
    self.breadcrumb = QSText(@"", NSZeroRect, 13, QSColor(0x9aa4ae));
    self.breadcrumb.selectable = NO;
    self.breadcrumb.maximumNumberOfLines = 1;
    self.breadcrumb.lineBreakMode = NSLineBreakByTruncatingTail;
    NSMutableAttributedString *location = [[NSMutableAttributedString alloc] initWithString:@"Wallets  /  " attributes:@{
        NSForegroundColorAttributeName: QSColor(0x9aa4ae), NSFontAttributeName: self.breadcrumb.font
    }];
    [location appendAttributedString:[[NSAttributedString alloc] initWithString:QSRecoveryTitle attributes:@{
        NSForegroundColorAttributeName: QSColor(0xf8f9fa),
        NSFontAttributeName: [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold]
    }]];
    self.breadcrumb.attributedStringValue = location;
    self.barDivider = [[NSView alloc] initWithFrame:NSZeroRect];
    self.barDivider.wantsLayer = YES;
    self.barDivider.layer.backgroundColor = QSColor(0x2b2f33).CGColor;
    [self.workspaceBar addSubview:self.breadcrumb];
    [self.workspaceBar addSubview:self.barDivider];
    [self addSubview:self.workspaceBar positioned:NSWindowAbove relativeTo:self.scroll];
    self.back = QSButton(@"←", NSZeroRect, owner, @selector(cancel:), NO, NO);
    self.back.layer.backgroundColor = QSColor(0x24282c).CGColor;
    self.back.layer.cornerRadius = 6;
    self.back.layer.borderWidth = 0;
    self.back.attributedTitle = [[NSAttributedString alloc] initWithString:@"←" attributes:@{
        NSForegroundColorAttributeName: QSColor(0xe6ecf1), NSFontAttributeName: [NSFont systemFontOfSize:18]
    }];
    self.back.toolTip = @"Back to Wallets";
    self.back.accessibilityLabel = @"Back to Wallets";
    self.heading = QSText(QSRecoveryTitle, NSZeroRect, 20, QSColor(0xf8f9fa));
    self.heading.font = [NSFont systemFontOfSize:20 weight:NSFontWeightSemibold];
    self.heading.lineBreakMode = NSLineBreakByWordWrapping;
    self.heading.selectable = NO;
    NSMutableAttributedString *heading = [[NSMutableAttributedString alloc]
        initWithString:[QSRecoveryTitle stringByAppendingString:@" for "] attributes:@{
            NSForegroundColorAttributeName: QSColor(0xf8f9fa), NSFontAttributeName: self.heading.font
        }];
    [heading appendAttributedString:[[NSAttributedString alloc] initWithString:accountName attributes:@{
        NSForegroundColorAttributeName: QSColor(0x66f6ff), NSFontAttributeName: self.heading.font
    }]];
    self.heading.attributedStringValue = heading;
    self.addressLabel = QSText(@"Public address", NSZeroRect, 12, QSColor(0x9aa4ae));
    self.addressLabel.selectable = NO;
    self.publicAddress = [NSTextField labelWithString:publicAddress];
    self.publicAddress.font = [NSFont fontWithName:@"Menlo" size:11.5];
    self.publicAddress.textColor = QSColor(0xadb5bd);
    self.publicAddress.lineBreakMode = NSLineBreakByTruncatingMiddle;
    self.publicAddress.toolTip = publicAddress;
    self.publicAddress.selectable = NO;
    for (NSView *view in @[self.back, self.heading, self.addressLabel, self.publicAddress])
        [self.body addSubview:view];
    return self;
}
- (void)resizeSubviewsWithOldSize:(NSSize)oldSize {
    [super resizeSubviewsWithOldSize:oldSize];
    if (!self.heading || !self.window) return;
    // Match wallet.css breakpoints, sidebar, workspace bar and main-inner insets.
    NSRect client = NSIntersectionRect(self.bounds, [self convertRect:self.window.contentLayoutRect fromView:nil]);
    CGFloat windowWidth = NSWidth(client);
    CGFloat sidebar = windowWidth <= 420 ? 0 : windowWidth <= 650 ? 164 :
        MIN(276, MAX(220, windowWidth * 0.22));
    CGFloat paneWidth = windowWidth - sidebar;
    CGFloat padding = windowWidth <= 650 ? 16 : windowWidth <= 900 ? 26 : 44;
    CGFloat innerWidth = MAX(1, MIN(920, paneWidth - 2 * padding));
    CGFloat x = (paneWidth - innerWidth) / 2;
    CGFloat y = windowWidth <= 650 ? 24 : 32;
    CGFloat width = MIN(420, innerWidth);
    CGFloat paneX = NSMinX(client) + sidebar;
    CGFloat barHeight = 54;
    CGFloat barInset = windowWidth <= 650 ? 16 : 24;
    self.workspaceBar.frame = NSMakeRect(paneX, NSMinY(client), paneWidth, barHeight);
    self.breadcrumb.frame = NSMakeRect(barInset, 18, MAX(0, paneWidth - 2 * barInset), 18);
    self.barDivider.frame = NSMakeRect(0, barHeight - 1, paneWidth, 1);
    self.scroll.frame = NSMakeRect(paneX, NSMinY(client) + barHeight, paneWidth, MAX(0, NSHeight(client) - barHeight));
    BOOL inlineBack = windowWidth <= 900;
    CGFloat headingX = inlineBack ? x + 40 : x;
    self.back.frame = NSMakeRect(inlineBack ? x : x - 40, y, 30, 30);
    CGFloat headingWidth = MAX(1, width - (headingX - x));
    CGFloat headingHeight = MAX(30,
        ceil([self.heading.cell cellSizeForBounds:NSMakeRect(0, 0, headingWidth, CGFLOAT_MAX)].height));
    self.heading.frame = NSMakeRect(headingX, y + 3, headingWidth, headingHeight - 3);
    y += headingHeight + 10;
    CGFloat labelWidth = ceil(self.addressLabel.cell.cellSize.width);
    CGFloat addressOffset = labelWidth + 10;
    self.addressLabel.frame = NSMakeRect(x, y, labelWidth, 18);
    self.publicAddress.frame = NSMakeRect(x + addressOffset, y, MIN(128, MAX(0, width - addressOffset)), 18);
    y += 40;
    CGFloat height = [self layoutContentAtY:y inset:x width:width] + padding;
    self.canvas.frame = NSMakeRect(0, 0, paneWidth, MAX(height, self.scroll.contentSize.height));
    self.body.frame = self.canvas.bounds;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width {
    (void)inset; (void)width;
    return y;
}
@end

static NSButton *QSWorkspacePrimaryButton(NSString *title, id target, SEL action) {
    NSButton *button = QSButton(title, NSZeroRect, target, action, YES, NO);
    button.layer.backgroundColor = QSColor(0x45e0eb).CGColor;
    button.layer.cornerRadius = 8;
    button.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSForegroundColorAttributeName: QSColor(0x0b1318),
        NSFontAttributeName: [NSFont systemFontOfSize:13.5 weight:NSFontWeightSemibold]
    }];
    return button;
}

@interface QSRecoveryPasswordOverlay : QSRecoveryOverlay
@property(nonatomic, strong) NSTextField *label;
@property(nonatomic, strong) NSButton *confirm;
@end

@implementation QSRecoveryPasswordOverlay
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSecurityDialog *)owner config:(NSDictionary *)config {
    self = [super initWithParent:parent owner:owner config:config];
    if (!self) return nil;
    self.label = QSText(@"Password", NSZeroRect, 12.5, QSColor(0xced4da));
    self.label.selectable = NO;
    QSPasswordField *field = QSMakePasswordField(owner, YES);
    field.accessibilityLabel = @"Password";
    self.confirm = QSWorkspacePrimaryButton(@"Continue", owner, @selector(accept:));
    for (NSView *view in @[self.label, field, self.confirm]) [self.body addSubview:view];
    return self;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width {
    QSSecurityDialog *dialog = self.owner;
    self.label.frame = NSMakeRect(inset, y, width, 16);
    dialog.password.frame = NSMakeRect(inset, y + 23, width, 42);
    self.confirm.frame = NSMakeRect(inset, y + 83, MIN(100, width), 42);
    return NSMaxY(self.confirm.frame);
}
@end


@interface QSPasswordOverlay : QSCardOverlay
@property(nonatomic, strong) NSTextField *label;
@property(nonatomic, strong) NSButton *confirm;
@property(nonatomic, strong) NSButton *cancel;
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSecurityDialog *)owner config:(NSDictionary *)config;
@end

@implementation QSPasswordOverlay
- (CGFloat)cardWidth { return 500; }
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSecurityDialog *)owner config:(NSDictionary *)config {
    self = [super initWithParent:parent owner:owner config:config];
    if (!self) return nil;
    self.label = QSText(@"Password", NSZeroRect, 13, QSColor(0xcbd1d5));
    [self.body addSubview:self.label];
    [self.body addSubview:QSMakePasswordField(owner, NO)];
    self.confirm = QSPrimaryButton(@"Continue", owner, @selector(accept:));
    [self.body addSubview:self.confirm];
    self.cancel = QSTextButton(@"Cancel", owner, @selector(cancel:), 15.2);
    self.cancel.keyEquivalent = @"\e";
    [self.body addSubview:self.cancel];
    return self;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    (void)compact;
    QSSecurityDialog *dialog = self.owner;
    self.label.frame = NSMakeRect(inset, y, width, 18);
    dialog.password.frame = NSMakeRect(inset, y + 27, width, 48);
    return QSCardActions(self.cancel, self.confirm, inset, y + 95, width) + 28;
}
@end
static NSString *QSReviewContract(id index) {
    NSDictionary *names = @{@"1":@"QX", @"2":@"Quottery", @"4":@"QUtil", @"10":@"QVault", @"11":@"MSVAULT", @"12":@"QBay", @"13":@"QSWAP", @"14":@"Nostromo", @"18":@"QIP", @"19":@"QRaffle", @"24":@"Pulse", @"26":@"QUsino", @"27":@"Escrow", @"30":@"QTreat"};
    NSString *number = [index description], *name = names[number];
    return name ? [NSString stringWithFormat:@"%@ (#%@)", name, number] : [@"Contract #" stringByAppendingString:number];
}

static NSView *QSReviewDivider(NSView *parent) {
    NSView *divider = [[NSView alloc] initWithFrame:NSZeroRect];
    divider.wantsLayer = YES;
    divider.layer.backgroundColor = [NSColor colorWithWhite:1 alpha:0.12].CGColor;
    [parent addSubview:divider];
    return divider;
}

// Transaction cards show action terms; wallet removal screens retain their full review.
@interface QSReviewOverlay : QSCardOverlay
@property(nonatomic, strong) QSDialogView *details;
@property(nonatomic, strong) NSTextField *kind;
@property(nonatomic, strong) NSArray<NSTextField *> *labels;
@property(nonatomic, strong) NSArray<NSTextField *> *values;
@property(nonatomic, strong) QSDialogView *summary;
@property(nonatomic, strong) QSDialogView *shell;
@property(nonatomic, strong) NSView *headerDivider;
@property(nonatomic, strong) NSView *summaryDivider;
@property(nonatomic, strong) NSView *footerDivider;
@property(nonatomic) NSUInteger summaryDividerIndex;
@property(nonatomic, strong) NSTextField *pair;
@property(nonatomic, strong) NSTextField *side;
@property(nonatomic, strong) NSArray<NSTextField *> *summaryLabels;
@property(nonatomic, strong) NSArray<NSTextField *> *summaryValues;
@property(nonatomic, strong) NSButton *confirm;
@property(nonatomic, strong) NSButton *cancel;
@property(nonatomic, strong) NSButton *close;
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSecurityDialog *)owner config:(NSDictionary *)config;
@end

@implementation QSReviewOverlay
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSecurityDialog *)owner config:(NSDictionary *)config {
    self = [super initWithParent:parent owner:owner config:config];
    if (!self) return nil;
    if (!self.transactionPresentation) {
        self.details = [[QSDialogView alloc] initWithFrame:NSZeroRect];
        QSCard(self.details);
        [self.body addSubview:self.details];
        self.kind = QSText(config[@"kind"], NSZeroRect, 14, QSColor(0xf8f9fa));
        self.kind.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
        [self.details addSubview:self.kind];
        NSMutableArray *labels = [NSMutableArray array], *values = [NSMutableArray array];
        for (NSDictionary *field in config[@"fields"]) {
            NSTextField *label = QSText(field[@"label"], NSZeroRect, 12, QSColor(0xa6b9ce));
            NSTextField *value = QSText(field[@"value"], NSZeroRect, 13, QSColor(0xf8f9fa));
            [self.details addSubview:label];
            [self.details addSubview:value];
            [labels addObject:label];
            [values addObject:value];
        }
        self.labels = labels;
        self.values = values;
    }
    NSString *kind = config[@"kind"];
    BOOL cancellingOrder = [kind isEqualToString:@"Cancel bid order"] || [kind isEqualToString:@"Cancel ask order"];
    BOOL buy = [kind isEqualToString:@"Place bid order"] || (self.transactionPresentation && [kind isEqualToString:@"Cancel bid order"]);
    BOOL sell = [kind isEqualToString:@"Place ask order"] || (self.transactionPresentation && [kind isEqualToString:@"Cancel ask order"]);
    NSString *asset = nil;
    NSString *confirmTitle = nil;
    if (self.transactionPresentation) {
        // These strings come only from Rust's immutable transaction decoder.
        NSMutableDictionary *terms = [NSMutableDictionary dictionary];
        for (NSDictionary *field in config[@"fields"]) terms[field[@"label"]] = field[@"value"];
        NSNumberFormatter *format = [[NSNumberFormatter alloc] init];
        format.locale = [[NSLocale alloc] initWithLocaleIdentifier:@"en_US_POSIX"];
        format.numberStyle = NSNumberFormatterDecimalStyle;
        format.usesGroupingSeparator = YES;
        format.maximumFractionDigits = 0;
        asset = terms[@"Asset"];
        NSString *(^quantity)(NSString *, NSString *) = ^NSString *(NSString *key, NSString *symbol) {
            return [NSString stringWithFormat:@"%@%@%@", [format stringFromNumber:[NSDecimalNumber decimalNumberWithString:terms[key]]], symbol.length ? @" " : @"", symbol];
        };
        NSMutableArray *rowNames = [NSMutableArray array], *rowValues = [NSMutableArray array];
        void (^row)(NSString *, NSString *) = ^(NSString *label, NSString *value) {
            [rowNames addObject:label]; [rowValues addObject:value];
        };
        void (^number)(NSString *, NSString *, NSString *) = ^(NSString *label, NSString *key, NSString *symbol) {
            row(label, quantity(key, symbol));
        };
        NSString *headline = kind;
        BOOL attachedAmountShown = NO;
        if (buy || sell) {
            NSDecimalNumber *price = [NSDecimalNumber decimalNumberWithString:terms[@"Price per share (QU)"]];
            NSDecimalNumber *shares = [NSDecimalNumber decimalNumberWithString:terms[@"Shares"]];
            NSDecimalNumber *total = [price decimalNumberByMultiplyingBy:shares];
            headline = [asset stringByAppendingString:@"/QUS"];
            self.heading.stringValue = buy && !cancellingOrder ? @"Confirm order" : @"Order Confirmation";
            confirmTitle = cancellingOrder ? @"Cancel order" : [NSString stringWithFormat:@"%@ %@", buy ? @"Buy" : @"Sell", asset];
            number(@"Price", @"Price per share (QU)", @"QUS");
            number(@"Quantity", @"Shares", asset);
            row(buy && !cancellingOrder ? @"Total cost" : @"Total", [[format stringFromNumber:total] stringByAppendingString:@" QUS"]);
            NSDecimalNumber *expected = buy && !cancellingOrder ? total : NSDecimalNumber.zero;
            if ([[NSDecimalNumber decimalNumberWithString:terms[@"Amount (QU)"]] compare:expected] != NSOrderedSame)
                number(@"Transaction amount", @"Amount (QU)", @"QUS");
            attachedAmountShown = YES;
        } else if ([@[@"Send QUBIC", @"Transfer asset", @"Transfer NFT"] containsObject:kind]) {
            self.heading.stringValue = @"Transfer Confirmation";
            headline = @"";
            confirmTitle = @"Send";
            row(@"From", terms[@"Source"]);
            if ([kind isEqualToString:@"Send QUBIC"]) {
                row(@"To", terms[@"Destination"]);
                number(@"Amount", @"Amount (QU)", @"QUBIC");
                attachedAmountShown = YES;
            } else if ([kind isEqualToString:@"Transfer asset"]) {
                row(@"To", terms[@"Recipient"]); number(@"Amount", @"Shares", asset);
            } else {
                row(@"To", terms[@"NFT recipient"]); row(@"Amount", @"1 NFT"); row(@"NFT ID", terms[@"NFT ID"]);
            }
        } else if ([kind hasPrefix:@"Swap "]) {
            self.heading.stringValue = @"Swap Confirmation";
            confirmTitle = @"Swap";
            BOOL fromQu = [kind isEqualToString:@"Swap exact QU for assets"] || [kind isEqualToString:@"Swap QU for exact assets"];
            headline = [NSString stringWithFormat:@"%@ → %@", fromQu ? @"QUS" : asset, fromQu ? asset : @"QUS"];
            if (fromQu) {
                number([kind isEqualToString:@"Swap exact QU for assets"] ? @"QU sent (including execution fee)" : @"Max QU sent (including execution fee)", @"Amount (QU)", @"QUS");
                number([kind isEqualToString:@"Swap exact QU for assets"] ? @"Min. received" : @"You receive", [kind isEqualToString:@"Swap exact QU for assets"] ? @"Minimum assets received" : @"Exact assets received", asset);
                attachedAmountShown = YES;
            } else {
                BOOL exactAssets = [kind isEqualToString:@"Swap exact assets for QU"];
                number(exactAssets ? @"You pay" : @"Max. sold", exactAssets ? @"Assets sent" : @"Maximum assets sent", asset);
                number(exactAssets ? @"Min. received" : @"You receive", exactAssets ? @"Minimum QU received" : @"Exact QU received", @"QUS");
            }
        } else if ([kind isEqualToString:@"Add liquidity"] || [kind isEqualToString:@"Remove liquidity"]) {
            BOOL add = [kind isEqualToString:@"Add liquidity"];
            self.heading.stringValue = add ? @"Add Liquidity" : @"Remove Liquidity";
            headline = [asset stringByAppendingString:@"/QUS"];
            confirmTitle = add ? [@"Add " stringByAppendingString:asset] : @"Remove";
            if (add) {
                number(@"QU sent (including execution fee)", @"Amount (QU)", @"QUS"); attachedAmountShown = YES;
                number(@"Asset deposit", @"Asset deposit", asset);
                number(@"Min. QUS", @"Minimum QU deposit", @"QUS");
                number([@"Min. " stringByAppendingString:asset], @"Minimum asset deposit", asset);
            } else {
                number(@"LP to burn", @"Liquidity shares burned", @"LP");
                number(@"Min. QUS", @"Minimum QU received", @"QUS");
                number([@"Min. " stringByAppendingString:asset], @"Minimum assets received", asset);
            }
        } else if ([kind isEqualToString:@"Transfer management rights"]) {
            self.heading.stringValue = @"Move asset";
            BOOL pulse = terms[@"QHEART shares"] != nil;
            asset = pulse ? @"QHEART" : asset; headline = @""; confirmTitle = [@"Move " stringByAppendingString:asset];
            row(@"Asset", asset);
            row(@"From", QSReviewContract(config[@"contractIndex"]));
            row(@"To", QSReviewContract(terms[@"New managing contract"]));
            number(@"Amount", pulse ? @"QHEART shares" : @"Shares", asset);
        } else if ([kind isEqualToString:@"IPO bid"]) {
            self.heading.stringValue = @"Place bid";
            confirmTitle = @"Place bid";
            number(@"Maximum price per share", @"IPO bid price (QU)", @"QUBIC"); number(@"Number of shares", @"IPO shares", @"");
            NSDecimalNumber *cost = [[NSDecimalNumber decimalNumberWithString:terms[@"IPO bid price (QU)"]] decimalNumberByMultiplyingBy:[NSDecimalNumber decimalNumberWithString:terms[@"IPO shares"]]];
            row(@"Cost", [[format stringFromNumber:cost] stringByAppendingString:@" QUBIC"]);
            if (![terms[@"Amount (QU)"] isEqualToString:@"0"])
                number(@"Transaction amount", @"Amount (QU)", @"QUBIC");
            attachedAmountShown = YES;
        } else if ([kind isEqualToString:@"Create QSwap pool"]) {
            self.heading.stringValue = @"Create Pool";
            headline = [asset stringByAppendingString:@"/QUS"]; confirmTitle = @"Create pool";
            row(@"Asset", asset); row(@"Issuer", terms[@"Asset issuer"]);
            number(@"Total creation fee", @"Amount (QU)", @"QUBIC"); attachedAmountShown = YES;
        } else if ([kind isEqualToString:@"Issue asset"]) {
            self.heading.stringValue = @"Review the permanent record";
            headline = terms[@"Asset name"]; confirmTitle = [@"Issue " stringByAppendingString:headline];
            row(@"Symbol", headline); row(@"Issued by", terms[@"Source"]); number(@"Total shares", @"Issued units", @"");
            row(@"Decimal places", terms[@"Decimal places"]); row(@"Managing contract", @"QX (#1)");
            number(@"Network issuance fee", @"Amount (QU)", @"QUBIC"); attachedAmountShown = YES;
        } else if ([kind containsString:@"Escrow offer"]) {
            BOOL creating = [kind isEqualToString:@"Create Escrow offer"];
            BOOL accepting = [kind isEqualToString:@"Accept Escrow offer"];
            self.heading.stringValue = creating ? @"Review offer" : [NSString stringWithFormat:@"%@ offer #%@%@", accepting ? @"Accept" : [kind isEqualToString:@"Cancel Escrow offer"] ? @"Cancel" : @"Make", terms[@"Deal index"], [kind isEqualToString:@"Make Escrow offer public"] ? @" public" : @""];
            headline = @"";
            confirmTitle = creating ? @"Create offer" : accepting ? @"Proceed" : [kind isEqualToString:@"Cancel Escrow offer"] ? @"Cancel offer" : @"Make public";
            if (creating) {
                NSString *recipient = terms[@"Acceptor (zero identity means public)"];
                BOOL public = [recipient isEqualToString:@"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB"];
                headline = public ? @"Public Escrow offer" : @"Private Escrow offer";
                for (NSString *side in @[@"Requested", @"Provided"]) {
                    NSMutableArray *amounts = [NSMutableArray arrayWithObject:quantity([side stringByAppendingString:@" QU"], @"QUBIC")];
                    NSUInteger count = [terms[[side stringByAppendingString:@" assets"]] integerValue];
                    for (NSUInteger index = 1; index <= count; index++) {
                        NSString *key = [NSString stringWithFormat:@"%@ asset %lu", side, (unsigned long)index];
                        [amounts addObject:quantity([key stringByAppendingString:@" units"], terms[key])];
                    }
                    row([side isEqualToString:@"Requested"] ? @"You receive" : @"You provide", [amounts componentsJoinedByString:@"\n"]);
                }
                if (!public) row(@"Recipient", recipient);
            } else {
                for (NSDictionary *field in config[@"fields"]) {
                    NSString *label = field[@"label"];
                    if (([label hasPrefix:@"You provide "] || [label hasPrefix:@"You receive "] || [label hasPrefix:@"Offer provides "] || [label hasPrefix:@"Offer requests "]) && ![label hasSuffix:@" issuer"])
                        row([label stringByReplacingOccurrencesOfString:@" (raw units)" withString:@""], field[@"value"]);
                    else if ([label isEqualToString:@"Offer maker"] || [label isEqualToString:@"Offer recipient"] || [label containsString:@"fee"])
                        row(label, field[@"value"]);
                }
            }
        }
        if (!attachedAmountShown && ![terms[@"Amount (QU)"] isEqualToString:@"0"]) {
            NSString *label = [kind isEqualToString:@"Transfer asset"] || [kind isEqualToString:@"Transfer management rights"] ? @"Fee" :
                [kind containsString:@"Escrow offer"] ? @"QU sent (trade amount and fees)" : @"Transaction amount";
            number(label, @"Amount (QU)", @"QUBIC");
        }
        self.summary = [[QSDialogView alloc] initWithFrame:NSZeroRect];
        [self.body addSubview:self.summary];
        self.summaryDividerIndex = [rowNames indexOfObject:buy && !cancellingOrder ? @"Total cost" : @"Total"];
        if (self.summaryDividerIndex == NSNotFound)
            self.summaryDividerIndex = [rowNames indexOfObject:@"Amount"];
        if (self.summaryDividerIndex == NSNotFound)
            self.summaryDividerIndex = [rowNames indexOfObject:@"QU sent (trade amount and fees)"];
        if (self.summaryDividerIndex != NSNotFound) self.summaryDivider = QSReviewDivider(self.summary);
        self.pair = QSText(headline, NSZeroRect, 14, QSColor(0xf8f9fa));
        self.pair.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
        self.pair.hidden = headline.length == 0;
        [self.summary addSubview:self.pair];
        if (buy || sell) {
            self.side = QSText(buy ? @"BUY" : @"SELL", NSZeroRect, 12, QSColor(buy ? 0x28a745 : 0xff6b6b));
            self.side.font = [NSFont systemFontOfSize:12 weight:NSFontWeightSemibold];
            self.side.alignment = NSTextAlignmentCenter;
            QSDialogView *badge = [[QSDialogView alloc] initWithFrame:NSZeroRect];
            badge.wantsLayer = YES;
            badge.layer.cornerRadius = 12;
            badge.layer.backgroundColor = [self.side.textColor colorWithAlphaComponent:0.2].CGColor;
            [badge addSubview:self.side];
            [self.summary addSubview:badge];
        }
        NSMutableArray *summaryLabels = [NSMutableArray array], *summaryValues = [NSMutableArray array];
        for (NSUInteger index = 0; index < rowNames.count; index++) {
            BOOL emphasized = index == self.summaryDividerIndex || [rowNames[index] isEqualToString:@"Transaction amount"];
            NSTextField *label = QSText(rowNames[index], NSZeroRect, 14, QSColor(emphasized ? 0xf8f9fa : 0xadb5bd));
            label.lineBreakMode = NSLineBreakByWordWrapping;
            NSTextField *value = QSText(rowValues[index], NSZeroRect, 14, QSColor(0xf8f9fa));
            if ([value.stringValue rangeOfCharacterFromSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].location != NSNotFound)
                value.lineBreakMode = NSLineBreakByWordWrapping;
            value.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
            if (emphasized) label.font = value.font;
            value.alignment = NSTextAlignmentRight;
            [self.summary addSubview:label]; [self.summary addSubview:value];
            [summaryLabels addObject:label]; [summaryValues addObject:value];
        }
        self.summaryLabels = summaryLabels; self.summaryValues = summaryValues;
    }
    if (self.summary) {
        BOOL titleCase = buy && !cancellingOrder;
        self.cancel = QSButton(titleCase ? @"Cancel" : @"CANCEL", NSZeroRect, owner, @selector(cancel:), NO, NO);
        self.confirm = QSButton(titleCase ? confirmTitle : confirmTitle.uppercaseString, NSZeroRect, owner, @selector(accept:), YES, NO);
    } else {
        self.cancel = QSTextButton(@"Cancel", owner, @selector(cancel:), 15.2);
        self.confirm = QSPrimaryButton(@"Confirm", owner, @selector(accept:));
        self.confirm.layer.backgroundColor = QSColor(0xff6b6b).CGColor;
    }
    self.cancel.keyEquivalent = @"\e";
    owner.error = QSText(@"", NSZeroRect, 12, QSColor(0xffb5b5));
    for (NSView *view in @[self.cancel, self.confirm, owner.error]) [self.body addSubview:view];
    if (self.transactionPresentation) {
        self.context.hidden = YES;
        self.headerDivider = QSReviewDivider(self.body);
        if ((!buy && !sell) || cancellingOrder) self.footerDivider = QSReviewDivider(self.body);
        self.shell = [[QSDialogView alloc] initWithFrame:NSZeroRect];
        self.shell.wantsLayer = YES;
        self.shell.layer.backgroundColor = QSColor(0x1f2429).CGColor;
        self.shell.layer.cornerRadius = 16;
        self.shell.layer.borderColor = [NSColor colorWithWhite:1 alpha:0.06].CGColor;
        self.shell.layer.borderWidth = 1;
        self.shell.layer.shadowColor = QSColor(0x060a12).CGColor;
        self.shell.layer.shadowOpacity = 0.42;
        self.shell.layer.shadowRadius = 24;
        self.shell.layer.shadowOffset = NSMakeSize(0, -20);
        [self addSubview:self.shell];
        [self.shell addSubview:self.scroll];
        self.scroll.drawsBackground = NO;
        self.scroll.layer.backgroundColor = NSColor.clearColor.CGColor;
        self.scroll.layer.borderWidth = 0;
        self.scroll.layer.cornerRadius = 16;
        self.layer.backgroundColor = [NSColor colorWithSRGBRed:8.0 / 255 green:14.0 / 255 blue:24.0 / 255 alpha:0.74].CGColor;
        self.close = QSButton(@"", NSZeroRect, owner, @selector(cancel:), NO, NO);
        self.close.accessibilityLabel = @"Close";
        self.close.layer.cornerRadius = 12;
        self.close.layer.backgroundColor = QSColor(0x252b30).CGColor;
        self.close.layer.borderColor = [QSColor(0x66f6ff) colorWithAlphaComponent:0.42].CGColor;
        self.close.image = [NSImage imageWithSize:NSMakeSize(16, 16) flipped:YES drawingHandler:^BOOL(NSRect rect) {
            (void)rect;
            [QSColor(0xaaf7fb) setStroke];
            NSBezierPath *cross = [NSBezierPath bezierPath];
            cross.lineWidth = 1.8;
            cross.lineCapStyle = NSLineCapStyleRound;
            [cross moveToPoint:NSMakePoint(4, 4)]; [cross lineToPoint:NSMakePoint(12, 12)];
            [cross moveToPoint:NSMakePoint(12, 4)]; [cross lineToPoint:NSMakePoint(4, 12)];
            [cross stroke];
            return YES;
        }];
        [self.body addSubview:self.close];
        for (NSButton *button in @[self.cancel, self.confirm]) {
            button.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
            button.layer.cornerRadius = 23;
            button.attributedTitle = [[NSAttributedString alloc] initWithString:button.title attributes:@{
                NSForegroundColorAttributeName: QSColor(0xf8f9fa), NSFontAttributeName: button.font
            }];
        }
        self.cancel.layer.backgroundColor = NSColor.clearColor.CGColor;
        self.cancel.layer.borderColor = [NSColor colorWithWhite:1 alpha:0.2].CGColor;
        self.confirm.layer.backgroundColor = QSColor(buy ? 0x28a745 : 0xff6b6b).CGColor;
        self.confirm.image = nil;
        self.confirm.alignment = NSTextAlignmentCenter;
    }
    return self;
}
- (void)resizeSubviewsWithOldSize:(NSSize)oldSize {
    if (!self.transactionPresentation) {
        [super resizeSubviewsWithOldSize:oldSize];
        return;
    }
    CGFloat width = MAX(1, MIN(448, self.bounds.size.width - 48));
    CGFloat availableHeight = MAX(1, self.bounds.size.height - 48);
    CGFloat inset = width < 360 ? 20 : 24;
    CGFloat innerWidth = MAX(1, width - 2 * inset);
    CGFloat titleWidth = MAX(1, innerWidth - 38);
    self.heading.font = [NSFont systemFontOfSize:width < 360 ? 22 : 24 weight:NSFontWeightSemibold];
    CGFloat titleHeight = ceil([self.heading.cell cellSizeForBounds:NSMakeRect(0, 0, titleWidth, CGFLOAT_MAX)].height);
    CGFloat headerHeight = MAX(26, titleHeight);
    self.heading.frame = NSMakeRect(inset, 24 + (headerHeight - titleHeight) / 2, titleWidth, titleHeight);
    self.close.frame = NSMakeRect(width - inset - 26, 24 + (headerHeight - 26) / 2, 26, 26);
    CGFloat dividerY = 24 + headerHeight + 16;
    self.headerDivider.frame = NSMakeRect(inset, dividerY, innerWidth, 1);
    CGFloat height = [self layoutContentAtY:dividerY + 21 inset:inset width:innerWidth compact:NO];
    CGFloat visibleHeight = MIN(height, availableHeight);
    self.shell.frame = NSMakeRect((self.bounds.size.width - width) / 2,
        (self.bounds.size.height - visibleHeight) / 2, width, visibleHeight);
    self.scroll.frame = self.shell.bounds;
    self.canvas.frame = NSMakeRect(0, 0, width, height);
    self.body.frame = self.canvas.bounds;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    if (self.transactionPresentation) {
        CGFloat rowY = 0;
        if (!self.pair.hidden) {
            CGFloat badgeWidth = self.side ? ceil([self.side.stringValue sizeWithAttributes:@{NSFontAttributeName:self.side.font}].width) + 24 : 0;
            CGFloat pairWidth = MAX(1, width - (self.side ? badgeWidth + 12 : 0));
            CGFloat pairHeight = ceil([self.pair.cell cellSizeForBounds:NSMakeRect(0, 0, pairWidth, CGFLOAT_MAX)].height);
            CGFloat headingHeight = MAX(pairHeight, self.side ? 24 : 0);
            self.pair.frame = NSMakeRect(0, (headingHeight - pairHeight) / 2, pairWidth, pairHeight);
            if (self.side) {
                self.side.superview.frame = NSMakeRect(width - badgeWidth, (headingHeight - 24) / 2, badgeWidth, 24);
                CGFloat textHeight = ceil([self.side.cell cellSizeForBounds:NSMakeRect(0, 0, badgeWidth, CGFLOAT_MAX)].height);
                self.side.frame = NSMakeRect(0, floor((24 - textHeight) / 2), badgeWidth, textHeight);
            }
            rowY = headingHeight + 20;
        }
        for (NSUInteger index = 0; index < self.summaryLabels.count; index++) {
            if (index > 0) rowY += 16;
            if (index == self.summaryDividerIndex) {
                self.summaryDivider.frame = NSMakeRect(0, rowY, width, 1);
                rowY += 17;
            }
            NSTextField *label = self.summaryLabels[index], *value = self.summaryValues[index];
            CGFloat labelWidth = MIN(MAX(52, ceil([label.cell cellSizeForBounds:NSMakeRect(0, 0, width, CGFLOAT_MAX)].width)), width * 0.5);
            CGFloat valueWidth = MAX(1, width - labelWidth - 16);
            CGFloat labelHeight = ceil([label.cell cellSizeForBounds:NSMakeRect(0, 0, labelWidth, CGFLOAT_MAX)].height);
            CGFloat valueHeight = ceil([value.cell cellSizeForBounds:NSMakeRect(0, 0, valueWidth, CGFLOAT_MAX)].height);
            CGFloat height = MAX(20, MAX(labelHeight, valueHeight));
            label.frame = NSMakeRect(0, rowY + (height - labelHeight) / 2, labelWidth, labelHeight);
            value.frame = NSMakeRect(labelWidth + 16, rowY + (height - valueHeight) / 2, valueWidth, valueHeight);
            rowY += height;
        }
        self.summary.frame = NSMakeRect(inset, y, width, rowY);
        y = NSMaxY(self.summary.frame) + 24;
        if (self.footerDivider) {
            self.footerDivider.frame = NSMakeRect(inset, y, width, 1);
            y += 17;
        }
        CGFloat cancelWidth = ceil([self.cancel.attributedTitle size].width) + 34;
        CGFloat confirmWidth = ceil([self.confirm.attributedTitle size].width) + 34;
        if (cancelWidth + confirmWidth + 12 > width) {
            self.cancel.frame = NSMakeRect(inset, y, width, 46);
            self.confirm.frame = NSMakeRect(inset, y + 58, width, 46);
            y += 104;
        } else {
            self.cancel.frame = NSMakeRect(inset + width - cancelWidth - confirmWidth - 12, y, cancelWidth, 46);
            self.confirm.frame = NSMakeRect(inset + width - confirmWidth, y, confirmWidth, 46);
            y += 46;
        }
        ((QSSecurityDialog *)self.owner).error.frame = NSMakeRect(inset, y + 8, width, 0);
        return y + 24;
    }
    CGFloat contentWidth = width - 32;
    CGFloat rowY = 16, kindHeight = QSTextHeight(self.kind.stringValue, contentWidth, 14);
    self.kind.frame = NSMakeRect(16, rowY, contentWidth, kindHeight);
    rowY += kindHeight + 20;
    for (NSUInteger index = 0; index < self.labels.count; index++) {
        NSTextField *label = self.labels[index], *value = self.values[index];
        BOOL stacked = compact || value.stringValue.length > 40;
        if (stacked) {
            CGFloat labelHeight = QSTextHeight(label.stringValue, contentWidth, 12);
            CGFloat valueHeight = QSTextHeight(value.stringValue, contentWidth, 13);
            label.frame = NSMakeRect(16, rowY, contentWidth, labelHeight);
            value.frame = NSMakeRect(16, rowY + labelHeight + 6, contentWidth, valueHeight);
            value.alignment = NSTextAlignmentLeft;
            rowY += labelHeight + valueHeight + 20;
        } else {
            CGFloat labelWidth = (contentWidth - 16) * .45, valueWidth = contentWidth - 16 - labelWidth;
            CGFloat height = MAX(QSTextHeight(label.stringValue, labelWidth, 12), QSTextHeight(value.stringValue, valueWidth, 13));
            label.frame = NSMakeRect(16, rowY, labelWidth, height);
            value.frame = NSMakeRect(32 + labelWidth, rowY, valueWidth, height);
            value.alignment = NSTextAlignmentRight;
            rowY += height + 16;
        }
    }
    self.details.frame = NSMakeRect(inset, y, width, rowY);
    y += rowY + 20;
    CGFloat actionsEnd = QSCardActions(self.cancel, self.confirm, inset, y, width);
    ((QSSecurityDialog *)self.owner).error.frame = NSMakeRect(inset, actionsEnd + 12, width, 40);
    return actionsEnd + 72;
}
@end


// Blocking main-thread entry point. JSON carries public context only.
int qs_security_dialog(void *parentPointer, void *backgroundPointer, const char *publicJSON,
                       QSPasswordCallback callback, void *callbackContext) {
    if (![NSThread isMainThread] || !parentPointer || !publicJSON || !callback || QSActiveNativeDialog) return -1;
    @autoreleasepool {
        QSSecurityDialog *dialog = [[QSSecurityDialog alloc] init];
        NSWindow *parent = (__bridge NSWindow *)parentPointer;
        QSNativeOverlay *overlay = nil;
        @try {
            NSData *data = [NSData dataWithBytes:publicJSON length:strlen(publicJSON)];
            NSDictionary *config = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
            if (![config isKindOfClass:[NSDictionary class]]) return -1;
            BOOL transaction = [config[@"transaction"] boolValue];
            NSView *background = (__bridge NSView *)backgroundPointer;
            if (transaction && (!background || background == parent.contentView ||
                ![background isDescendantOf:parent.contentView])) return -1;
            BOOL password = [config[@"password"] boolValue];
            dialog.panel = parent;
            dialog.callback = callback;
            dialog.callbackContext = callbackContext;
            NSButton *cancel, *confirm;
            NSButton *close = nil;
            if (password && [config[@"recovery"] boolValue]) {
                QSRecoveryPasswordOverlay *recovery = [[QSRecoveryPasswordOverlay alloc] initWithParent:parent owner:dialog config:config];
                overlay = recovery;
                cancel = recovery.back;
                confirm = recovery.confirm;
            } else if (password) {
                QSPasswordOverlay *passwordView = [[QSPasswordOverlay alloc] initWithParent:parent owner:dialog config:config];
                overlay = passwordView;
                cancel = passwordView.cancel;
                confirm = passwordView.confirm;
            } else {
                QSReviewOverlay *review = [[QSReviewOverlay alloc] initWithParent:parent owner:dialog config:config];
                overlay = review;
                cancel = review.cancel;
                confirm = review.confirm;
                close = review.close;
            }
            if (!overlay) return -1;
            overlay.backgroundView = transaction ? background : nil;
            dialog.overlay = overlay;
            NSMutableArray *focus = [NSMutableArray array];
            if (dialog.password) [focus addObject:dialog.password];
            if (close) [focus addObject:close];
            [focus addObjectsFromArray:@[cancel, confirm]];
            overlay.focusViews = focus;
            overlay.initialFocus = dialog.password ?: cancel;
            QSActiveNativeDialog = dialog;
            [overlay begin];
            if (!dialog.cancelled) [NSApp runModalForWindow:parent];
        } @catch (NSException *exception) {
            dialog.result = -1;
        } @finally {
            QSActiveNativeDialog = nil;
            [dialog clearSecret];
            [overlay finish];
        }
        return dialog.result;
    }
}

#include "seed_dialog.m"
