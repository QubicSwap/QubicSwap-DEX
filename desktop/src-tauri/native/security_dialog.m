#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

typedef void (*QSPasswordCallback)(void *, const uint8_t *, size_t, int);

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
- (BOOL)handleDialogEvent:(NSEvent *)event;
@end

@implementation QSNativeOverlay
- (BOOL)isOpaque { return NO; }
- (BOOL)acceptsFirstResponder { return YES; }
- (BOOL)handleDialogEvent:(NSEvent *)event { (void)event; return NO; }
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
    NSEventMask events = NSEventMaskKeyDown | NSEventMaskLeftMouseDown | NSEventMaskRightMouseDown |
        NSEventMaskOtherMouseDown;
    self.eventMonitor = [NSEvent addLocalMonitorForEventsMatchingMask:events handler:^NSEvent *(NSEvent *event) {
        QSNativeOverlay *overlay = weakSelf;
        if (!overlay || event.window != overlay.parent) return event;
        if ([overlay handleDialogEvent:event]) return nil;
        if (event.type != NSEventTypeKeyDown) return event;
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
            // Skip a disabled control, such as approval while a QX order's status is unconfirmed.
            for (NSUInteger step = 0; step < views.count && [views[next] isKindOfClass:NSControl.class]
                 && !((NSControl *)views[next]).enabled; step++)
                next = (next + (backwards ? views.count - 1 : 1)) % views.count;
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
@property(nonatomic) int timeoutChoice;
@property(nonatomic) int result;
@property(nonatomic) BOOL cancelled;
@property(nonatomic, strong) NSNumber *promptId;
@property(nonatomic, weak) NSWindow *panel;
@property(nonatomic, weak) QSNativeOverlay *overlay;
- (void)accept:(id)sender;
- (void)cancel:(id)sender;
- (void)clearSecret;
+ (void)cancelActive:(id)sender;
@end


@implementation QSSecurityDialog
+ (void)cancelActive:(NSNumber *)promptId {
    if (![QSActiveNativeDialog isKindOfClass:self]) return;
    QSSecurityDialog *dialog = QSActiveNativeDialog;
    if (dialog.promptId == promptId || [dialog.promptId isEqualToNumber:promptId]) [dialog cancel:nil];
}
- (void)accept:(id)sender {
    (void)sender;
    if (self.cancelled) return;
    [self.password.window makeFirstResponder:nil];
    if (self.password) {
        BOOL encoded = QSWithPasswordBytes(self.password.stringValue, ^(const uint8_t *bytes, size_t length) {
            self.callback(self.callbackContext, bytes, length, self.timeoutChoice);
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

static void QSCancelSecurityDialog(NSNumber *promptId) {
    if (NSThread.isMainThread) [QSSecurityDialog cancelActive:promptId];
    else [QSSecurityDialog performSelectorOnMainThread:@selector(cancelActive:) withObject:promptId waitUntilDone:NO
        modes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode, NSEventTrackingRunLoopMode]];
}

void qs_cancel_security_dialog(void) {
    QSCancelSecurityDialog(nil);
}

void qs_cancel_transaction_dialog(uintptr_t promptId) {
    QSCancelSecurityDialog(@(promptId));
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

static NSImage *QSRightArrow(NSColor *color, CGFloat size) {
    return [NSImage imageWithSize:NSMakeSize(size, size) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        CGFloat scale = size / 20;
        [color setStroke];
        NSBezierPath *arrow = [NSBezierPath bezierPath];
        [arrow moveToPoint:NSMakePoint(3 * scale, 10 * scale)];
        [arrow lineToPoint:NSMakePoint(17 * scale, 10 * scale)];
        [arrow moveToPoint:NSMakePoint(11 * scale, 4 * scale)];
        [arrow lineToPoint:NSMakePoint(17 * scale, 10 * scale)];
        [arrow lineToPoint:NSMakePoint(11 * scale, 16 * scale)];
        arrow.lineWidth = 1.5 * scale;
        arrow.lineCapStyle = NSLineCapStyleRound;
        arrow.lineJoinStyle = NSLineJoinStyleRound;
        [arrow stroke];
        return YES;
    }];
}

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
    button.image = QSRightArrow(QSColor(0x082028), 20);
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
- (CGFloat)layoutBelowCardAtHeight:(CGFloat)height width:(CGFloat)width;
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
    CGFloat documentHeight = [self layoutBelowCardAtHeight:height width:width];
    // Keep the card centered unless the timeout picker needs the space above it.
    CGFloat visibleHeight = MIN(documentHeight, availableHeight);
    CGFloat centered = (self.bounds.size.height - MIN(height, availableHeight)) / 2;
    CGFloat top = MIN(centered, MAX(0, self.bounds.size.height - visibleHeight - 24));
    self.scroll.frame = NSMakeRect((self.bounds.size.width - width) / 2, top, width, visibleHeight);
    self.canvas.frame = NSMakeRect(0, 0, width, documentHeight);
    self.body.frame = NSMakeRect(0, 0, width, height);
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    (void)inset; (void)width; (void)compact;
    return y;
}
- (CGFloat)layoutBelowCardAtHeight:(CGFloat)height width:(CGFloat)width {
    (void)width;
    return height;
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
    NSMutableAttributedString *location = [[NSMutableAttributedString alloc] initWithString:@"Accounts  /  " attributes:@{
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
    self.back.toolTip = @"Back to Accounts";
    self.back.accessibilityLabel = @"Back to Accounts";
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


// Keep the order aligned with SIGNING_TIMEOUTS in Rust.
static NSString *const QSTimeoutLabels[] = {
    @"Each transaction", @"2 minutes", @"5 minutes", @"30 minutes", @"24 hours", @"Until sign-out",
};
static NSString *const QSTimeoutShortLabels[] = {
    @"Each transaction", @"2m", @"5m", @"30m", @"24h", @"Sign-out",
};

static NSImage *QSTimeoutIcon(NSColor *color, CGFloat size, BOOL lock, BOOL off) {
    return [NSImage imageWithSize:NSMakeSize(size, size) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        [color setStroke];
        NSBezierPath *icon = [NSBezierPath bezierPath];
        if (lock) {
            [icon appendBezierPathWithRoundedRect:NSMakeRect(4, 10, 16, 11) xRadius:2 yRadius:2];
            [icon moveToPoint:NSMakePoint(7, 10)];
            [icon lineToPoint:NSMakePoint(7, 7)];
            [icon appendBezierPathWithArcWithCenter:NSMakePoint(12, 7) radius:5
                startAngle:180 endAngle:360 clockwise:NO];
            [icon lineToPoint:NSMakePoint(17, 10)];
        } else {
            [icon appendBezierPathWithOvalInRect:NSMakeRect(3, 3, 18, 18)];
            [icon moveToPoint:NSMakePoint(12, 7)];
            [icon lineToPoint:NSMakePoint(12, 12)];
            [icon lineToPoint:NSMakePoint(15, 14)];
            if (off) {
                [icon moveToPoint:NSMakePoint(4, 4)];
                [icon lineToPoint:NSMakePoint(20, 20)];
            }
        }
        NSAffineTransform *scale = [NSAffineTransform transform];
        [scale scaleBy:size / 24];
        [icon transformUsingAffineTransform:scale];
        icon.lineWidth = 1.8 * size / 24;
        icon.lineCapStyle = NSLineCapStyleRound;
        icon.lineJoinStyle = NSLineJoinStyleRound;
        [icon stroke];
        return YES;
    }];
}

@interface QSTimeoutPopover : QSDialogView
@property(nonatomic) CGFloat anchor;
@end

@implementation QSTimeoutPopover
- (void)drawRect:(NSRect)dirtyRect {
    (void)dirtyRect;
    NSRect panel = NSInsetRect(self.bounds, .5, .5);
    panel.origin.y += 12;
    panel.size.height -= 12;
    NSBezierPath *background = [NSBezierPath bezierPathWithRoundedRect:panel xRadius:8 yRadius:8];
    [QSColor(0x131b22) setFill];
    [QSColor(0x52616e) setStroke];
    [background fill];
    [background stroke];
    NSBezierPath *pointer = [NSBezierPath bezierPath];
    [pointer moveToPoint:NSMakePoint(self.anchor - 13, 13.5)];
    [pointer lineToPoint:NSMakePoint(self.anchor, .5)];
    [pointer lineToPoint:NSMakePoint(self.anchor + 13, 13.5)];
    [pointer fill];
    [pointer stroke];
}
@end

@interface QSPasswordOverlay : QSCardOverlay
@property(nonatomic, strong) NSTextField *label;
@property(nonatomic, strong) NSButton *confirm;
@property(nonatomic, strong) NSButton *cancel;
@property(nonatomic, strong) NSButton *timeoutTrigger;
@property(nonatomic, strong) QSTimeoutPopover *timeoutPopover;
@property(nonatomic, strong) NSTextField *timeoutHeading;
@property(nonatomic, strong) NSArray<NSButton *> *timeoutOptions;
@property(nonatomic, strong) NSTextField *timeoutNote;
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
    if (self.transactionPresentation) {
        NSNumber *choice = config[@"signingTimeoutIndex"];
        NSInteger index = choice.integerValue;
        NSUInteger count = sizeof QSTimeoutLabels / sizeof *QSTimeoutLabels;
        if (![choice isKindOfClass:NSNumber.class] || index < 0 || (NSUInteger)index >= count) return nil;
        owner.timeoutChoice = (int)index;

        // The card and popover scroll together, with the popover outside the card.
        QSCard(self.body);
        self.body.layer.backgroundColor = self.scroll.layer.backgroundColor;
        self.body.layer.cornerRadius = self.scroll.layer.cornerRadius;
        self.scroll.drawsBackground = NO;
        self.scroll.layer.backgroundColor = NSColor.clearColor.CGColor;
        self.scroll.layer.borderWidth = 0;
        self.scroll.layer.cornerRadius = 0;

        self.timeoutTrigger = QSTextButton(@"", self, @selector(toggleTimeout:), 15.2);
        self.timeoutTrigger.imagePosition = NSImageLeft;
        self.timeoutTrigger.imageHugsTitle = YES;
        [self.body addSubview:self.timeoutTrigger];
        self.timeoutPopover = [[QSTimeoutPopover alloc] initWithFrame:NSZeroRect];
        self.timeoutPopover.hidden = YES;
        [self.canvas addSubview:self.timeoutPopover];

        self.timeoutHeading = QSText(@"Lock the wallet after", NSZeroRect, 16, QSColor(0xf8f9fa));
        self.timeoutHeading.font = [NSFont systemFontOfSize:16 weight:NSFontWeightSemibold];
        self.timeoutHeading.selectable = NO;
        [self.timeoutPopover addSubview:self.timeoutHeading];
        NSMutableArray *options = [NSMutableArray arrayWithCapacity:count];
        for (NSUInteger option = 0; option < count; option++) {
            NSButton *button = QSTextButton(@"", self, @selector(chooseTimeout:), 12.5);
            button.tag = (NSInteger)option;
            button.imagePosition = NSImageAbove;
            button.cell.wraps = YES;
            button.accessibilityLabel = QSTimeoutLabels[option];
            [self.timeoutPopover addSubview:button];
            [options addObject:button];
        }
        self.timeoutOptions = options;
        self.timeoutNote = QSText(@"Until sign-out disables the inactivity timer. "
            @"If the app detects a screen lock or sleep, you’ll need your wallet password to sign again.",
            NSZeroRect, 12.5, QSColor(0x9aa4ae));
        self.timeoutNote.selectable = NO;
        self.timeoutNote.lineBreakMode = NSLineBreakByWordWrapping;
        [self.timeoutPopover addSubview:self.timeoutNote];
        self.timeoutOptions.lastObject.accessibilityHelp = self.timeoutNote.stringValue;
        [self updateTimeoutSelection];
    }
    return self;
}
- (void)begin {
    [super begin];
    self.timeoutTrigger.focusRingType = NSFocusRingTypeExterior;
    for (NSButton *button in self.timeoutOptions) button.focusRingType = NSFocusRingTypeExterior;
}
- (NSArray<NSView *> *)focusViews {
    NSArray<NSView *> *views = [super focusViews];
    return self.timeoutPopover && !self.timeoutPopover.hidden ?
        [views arrayByAddingObjectsFromArray:self.timeoutOptions] : views;
}
- (void)updateTimeoutSelection {
    QSSecurityDialog *dialog = self.owner;
    NSUInteger selected = (NSUInteger)dialog.timeoutChoice;
    NSColor *accent = QSColor(0x36d8eb), *muted = QSColor(0xc2ced9);
    NSColor *triggerColor = QSColor(0xadb5bd);
    self.timeoutTrigger.attributedTitle = [[NSAttributedString alloc]
        initWithString:QSTimeoutShortLabels[selected] attributes:@{
            NSFontAttributeName: self.timeoutTrigger.font, NSForegroundColorAttributeName: triggerColor,
            NSUnderlineStyleAttributeName: @(NSUnderlineStyleSingle),
            NSUnderlineColorAttributeName: QSColor(0x6a6b6c),
        }];
    self.timeoutTrigger.image = QSTimeoutIcon(triggerColor, 24, NO, NO);
    self.timeoutTrigger.accessibilityLabel = [@"Signing lock, " stringByAppendingString:QSTimeoutLabels[selected]];
    NSMutableParagraphStyle *center = [[NSMutableParagraphStyle alloc] init];
    center.alignment = NSTextAlignmentCenter;
    for (NSButton *button in self.timeoutOptions) {
        NSUInteger index = (NSUInteger)button.tag;
        BOOL active = index == selected;
        NSColor *color = active ? accent : muted;
        // Reserve the same height for the icons above each label.
        NSString *text = index == 0 ? @"Each\ntransaction" :
            [QSTimeoutShortLabels[index] stringByAppendingString:@"\n\u00a0"];
        button.attributedTitle = [[NSAttributedString alloc] initWithString:text attributes:@{
            NSFontAttributeName: [NSFont systemFontOfSize:12.5 weight:active ? NSFontWeightSemibold : NSFontWeightRegular],
            NSForegroundColorAttributeName: color, NSParagraphStyleAttributeName: center,
        }];
        button.image = QSTimeoutIcon(color, 22, index == 0, index == self.timeoutOptions.count - 1);
        button.accessibilitySelected = active;
        button.state = active ? NSControlStateValueOn : NSControlStateValueOff;
    }
}
- (void)setTimeoutOpen:(BOOL)open restoreFocus:(BOOL)restoreFocus {
    self.timeoutPopover.hidden = !open;
    self.timeoutTrigger.accessibilityExpanded = open;
    [self resizeSubviewsWithOldSize:self.bounds.size];
    if (open) {
        [self.timeoutPopover scrollRectToVisible:self.timeoutPopover.bounds];
    } else if (restoreFocus || [[self focusedView] isDescendantOf:self.timeoutPopover]) {
        [self.timeoutTrigger scrollRectToVisible:self.timeoutTrigger.bounds];
        [self.parent makeFirstResponder:self.timeoutTrigger];
    }
}
- (void)toggleTimeout:(id)sender {
    (void)sender;
    [self setTimeoutOpen:self.timeoutPopover.hidden restoreFocus:YES];
}
- (void)chooseTimeout:(NSButton *)sender {
    ((QSSecurityDialog *)self.owner).timeoutChoice = (int)sender.tag;
    [self updateTimeoutSelection];
    [self setTimeoutOpen:NO restoreFocus:YES];
}
- (BOOL)handleDialogEvent:(NSEvent *)event {
    if (!self.timeoutPopover) return NO;
    BOOL open = !self.timeoutPopover.hidden;
    if (event.type == NSEventTypeKeyDown) {
        if (open && event.keyCode == 53) {
            [self setTimeoutOpen:NO restoreFocus:YES];
            return YES;
        }
        NSView *focused = [self focusedView];
        if ((event.keyCode == 36 || event.keyCode == 76 || event.keyCode == 49) &&
            (focused == self.timeoutTrigger || (open && [self.timeoutOptions containsObject:(NSButton *)focused]))) {
            [(NSButton *)focused performClick:nil];
            return YES;
        }
    } else if (open) {
        NSPoint point = event.locationInWindow;
        NSRect popover = NSIntersectionRect(self.timeoutPopover.bounds, self.timeoutPopover.visibleRect);
        NSRect trigger = NSIntersectionRect(self.timeoutTrigger.bounds, self.timeoutTrigger.visibleRect);
        if (!NSPointInRect([self.timeoutPopover convertPoint:point fromView:nil], popover) &&
            !NSPointInRect([self.timeoutTrigger convertPoint:point fromView:nil], trigger)) {
            // Let the click reach its target before closing the panel can move the scrolled card.
            [NSRunLoop.mainRunLoop performInModes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode] block:^{
                [self setTimeoutOpen:NO restoreFocus:NO];
            }];
        }
    }
    return NO;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    (void)compact;
    QSSecurityDialog *dialog = self.owner;
    self.label.frame = NSMakeRect(inset, y, width, 18);
    dialog.password.frame = NSMakeRect(inset, y + 27, width, 48);
    CGFloat end = QSCardActions(self.cancel, self.confirm, inset, y + 95, width);
    if (self.timeoutTrigger) {
        CGFloat triggerWidth = MIN(width, MAX(68, ceil(self.timeoutTrigger.cell.cellSize.width) + 8));
        CGFloat remaining = NSWidth(self.confirm.frame) - 22 - triggerWidth;
        if (width >= 260 && remaining >= 138) {
            NSRect confirm = self.confirm.frame;
            confirm.size.width = remaining;
            self.confirm.frame = confirm;
            self.timeoutTrigger.frame = NSMakeRect(inset + width - triggerWidth, end - 48, triggerWidth, 48);
        } else {
            self.timeoutTrigger.frame = NSMakeRect(inset + width - triggerWidth, end + 6, triggerWidth, 42);
            end = NSMaxY(self.timeoutTrigger.frame);
        }
    }
    return end + 28;
}
- (CGFloat)layoutBelowCardAtHeight:(CGFloat)height width:(CGFloat)width {
    if (!self.timeoutPopover || self.timeoutPopover.hidden) return height;
    CGFloat panelWidth = MAX(1, MIN(408, width - 16));
    CGFloat x = MAX(0, width - panelWidth - 8), y = NSMaxY(self.timeoutTrigger.frame) + 8;
    self.timeoutPopover.anchor = MIN(panelWidth - 22, MAX(22, NSMidX(self.timeoutTrigger.frame) - x));
    NSUInteger columns = panelWidth >= 380 ? 6 : panelWidth >= 260 ? 3 : panelWidth >= 180 ? 2 : 1;
    CGFloat headingWidth = MAX(1, panelWidth - 32);
    CGFloat headingHeight = QSTextHeight(self.timeoutHeading.stringValue, headingWidth, 16);
    self.timeoutHeading.frame = NSMakeRect(16, 25, headingWidth, headingHeight);
    CGFloat rowY = NSMaxY(self.timeoutHeading.frame) + 5, buttonX = 12;
    CGFloat buttonWidth = (panelWidth - 24) / columns;
    if (columns == 6) buttonWidth = (panelWidth - 24 - 80 - 64) / 4;
    for (NSButton *button in self.timeoutOptions) {
        NSUInteger index = (NSUInteger)button.tag;
        CGFloat optionWidth = buttonWidth;
        if (columns == 6 && index == 0) optionWidth = 80;
        if (columns == 6 && index == self.timeoutOptions.count - 1) optionWidth = 64;
        button.frame = NSMakeRect(buttonX, rowY + (index / columns) * 63, optionWidth, 60);
        buttonX = (index + 1) % columns == 0 ? 12 : buttonX + optionWidth;
    }
    CGFloat noteY = NSMaxY(self.timeoutOptions.lastObject.frame) + 8;
    CGFloat noteHeight = ceil([self.timeoutNote.cell cellSizeForBounds:NSMakeRect(0, 0, headingWidth, CGFLOAT_MAX)].height);
    self.timeoutNote.frame = NSMakeRect(16, noteY, headingWidth, noteHeight);
    CGFloat panelHeight = NSMaxY(self.timeoutNote.frame) + 12;
    self.timeoutPopover.frame = NSMakeRect(x, y, panelWidth, panelHeight);
    self.timeoutPopover.needsDisplay = YES;
    return y + panelHeight;
}
@end
static NSString *QSReviewContractName(id index) {
    NSDictionary *names = @{@"1":@"QX", @"2":@"Quottery", @"4":@"QUtil", @"10":@"QVault", @"11":@"MSVAULT", @"12":@"QBay", @"13":@"QSWAP", @"14":@"Nostromo", @"18":@"QIP", @"19":@"QRaffle", @"24":@"Pulse", @"26":@"QUsino", @"27":@"Escrow", @"30":@"QTreat"};
    NSString *name = names[[index description]];
    return name ? [NSString stringWithFormat:@"%@ (#%@)", name, index] : nil;
}

static NSDecimalNumber *QSReviewSellFee(NSDecimalNumber *total) {
    // Match QX's full-fill estimate, including its overflow-safe branch.
    NSDecimalNumberHandler *floor = [NSDecimalNumberHandler decimalNumberHandlerWithRoundingMode:NSRoundDown scale:0
        raiseOnExactness:NO raiseOnOverflow:YES raiseOnUnderflow:YES raiseOnDivideByZero:YES];
    NSDecimalNumber *commission = [total compare:[NSDecimalNumber decimalNumberWithString:@"3074457345618"]] == NSOrderedAscending
        ? [[total decimalNumberByMultiplyingBy:[NSDecimalNumber decimalNumberWithString:@"3000000"]]
            decimalNumberByDividingBy:[NSDecimalNumber decimalNumberWithString:@"1000000000"] withBehavior:floor]
        : [total decimalNumberByDividingBy:[NSDecimalNumber decimalNumberWithString:@"333"] withBehavior:floor];
    return [commission decimalNumberByAdding:NSDecimalNumber.one];
}

static NSView *QSReviewDivider(NSView *parent) {
    NSView *divider = [[NSView alloc] initWithFrame:NSZeroRect];
    divider.wantsLayer = YES;
    divider.layer.backgroundColor = [NSColor colorWithWhite:1 alpha:0.12].CGColor;
    [parent addSubview:divider];
    return divider;
}

static NSImage *QSCopyImage(BOOL copied, NSColor *stroke);

static NSImage *QSAddressChevron(CGFloat progress, BOOL muted) {
    return [NSImage imageWithSize:NSMakeSize(17, 12) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        [QSColor(muted ? 0x8ec7ce : 0x66f6ff) setStroke];
        NSBezierPath *path = [NSBezierPath bezierPath];
        [path moveToPoint:NSMakePoint(-5, -2)];
        [path lineToPoint:NSMakePoint(0, 3)];
        [path lineToPoint:NSMakePoint(5, -2)];
        NSAffineTransform *rotation = [NSAffineTransform transform];
        [rotation translateXBy:10 yBy:6];
        [rotation rotateByDegrees:180 * progress];
        [path transformUsingAffineTransform:rotation];
        path.lineWidth = 2;
        path.lineJoinStyle = NSLineJoinStyleRound;
        path.lineCapStyle = NSLineCapStyleRound;
        [path stroke];
        return YES;
    }];
}

// Each transfer row keeps its own box so one can close while the other opens.
@interface QSAddressPanel : QSDialogView
@property(nonatomic, strong) NSTextField *fullAddress;
@property(nonatomic, strong) NSButton *addressCopy;
@property(nonatomic, strong) NSTimer *feedbackTimer;
@property(nonatomic) CGFloat progress;
@property(nonatomic) CGFloat startProgress;
@property(nonatomic) BOOL transfer;
@end

@implementation QSAddressPanel
- (instancetype)initWithParent:(NSView *)parent owner:(id)owner transfer:(BOOL)transfer {
    self = [super initWithFrame:NSZeroRect];
    if (!self) return nil;
    self.wantsLayer = YES;
    self.layer.masksToBounds = YES;
    self.transfer = transfer;
    self.hidden = YES;
    [parent addSubview:self];
    QSDialogView *panel = [[QSDialogView alloc] initWithFrame:NSZeroRect];
    panel.wantsLayer = YES;
    panel.layer.backgroundColor = QSColor(0x101418).CGColor;
    panel.layer.borderColor = QSColor(0x465058).CGColor;
    panel.layer.borderWidth = 1;
    panel.layer.cornerRadius = 6;
    [self addSubview:panel];
    self.fullAddress = QSText(@"", NSZeroRect, 13, QSColor(0xf8f9fa));
    self.fullAddress.font = [NSFont fontWithName:transfer ? @"Menlo-Bold" : @"Menlo" size:13];
    self.fullAddress.selectable = NO;
    [panel addSubview:self.fullAddress];
    self.addressCopy = QSTextButton(@"", owner, @selector(copyAddress:), 14);
    self.addressCopy.imagePosition = NSImageOnly;
    [self setCopied:NO];
    self.addressCopy.enabled = NO;
    [panel addSubview:self.addressCopy];
    return self;
}
- (void)setCopied:(BOOL)copied {
    [self.feedbackTimer invalidate];
    self.addressCopy.image = QSCopyImage(copied, QSColor(copied ? 0x28a745 : 0x66f6ff));
    self.addressCopy.toolTip = self.addressCopy.accessibilityLabel = copied ? @"Copied" : @"Copy address";
    if (!copied) return;
    __weak QSAddressPanel *panel = self;
    self.feedbackTimer = [NSTimer timerWithTimeInterval:1.5 repeats:NO block:^(NSTimer *timer) {
        (void)timer;
        [panel setCopied:NO];
    }];
    [NSRunLoop.mainRunLoop addTimer:self.feedbackTimer forMode:NSRunLoopCommonModes];
}
- (void)layoutText:(NSString *)address width:(CGFloat)width {
    NSView *panel = self.fullAddress.superview;
    CGFloat textWidth = MAX(1, width - 56);
    NSMutableDictionary *attributes = [@{NSFontAttributeName:self.fullAddress.font,
        NSForegroundColorAttributeName:QSColor(0xf8f9fa)} mutableCopy];
    if (self.transfer) {
        NSMutableParagraphStyle *paragraph = [NSMutableParagraphStyle new];
        paragraph.lineSpacing = 5;
        attributes[NSParagraphStyleAttributeName] = paragraph;
        attributes[NSKernAttributeName] = @0.65;
    }
    CGFloat groupWidth = [@"AAAAA " sizeWithAttributes:attributes].width;
    NSUInteger columns = MIN(6, MAX(1, floor(textWidth / groupWidth)));
    if (self.transfer && columns == 5) columns = 4;
    NSMutableString *groups = [NSMutableString string];
    for (NSUInteger i = 0; i < 12; i++) {
        if (i) [groups appendString:i % columns ? @" " : @"\n"];
        [groups appendString:[address substringWithRange:NSMakeRange(i * 5, 5)]];
    }
    NSMutableAttributedString *text = [[NSMutableAttributedString alloc] initWithString:groups attributes:attributes];
    if (!self.transfer) {
        [text addAttribute:NSForegroundColorAttributeName value:QSColor(0x66f6ff) range:NSMakeRange(0, 5)];
        [text addAttribute:NSForegroundColorAttributeName value:QSColor(0x66f6ff) range:NSMakeRange(text.length - 5, 5)];
    }
    self.fullAddress.attributedStringValue = text;
    CGFloat h = ceil([self.fullAddress.cell cellSizeForBounds:NSMakeRect(0, 0, textWidth, CGFLOAT_MAX)].height);
    panel.frame = NSMakeRect(0, 0, width, h + 18);
    self.fullAddress.frame = NSMakeRect(12, 9, textWidth, h);
    self.addressCopy.frame = NSMakeRect(width - 38, floor((h + 18 - 30) / 2), 30, 30);
}
- (CGFloat)placeAddress:(NSString *)address at:(CGFloat)y x:(CGFloat)x width:(CGFloat)width {
    NSView *panel = self.fullAddress.superview;
    if (![self.identifier isEqualToString:address] || NSWidth(panel.frame) != width) {
        self.identifier = address;
        [self layoutText:address width:width];
    }
    CGFloat gap = self.transfer ? 8 : 0;
    CGFloat visible = round((NSHeight(panel.frame) + gap) * self.progress);
    self.frame = NSMakeRect(x, y + gap, width, MAX(0, visible - gap));
    self.alphaValue = self.progress;
    self.hidden = visible <= gap;
    return y + visible;
}
@end

static NSAttributedString *QSTransferPreview(NSString *address, CGFloat width) {
    NSDictionary *attributes = @{NSForegroundColorAttributeName:QSColor(0xf8f9fa),
        NSFontAttributeName:[NSFont systemFontOfSize:14 weight:NSFontWeightSemibold]};
    NSString *preview = @"…";
    NSUInteger low = 2, high = address.length;
    while (low <= high) {
        NSUInteger n = (low + high) / 2;
        NSString *text = n == address.length ? address : [NSString stringWithFormat:@"%@…%@",
            [address substringToIndex:(n + 1) / 2], [address substringFromIndex:address.length - n / 2]];
        if (ceil([text sizeWithAttributes:attributes].width) <= width) {
            preview = text;
            low = n + 1;
        } else high = n - 1;
    }
    return [[NSAttributedString alloc] initWithString:preview attributes:attributes];
}

@interface QSOfferRow : NSObject
@property(nonatomic, strong) NSTextField *symbol;
@property(nonatomic, strong) NSControl *issuer;
@property(nonatomic, strong) NSTextField *amount;
@end
@implementation QSOfferRow
@end

@interface QSOfferSide : QSDialogView
@property(nonatomic, strong) NSTextField *title;
@property(nonatomic, strong) NSTextField *note;
@property(nonatomic, strong) NSArray<QSOfferRow *> *rows;
@end
@implementation QSOfferSide
@end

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
@property(nonatomic, strong) NSButton *issuer;
@property(nonatomic, strong) NSURL *issuerURL;
@property(nonatomic, strong) NSTextField *ipoBadge;
@property(nonatomic, strong) NSString *swapAddress;
@property(nonatomic, strong) NSTextField *swapLabel;
@property(nonatomic, strong) NSButton *swapIssuer;
@property(nonatomic, strong) NSMutableArray<NSButton *> *addressButtons;
@property(nonatomic, strong) NSButton *expandedAddress;
@property(nonatomic, strong) NSScrollView *offerScroll;
@property(nonatomic, strong) NSTextField *recipientLabel;
@property(nonatomic, strong) NSButton *offerRecipient;
@property(nonatomic, strong) NSArray<QSOfferSide *> *offerSides;
@property(nonatomic, strong) QSAddressPanel *issuerPanel;
@property(nonatomic, strong) NSArray<QSAddressPanel *> *transferPanels;
@property(nonatomic, strong) NSTimer *addressTimer;
@property(nonatomic, strong) NSTextField *delisted;
@property(nonatomic, strong) NSTextField *side;
@property(nonatomic, strong) NSArray<NSTextField *> *summaryLabels;
@property(nonatomic, strong) NSArray<NSControl *> *summaryValues;
@property(nonatomic, strong) NSButton *confirm;
@property(nonatomic, strong) NSButton *cancel;
@property(nonatomic, strong) NSButton *close;
@property(nonatomic, strong) NSButton *locateFile;
@property(nonatomic, strong) NSURL *profileFileURL;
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
        NSString *profileFilePath = config[@"profileFilePath"];
        if ([profileFilePath isKindOfClass:NSString.class]) {
            self.profileFileURL = [NSURL fileURLWithPath:profileFilePath isDirectory:NO];
            NSColor *accent = QSColor(0x66f6ff);
            self.locateFile = QSTextButton(@"Locate", self, @selector(revealProfileFile:), 13);
            self.locateFile.font = [NSFont systemFontOfSize:13 weight:NSFontWeightMedium];
            self.locateFile.attributedTitle = [[NSAttributedString alloc] initWithString:@"Locate"
                attributes:@{NSForegroundColorAttributeName: accent, NSFontAttributeName: self.locateFile.font}];
            self.locateFile.image = QSRightArrow(accent, 16);
            self.locateFile.imagePosition = NSImageRight;
            self.locateFile.imageHugsTitle = YES;
            self.locateFile.toolTip = self.locateFile.accessibilityLabel = @"Locate encrypted file in Finder";
            [self.details addSubview:self.locateFile];
        }
    }
    NSString *kind = config[@"kind"];
    BOOL cancellingOrder = [kind isEqualToString:@"Cancel bid order"] || [kind isEqualToString:@"Cancel ask order"];
    BOOL buy = [kind isEqualToString:@"Place bid order"] || (self.transactionPresentation && [kind isEqualToString:@"Cancel bid order"]);
    BOOL sell = [kind isEqualToString:@"Place ask order"] || (self.transactionPresentation && [kind isEqualToString:@"Cancel ask order"]);
    NSString *asset = nil;
    NSString *confirmTitle = nil;
    NSString *fee = nil;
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
        BOOL transfer = [@[@"Send QUBIC", @"Transfer asset", @"Transfer NFT"] containsObject:kind];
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
            if (sell && !cancellingOrder)
                fee = [[format stringFromNumber:QSReviewSellFee(total)] stringByAppendingString:@" QU"];
            attachedAmountShown = YES;
        } else if (transfer) {
            self.heading.stringValue = @"Transfer Confirmation";
            headline = @"";
            confirmTitle = @"Send";
            row(@"From", terms[@"Source"]);
            if ([kind isEqualToString:@"Send QUBIC"]) {
                row(@"To", terms[@"Destination"]);
                number(@"Amount", @"Amount (QU)", @"QUS");
                attachedAmountShown = YES;
            } else if ([kind isEqualToString:@"Transfer asset"]) {
                self.swapAddress = terms[@"Asset issuer"];
                row(@"To", terms[@"Recipient"]); number(@"Amount", @"Shares", asset);
                if ([terms[@"Amount (QU)"] isEqualToString:@"100"]) fee = quantity(@"Amount (QU)", @"QUBIC");
            } else {
                row(@"To", terms[@"NFT recipient"]); row(@"Amount", @"1 NFT"); row(@"NFT ID", terms[@"NFT ID"]);
            }
        } else if ([kind hasPrefix:@"Swap "]) {
            self.heading.stringValue = @"Swap Confirmation";
            self.swapAddress = terms[@"Asset issuer"];
            NSDictionary *swap = config[@"swap"];
            confirmTitle = swap[@"confirm"];
            headline = swap[@"headline"];
            for (NSArray *term in swap[@"rows"]) row(term[0], term[1]);
            fee = swap[@"fee"];
            attachedAmountShown = [swap[@"from_qu"] boolValue];
        } else if ([kind isEqualToString:@"Add liquidity"] || [kind isEqualToString:@"Remove liquidity"]) {
            BOOL add = [kind isEqualToString:@"Add liquidity"];
            self.swapAddress = terms[@"Asset issuer"];
            self.heading.stringValue = add ? @"Add Liquidity" : @"Remove Liquidity";
            headline = [asset stringByAppendingString:@"/QUS"];
            confirmTitle = add ? [@"Add " stringByAppendingString:asset] : @"Remove";
            NSDictionary *liquidity = config[@"liquidity"];
            for (NSArray *term in liquidity[@"rows"]) row(term[0], term[1]);
            fee = liquidity[@"fee"];
            attachedAmountShown = add;
        } else if ([kind isEqualToString:@"Transfer management rights"]) {
            self.heading.stringValue = @"Switch Contract";
            self.swapAddress = terms[@"Asset issuer"];
            BOOL pulse = terms[@"QHEART shares"] != nil;
            asset = pulse ? @"QHEART" : asset;
            headline = @"";
            confirmTitle = @"Switch";
            id source = config[@"contractIndex"];
            NSString *target = terms[@"New managing contract"];
            NSString *sourceName = QSReviewContractName(source), *targetName = QSReviewContractName(target);
            row(@"Token", asset);
            row(@"From", sourceName ?: [NSString stringWithFormat:@"Contract #%@", source]);
            row(@"To", targetName ?: [@"Contract #" stringByAppendingString:target]);
            number(@"Amount", pulse ? @"QHEART shares" : @"Shares", asset);
            // Rust has decoded the route. QX, Quottery and Pulse to QSWAP are fee-free.
            NSInteger from = [source integerValue], to = target.integerValue;
            BOOL feeBearing = sourceName && targetName && from != to && from != 1 && from != 2 &&
                (from == 24 ? to == 1 : to != 24 || [asset isEqualToString:@"QHEART"]);
            if (feeBearing && [terms[@"Amount (QU)"] isEqualToString:@"100"]) fee = quantity(@"Amount (QU)", @"QUBIC");
        } else if ([kind isEqualToString:@"IPO bid"]) {
            self.heading.stringValue = @"Place bid";
            self.ipoBadge = QSText([NSString stringWithFormat:@"Contract #%@", config[@"contractIndex"]],
                NSZeroRect, 13, QSColor(0x66f6ff));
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
            number(@"Total creation fee", @"Amount (QU)", @"QUS"); attachedAmountShown = YES;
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
            if (accepting) {
                row(@"Settlement fee", terms[@"Token and QU settlement fee"]);
                number(@"Share execution fees", @"Share execution fees (QU)", @"QUS");
            }
        }
        if (!attachedAmountShown && !fee && ![terms[@"Amount (QU)"] isEqualToString:@"0"]) {
            BOOL escrow = [kind containsString:@"Escrow offer"];
            number(escrow ? @"QU sent (trade amount and fees)" : @"Transaction amount", @"Amount (QU)", escrow ? @"QUS" : @"QUBIC");
        }
        if (![kind hasPrefix:@"Swap "] && [self.swapAddress isEqualToString:@"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAFXIB"]) {
            self.swapAddress = nil;
            [rowNames insertObject:@"Asset type" atIndex:0];
            [rowValues insertObject:@"Contract shares" atIndex:0];
        }
        self.summary = [[QSDialogView alloc] initWithFrame:NSZeroRect];
        self.addressButtons = [NSMutableArray array];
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
        if (self.ipoBadge) {
            self.ipoBadge.font = [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold];
            self.ipoBadge.alignment = NSTextAlignmentCenter;
            self.ipoBadge.selectable = NO;
            QSDialogView *badge = [[QSDialogView alloc] initWithFrame:NSZeroRect];
            badge.wantsLayer = YES;
            badge.layer.cornerRadius = 6;
            badge.layer.backgroundColor = QSColor(0x2e353d).CGColor;
            [badge addSubview:self.ipoBadge];
            [self.summary addSubview:badge];
        }
        if (transfer) {
            self.transferPanels = @[[[QSAddressPanel alloc] initWithParent:self.summary owner:self transfer:YES],
                                    [[QSAddressPanel alloc] initWithParent:self.summary owner:self transfer:YES]];
        } else if (self.swapAddress) [self addSwapIssuer:asset];
        if ([kind containsString:@"Escrow offer"]) [self addOffer:config[@"offer"]];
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

            NSDictionary *issuer = config[@"issuer"];
            self.issuerURL = [NSURL URLWithString:issuer[@"url"]];
            self.issuer = QSButton(issuer[@"label"], NSZeroRect, self, @selector(openIssuer:), NO, NO);
            self.issuer.layer.cornerRadius = 4;
            self.issuer.layer.borderWidth = 0;
            self.issuer.layer.backgroundColor = QSColor(0x393e45).CGColor;
            self.issuer.font = [NSFont systemFontOfSize:10 weight:NSFontWeightRegular];
            NSColor *issuerColor = QSColor(0x66f6ff);
            self.issuer.imagePosition = NSImageRight;
            self.issuer.imageHugsTitle = YES;
            self.issuer.image = [NSImage imageWithSize:NSMakeSize(11, 11) flipped:YES drawingHandler:^BOOL(NSRect rect) {
                (void)rect;
                [issuerColor setStroke];
                NSBezierPath *arrow = [NSBezierPath bezierPath];
                [arrow moveToPoint:NSMakePoint(2, 9)];
                [arrow lineToPoint:NSMakePoint(9, 2)];
                [arrow moveToPoint:NSMakePoint(2, 2)];
                [arrow lineToPoint:NSMakePoint(9, 2)];
                [arrow lineToPoint:NSMakePoint(9, 9)];
                arrow.lineWidth = 1.1;
                arrow.lineCapStyle = NSLineCapStyleRound;
                arrow.lineJoinStyle = NSLineJoinStyleRound;
                [arrow stroke];
                return YES;
            }];
            self.issuer.attributedTitle = [[NSAttributedString alloc] initWithString:issuer[@"label"] attributes:@{
                NSForegroundColorAttributeName: issuerColor, NSFontAttributeName: self.issuer.font
            }];
            self.issuer.accessibilityLabel = issuer[@"hint"];
            [self.summary addSubview:self.issuer];
        }
        NSMutableArray *summaryLabels = [NSMutableArray array], *summaryValues = [NSMutableArray array];
        for (NSUInteger index = 0; index < rowNames.count; index++) {
            NSString *name = rowNames[index];
            BOOL emphasized = index == self.summaryDividerIndex || [name isEqualToString:@"Transaction amount"]
                || [name hasPrefix:@"You pay"] || [name hasPrefix:@"You receive"];
            unsigned labelColor = emphasized ? 0xf8f9fa : 0xadb5bd;
            unsigned valueColor = 0xf8f9fa;
            if ([name hasPrefix:@"Estimated "] && [name hasSuffix:@" out"]) valueColor = 0x66f6ff;
            if ([name hasPrefix:@"Price impact"]) valueColor = [config[@"swap"][@"impact_color"] unsignedIntValue];
            if ([name isEqualToString:@"Price impact high"]) labelColor = valueColor;
            NSTextField *label = QSText(name, NSZeroRect, 14, QSColor(labelColor));
            label.lineBreakMode = NSLineBreakByWordWrapping;
            [self.summary addSubview:label];
            [summaryLabels addObject:label];
            if (transfer && ([name isEqualToString:@"From"] || [name isEqualToString:@"To"])) {
                NSButton *button = [self addressButton:rowValues[index] label:name compact:NO];
                [self.summary addSubview:button];
                [summaryValues addObject:button];
                continue;
            }
            NSTextField *value = QSText(rowValues[index], NSZeroRect, 14, QSColor(valueColor));
            if ([value.stringValue rangeOfCharacterFromSet:NSCharacterSet.whitespaceAndNewlineCharacterSet].location != NSNotFound)
                value.lineBreakMode = NSLineBreakByWordWrapping;
            value.font = [NSFont systemFontOfSize:14 weight:NSFontWeightSemibold];
            if (emphasized) label.font = value.font;
            value.alignment = NSTextAlignmentRight;
            if (!name.length) {
                value.font = [NSFont systemFontOfSize:12];
                value.textColor = QSColor(0xfde68a);
                value.alignment = NSTextAlignmentLeft;
            }
            [self.summary addSubview:value];
            [summaryValues addObject:value];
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
    // Rust enables QX order approval once the indexer confirms the asset's status.
    if (self.issuer) {
        self.confirm.enabled = NO;
        self.confirm.alphaValue = 0.6;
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
            button.attributedTitle = [[NSAttributedString alloc] initWithString:button.title attributes:@{
                NSForegroundColorAttributeName: QSColor(0xf8f9fa), NSFontAttributeName: button.font
            }];
        }
        self.cancel.layer.backgroundColor = NSColor.clearColor.CGColor;
        self.cancel.layer.borderColor = [NSColor colorWithWhite:1 alpha:0.2].CGColor;
        self.confirm.layer.backgroundColor = QSColor(buy ? 0x28a745 : 0xff6b6b).CGColor;
        self.confirm.image = nil;
        self.confirm.alignment = NSTextAlignmentCenter;
        if (fee) {
            NSString *caption = [NSString stringWithFormat:@"+ %@ fee", fee];
            NSMutableAttributedString *title = [self.confirm.attributedTitle mutableCopy];
            [title appendAttributedString:[[NSAttributedString alloc] initWithString:[@"\n" stringByAppendingString:caption]
                attributes:@{NSForegroundColorAttributeName: [NSColor colorWithWhite:1 alpha:0.8],
                    NSFontAttributeName: [NSFont systemFontOfSize:11]}]];
            NSMutableParagraphStyle *center = [[NSMutableParagraphStyle alloc] init];
            center.alignment = NSTextAlignmentCenter;
            [title addAttribute:NSParagraphStyleAttributeName value:center range:NSMakeRange(0, title.length)];
            self.confirm.cell.wraps = YES;
            self.confirm.attributedTitle = title;
            self.confirm.accessibilityLabel = [NSString stringWithFormat:@"%@, %@", confirmTitle, caption];
        }
    }
    return self;
}
- (NSButton *)addressButton:(NSString *)address label:(NSString *)label compact:(BOOL)compact {
    NSButton *button = QSTextButton(@"", self, @selector(toggleAddress:), 14);
    button.identifier = address;
    if (!compact) {
        button.layer.cornerRadius = 0;
        button.alignment = NSTextAlignmentRight;
    } else {
        NSString *shortID = [NSString stringWithFormat:@"%@…%@", [address substringToIndex:5], [address substringFromIndex:55]];
        button.attributedTitle = [[NSAttributedString alloc] initWithString:shortID attributes:@{
            NSForegroundColorAttributeName:QSColor(self.offerScroll ? 0x8ec7ce : 0x66f6ff),
            NSFontAttributeName:[NSFont fontWithName:self.offerScroll ? @"Menlo" : @"Menlo-Bold" size:self.offerScroll ? 12.5 : 14]
        }];
    }
    button.imagePosition = NSImageRight;
    button.imageHugsTitle = YES;
    button.image = QSAddressChevron(0, compact && self.offerScroll);
    button.accessibilityLabel = [NSString stringWithFormat:@"%@, %@", label, address];
    button.tag = self.addressButtons.count;
    [self.addressButtons addObject:button];
    return button;
}
- (void)addSwapIssuer:(NSString *)asset {
    self.swapLabel = QSText([asset stringByAppendingString:@" issuer"], NSZeroRect, 14, QSColor(0xadb5bd));
    [self.summary addSubview:self.swapLabel];
    self.swapIssuer = [self addressButton:self.swapAddress label:self.swapLabel.stringValue compact:YES];
    [self.summary addSubview:self.swapIssuer];
    self.issuerPanel = [[QSAddressPanel alloc] initWithParent:self.summary owner:self transfer:NO];
}
- (QSAddressPanel *)panelForAddress:(NSButton *)button {
    return self.issuerPanel ?: self.transferPanels[button.tag];
}
- (void)toggleAddress:(NSButton *)sender {
    NSButton *previous = self.expandedAddress;
    if (previous) [[self panelForAddress:previous] setCopied:NO];
    self.expandedAddress = previous == sender ? nil : sender;
    if (self.issuerPanel) {
        previous.image = QSAddressChevron(0, self.offerScroll && previous != self.offerRecipient);
        self.expandedAddress.image = QSAddressChevron(1, self.offerScroll && sender != self.offerRecipient);
        self.issuerPanel.hidden = !self.expandedAddress;
        self.issuerPanel.progress = self.expandedAddress ? 1 : 0;
        self.issuerPanel.addressCopy.enabled = !self.issuerPanel.hidden;
        [self resizeSubviewsWithOldSize:self.bounds.size];
        if (self.expandedAddress && self.offerScroll) [self.issuerPanel scrollRectToVisible:self.issuerPanel.bounds];
        return;
    }
    [self.addressTimer invalidate];
    for (NSButton *button in self.addressButtons) {
        QSAddressPanel *panel = [self panelForAddress:button];
        panel.addressCopy.enabled = button == self.expandedAddress;
        panel.startProgress = panel.progress;
    }
    if (NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion) {
        [self updateAddresses:1];
        return;
    }
    NSTimeInterval start = NSProcessInfo.processInfo.systemUptime;
    __weak QSReviewOverlay *weakSelf = self;
    self.addressTimer = [NSTimer timerWithTimeInterval:1.0/60 repeats:YES block:^(NSTimer *timer) {
        CGFloat t = MIN(1, (NSProcessInfo.processInfo.systemUptime - start) / 0.2);
        if (t == 1 || !weakSelf) [timer invalidate];
        [weakSelf updateAddresses:t];
    }];
    [NSRunLoop.mainRunLoop addTimer:self.addressTimer forMode:NSRunLoopCommonModes];
}
- (void)updateAddresses:(CGFloat)time {
    // Match the web ease-in-out curve, cubic-bezier(.4, 0, .2, 1).
    CGFloat lo = 0, hi = 1;
    for (int i = 0; i < 12; i++) {
        CGFloat t = (lo + hi) / 2;
        if (t * (1.2 + t * (-1.8 + 1.6 * t)) < time) lo = t; else hi = t;
    }
    CGFloat t = time == 1 ? 1 : lo;
    CGFloat eased = t * t * (3 - 2 * t);
    for (NSButton *button in self.addressButtons) {
        QSAddressPanel *panel = [self panelForAddress:button];
        CGFloat target = button == self.expandedAddress ? 1 : 0;
        panel.progress = panel.startProgress + (target - panel.startProgress) * eased;
        button.image = QSAddressChevron(panel.progress, NO);
    }
    [self resizeSubviewsWithOldSize:self.bounds.size];
}
- (void)finish {
    [self.addressTimer invalidate];
    if (self.expandedAddress) [[self panelForAddress:self.expandedAddress].feedbackTimer invalidate];
    [super finish];
}
- (void)copyAddress:(NSButton *)sender {
    if (!self.expandedAddress) return;
    QSAddressPanel *panel = [self panelForAddress:self.expandedAddress];
    if (sender != panel.addressCopy) return;
    NSPasteboard *board = NSPasteboard.generalPasteboard;
    [board clearContents];
    [panel setCopied:[board setString:self.expandedAddress.identifier forType:NSPasteboardTypeString]];
}
- (CGFloat)layoutAddress:(NSButton *)button label:(NSTextField *)label at:(CGFloat)y width:(CGFloat)width {
    CGFloat buttonWidth;
    if (self.transferPanels || button == self.offerRecipient) {
        CGFloat column = button == self.offerRecipient ? ceil(label.cell.cellSize.width) + 12 : (NSWidth(self.bounds) < 640 ? 56 : 68);
        buttonWidth = MAX(1, width - column);
        if (NSWidth(button.frame) != buttonWidth)
            button.attributedTitle = QSTransferPreview(button.identifier, buttonWidth - 26);
    } else {
        buttonWidth = ceil(button.attributedTitle.size.width) + 26;
    }
    CGFloat labelWidth = MAX(1, width - buttonWidth - 8);
    CGFloat labelHeight = ceil([label.cell cellSizeForBounds:NSMakeRect(0, 0, labelWidth, CGFLOAT_MAX)].height);
    CGFloat height = MAX(22, labelHeight);
    label.frame = NSMakeRect(0, y + floor((height - labelHeight) / 2), labelWidth, labelHeight);
    button.frame = NSMakeRect(width - buttonWidth, y, buttonWidth, height);
    y += height;
    QSAddressPanel *panel = [self panelForAddress:button];
    if (self.issuerPanel ? button == self.expandedAddress : panel.progress || !panel.hidden)
        y = [panel placeAddress:button.identifier at:y x:0 width:width];
    return y;
}
- (void)addOffer:(NSDictionary *)offer {
    self.offerScroll = [[NSScrollView alloc] initWithFrame:NSZeroRect];
    self.offerScroll.hasVerticalScroller = YES;
    self.offerScroll.autohidesScrollers = YES;
    self.offerScroll.drawsBackground = NO;
    QSDialogView *list = [[QSDialogView alloc] initWithFrame:NSZeroRect];
    self.offerScroll.documentView = list;
    [self.summary addSubview:self.offerScroll];
    if (offer[@"recipient"]) {
        self.recipientLabel = QSText(@"Private to", NSZeroRect, 14, QSColor(0xadb5bd));
        self.offerRecipient = [self addressButton:offer[@"recipient"] label:self.recipientLabel.stringValue compact:NO];
        [list addSubview:self.recipientLabel];
        [list addSubview:self.offerRecipient];
    }
    NSMutableArray *sides = [NSMutableArray array];
    for (NSDictionary *data in offer[@"sides"]) {
        BOOL receive = sides.count == 1;
        QSOfferSide *side = [[QSOfferSide alloc] initWithFrame:NSZeroRect];
        side.wantsLayer = YES;
        side.layer.backgroundColor = QSColor(0x181d21).CGColor;
        side.layer.borderColor = QSColor(0x353b41).CGColor;
        side.layer.borderWidth = 1;
        side.layer.cornerRadius = 10;
        [list addSubview:side];
        [sides addObject:side];

        NSTextField *arrow = QSText(receive ? @"↙︎" : @"↗︎", NSMakeRect(11, 6, 22, 24), 17,
            QSColor(receive ? 0x66f6ff : 0xff8989));
        arrow.font = [NSFont systemFontOfSize:17 weight:NSFontWeightSemibold];
        arrow.selectable = NO;
        [side addSubview:arrow];
        side.title = QSText(data[@"title"], NSMakeRect(34, 8, 160, 21), 15, QSColor(0xf8f9fa));
        side.title.font = [NSFont systemFontOfSize:15 weight:NSFontWeightSemibold];
        [side addSubview:side.title];
        side.note = QSText(data[@"note"], NSZeroRect, 12, QSColor(0xadb5bd));
        side.note.alignment = NSTextAlignmentRight;
        [side addSubview:side.note];

        NSMutableArray *rows = [NSMutableArray array];
        for (NSDictionary *asset in data[@"assets"]) {
            QSOfferRow *row = [QSOfferRow new];
            row.symbol = QSText(asset[@"symbol"], NSZeroRect, 14, QSColor(0xe1e7ec));
            row.amount = QSText(asset[@"amount"], NSZeroRect, 14, QSColor(0xf8f9fa));
            row.amount.font = [NSFont monospacedDigitSystemFontOfSize:14 weight:NSFontWeightSemibold];
            row.amount.alignment = NSTextAlignmentRight;
            [side addSubview:row.symbol];
            [side addSubview:row.amount];
            NSString *issuer = asset[@"issuer"];
            if (issuer.length) {
                row.issuer = issuer.length == 60 ?
                    [self addressButton:issuer label:[asset[@"symbol"] stringByAppendingString:@" issuer"] compact:YES] :
                    QSText(issuer, NSZeroRect, 12, QSColor(0xadb5bd));
                [side addSubview:row.issuer];
            }
            [rows addObject:row];
        }
        side.rows = rows;
    }
    self.offerSides = sides;
    self.issuerPanel = [[QSAddressPanel alloc] initWithParent:list owner:self transfer:YES];
}
- (NSArray<NSView *> *)focusViews {
    if (!self.addressButtons.count) return [super focusViews];
    NSMutableArray *views = [NSMutableArray arrayWithObject:self.close];
    for (NSButton *button in self.addressButtons) {
        [views addObject:button];
        if (button == self.expandedAddress) [views addObject:[self panelForAddress:button].addressCopy];
    }
    [views addObjectsFromArray:@[self.cancel, self.confirm]];
    return views;
}
- (void)layoutOffer:(CGFloat)width {
    CGFloat top = 0;
    if (self.offerRecipient)
        top = [self layoutAddress:self.offerRecipient label:self.recipientLabel at:0 width:width] + 16;
    for (QSOfferSide *side in self.offerSides) {
        side.note.frame = NSMakeRect(width - 93, 10, 80, 18);
        CGFloat y = 33, issuerX = 87;
        for (QSOfferRow *row in side.rows) {
            issuerX = MAX(issuerX, 16 + ceil(row.symbol.cell.cellSize.width));
        }
        for (QSOfferRow *row in side.rows) {
            CGFloat amountWidth = MIN(width - 26, ceil(row.amount.cell.cellSize.width) + 4);
            CGFloat amountX = width - 13 - amountWidth;
            CGFloat issuerWidth = 113;
            row.symbol.frame = NSMakeRect(13, y + 3, issuerX - 13, 21);
            BOOL wrap = row.issuer && issuerX + issuerWidth + 4 > amountX;
            if (amountX < issuerX) y += 24;
            row.amount.frame = NSMakeRect(amountX, y + 3, amountWidth, 21);
            if (wrap) y += 24;
            CGFloat baseline = [row.issuer isKindOfClass:NSTextField.class] ? 4 : 0;
            row.issuer.frame = NSMakeRect(wrap ? 13 : issuerX, y + baseline, issuerWidth, 24 - baseline);
            y += 24;
            if (row.issuer && row.issuer == self.expandedAddress) {
                y = [self.issuerPanel placeAddress:self.expandedAddress.identifier at:top + y x:7 width:width - 14] - top + 4;
            }
        }
        side.frame = NSMakeRect(0, top, width, y + 6);
        top = NSMaxY(side.frame) + 10;
    }
    CGFloat height = top - 10;
    [self.offerScroll.documentView setFrame:NSMakeRect(0, 0, width, height)];
}
- (void)revealProfileFile:(id)sender {
    (void)sender;
    QSSecurityDialog *owner = self.owner;
    if (![self.profileFileURL checkResourceIsReachableAndReturnError:NULL]) {
        owner.error.stringValue = @"Could not locate the wallet file.";
        return;
    }
    owner.error.stringValue = @"";
    [NSWorkspace.sharedWorkspace activateFileViewerSelectingURLs:@[self.profileFileURL]];
}
- (void)begin {
    [super begin];
    self.issuer.focusRingType = NSFocusRingTypeExterior;
    for (NSButton *button in self.addressButtons) {
        button.focusRingType = NSFocusRingTypeExterior;
        [self panelForAddress:button].addressCopy.focusRingType = NSFocusRingTypeExterior;
    }
}
- (void)openIssuer:(id)sender {
    [NSWorkspace.sharedWorkspace openURL:self.issuerURL];
}
// 1 listed, 2 delisted, 3 unknown.
+ (void)updateActiveListing:(NSArray<NSNumber *> *)update {
    QSSecurityDialog *dialog = QSActiveNativeDialog;
    if (![dialog isKindOfClass:QSSecurityDialog.class] || ![dialog.promptId isEqual:update[0]]
        || ![dialog.overlay isKindOfClass:self]) return;
    [(QSReviewOverlay *)dialog.overlay showListing:update[1].intValue];
}
- (void)showListing:(int)listing {
    if (listing == 2 || listing == 3) {
        self.delisted = QSText(listing == 3 ? @"STATUS UNKNOWN" : @"DELISTED", NSZeroRect, 10, QSColor(0xff7b8a));
        self.delisted.font = [NSFont systemFontOfSize:10 weight:NSFontWeightBold];
        self.delisted.alignment = NSTextAlignmentCenter;
        QSDialogView *pill = [[QSDialogView alloc] initWithFrame:NSZeroRect];
        pill.wantsLayer = YES;
        pill.layer.cornerRadius = 9;
        pill.layer.backgroundColor = QSColor(0x3a262d).CGColor;
        pill.layer.borderColor = QSColor(0x652833).CGColor;
        pill.layer.borderWidth = 1;
        [pill addSubview:self.delisted];
        [self.summary addSubview:pill];
        [self resizeSubviewsWithOldSize:self.bounds.size];
    }
    if (listing == 3) return;
    self.confirm.enabled = YES;
    self.confirm.alphaValue = 1;
}
- (BOOL)handleDialogEvent:(NSEvent *)event {
    if (event.type == NSEventTypeKeyDown && (event.keyCode == 36 || event.keyCode == 76)) {
        NSView *focused = [self focusedView];
        if ([focused isKindOfClass:NSButton.class] && (focused == self.issuer || [(NSButton *)focused action] == @selector(copyAddress:) ||
            [(NSButton *)focused action] == @selector(toggleAddress:))) {
            [(NSButton *)focused performClick:nil];
            return YES;
        }
    }
    return [super handleDialogEvent:event];
}
- (void)resizeSubviewsWithOldSize:(NSSize)oldSize {
    if (!self.transactionPresentation) {
        [super resizeSubviewsWithOldSize:oldSize];
        return;
    }
    CGFloat viewportWidth = NSWidth(self.bounds);
    BOOL compact = viewportWidth < 640;
    CGFloat width = MAX(1, MIN(448, viewportWidth - 24));
    CGFloat availableHeight = MAX(1, self.bounds.size.height - 48);
    CGFloat inset = compact ? 20 : 24;
    CGFloat innerWidth = MAX(1, width - 2 * inset);
    CGFloat titleWidth = MAX(1, innerWidth - 38);
    self.heading.font = [NSFont systemFontOfSize:viewportWidth < 360 ? 22 : 24 weight:NSFontWeightSemibold];
    CGFloat titleHeight = ceil([self.heading.cell cellSizeForBounds:NSMakeRect(0, 0, titleWidth, CGFLOAT_MAX)].height);
    CGFloat headerHeight = MAX(26, titleHeight);
    self.heading.frame = NSMakeRect(inset, 24 + (headerHeight - titleHeight) / 2, titleWidth, titleHeight);
    self.close.frame = NSMakeRect(width - inset - 26, 24 + (headerHeight - 26) / 2, 26, 26);
    CGFloat dividerY = 24 + headerHeight + 16;
    self.headerDivider.frame = NSMakeRect(inset, dividerY, innerWidth, 1);
    CGFloat height = [self layoutContentAtY:dividerY + 21 inset:inset width:innerWidth compact:compact];
    if (self.offerScroll) {
        // Reserve space for the header, fees and actions before sizing the asset list.
        CGFloat fixed = height - NSHeight(self.offerScroll.frame);
        [self layoutOffer:innerWidth];
        CGFloat full = NSHeight([self.offerScroll.documentView frame]);
        CGFloat visible = MIN(full, MAX(88, availableHeight - fixed));
        self.offerScroll.frame = NSMakeRect(0, 0, innerWidth + 16, visible);
        height = [self layoutContentAtY:dividerY + 21 inset:inset width:innerWidth compact:compact];
    }
    CGFloat visibleHeight = MIN(height, availableHeight);
    self.shell.layer.cornerRadius = self.scroll.layer.cornerRadius = viewportWidth <= 520 ? 18 : 16;
    self.shell.frame = NSMakeRect((self.bounds.size.width - width) / 2,
        (self.bounds.size.height - visibleHeight) / 2, width, visibleHeight);
    self.scroll.frame = self.shell.bounds;
    self.canvas.frame = NSMakeRect(0, 0, width, height);
    self.body.frame = self.canvas.bounds;
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width compact:(BOOL)compact {
    if (self.transactionPresentation) {
        CGFloat rowY = NSHeight(self.offerScroll.frame);
        if (self.offerScroll && self.summaryLabels.count) rowY += 14;
        if (!self.pair.hidden) {
            CGFloat badgeWidth = self.side ? ceil([self.side.stringValue sizeWithAttributes:@{NSFontAttributeName:self.side.font}].width) + 24 : 0;
            CGFloat pairWidth = MAX(1, width - (self.side ? badgeWidth + 12 : 0));
            CGFloat pairHeight = ceil([self.pair.cell cellSizeForBounds:NSMakeRect(0, 0, pairWidth, CGFLOAT_MAX)].height);
            CGFloat headingHeight = MAX(pairHeight, (self.side || self.ipoBadge) ? 24 : 0);
            self.pair.frame = NSMakeRect(0, (headingHeight - pairHeight) / 2, pairWidth, pairHeight);
            if (self.side) {
                self.side.superview.frame = NSMakeRect(width - badgeWidth, (headingHeight - 24) / 2, badgeWidth, 24);
                CGFloat textHeight = ceil([self.side.cell cellSizeForBounds:NSMakeRect(0, 0, badgeWidth, CGFLOAT_MAX)].height);
                self.side.frame = NSMakeRect(0, floor((24 - textHeight) / 2), badgeWidth, textHeight);
            }
            if (self.ipoBadge) {
                CGFloat offset = ceil([self.pair.stringValue sizeWithAttributes:@{NSFontAttributeName:self.pair.font}].width) + 10;
                CGFloat w = MIN(width, ceil(self.ipoBadge.cell.cellSize.width) + 16);
                CGFloat top = floor((headingHeight - 24) / 2);
                if (offset + w > width) {
                    offset = 0;
                    top = headingHeight + 4;
                    headingHeight = top + 24;
                } else {
                    [self.pair setFrameSize:NSMakeSize(offset - 2, pairHeight)];
                }
                self.ipoBadge.superview.frame = NSMakeRect(offset, top, w, 24);
                CGFloat h = ceil(self.ipoBadge.cell.cellSize.height);
                self.ipoBadge.frame = NSMakeRect(0, floor((24 - h) / 2), w, h);
            }
            if (self.issuer) {
                CGFloat offset = ceil([self.pair.stringValue sizeWithAttributes:@{NSFontAttributeName:self.pair.font}].width) + 8;
                CGFloat issuerWidth = MIN(width, ceil(self.issuer.attributedTitle.size.width) + 12 + 4 + 11);
                if (offset + issuerWidth <= pairWidth) {
                    [self.pair setFrameSize:NSMakeSize(offset - 2, pairHeight)];
                    self.issuer.frame = NSMakeRect(offset, floor((headingHeight - 19) / 2), issuerWidth, 19);
                } else {
                    self.issuer.frame = NSMakeRect(0, headingHeight + 4, issuerWidth, 19);
                    headingHeight += 4 + 19;
                }
                if (self.delisted) {
                    CGFloat pillWidth = MIN(width, ceil([self.delisted.stringValue sizeWithAttributes:@{NSFontAttributeName:self.delisted.font}].width) + 14);
                    self.delisted.superview.frame = NSMakeRect(0, headingHeight + 4, pillWidth, 18);
                    CGFloat height = ceil(self.delisted.cell.cellSize.height);
                    self.delisted.frame = NSMakeRect(0, floor((18 - height) / 2), pillWidth, height);
                    headingHeight += 4 + 18;
                }
            }
            rowY = headingHeight + 20;
        }
        NSUInteger issuerRow = [self.summaryLabels.firstObject.stringValue isEqualToString:@"Token"] ? 1 : 0;
        for (NSUInteger index = 0; index < self.summaryLabels.count; index++) {
            if (index > 0) rowY += 16;
            if (self.swapIssuer && index == issuerRow)
                rowY = [self layoutAddress:self.swapIssuer label:self.swapLabel at:rowY width:width] + 16;
            if (index == self.summaryDividerIndex) {
                self.summaryDivider.frame = NSMakeRect(0, rowY, width, 1);
                rowY += 17;
            }
            NSTextField *label = self.summaryLabels[index];
            NSControl *control = self.summaryValues[index];
            if ([control isKindOfClass:NSButton.class]) {
                rowY = [self layoutAddress:(NSButton *)control label:label at:rowY width:width];
                continue;
            }
            NSTextField *value = (NSTextField *)control;
            CGFloat labelWidth = MIN(MAX(52, ceil([label.cell cellSizeForBounds:NSMakeRect(0, 0, width, CGFLOAT_MAX)].width)), width * 0.5);
            NSString *text = value.stringValue;
            BOOL address = text.length == 60 && value.lineBreakMode == NSLineBreakByCharWrapping;
            CGFloat valueWidth = MAX(1, width - labelWidth - (compact && address ? 4 : 16));
            if (!label.stringValue.length) valueWidth = width;
            if (address) {
                NSDictionary *attributes = @{NSFontAttributeName:value.font};
                // Tighten the field around two balanced address lines when the whole address cannot fit.
                if (ceil([text sizeWithAttributes:attributes].width) + 6 > valueWidth) {
                    CGFloat firstHalf = [[text substringToIndex:30] sizeWithAttributes:attributes].width;
                    CGFloat secondHalf = [[text substringFromIndex:30] sizeWithAttributes:attributes].width;
                    valueWidth = MIN(valueWidth, ceil(MAX(firstHalf, secondHalf)) + 6);
                }
            }
            CGFloat labelHeight = ceil([label.cell cellSizeForBounds:NSMakeRect(0, 0, labelWidth, CGFLOAT_MAX)].height);
            CGFloat valueHeight = ceil([value.cell cellSizeForBounds:NSMakeRect(0, 0, valueWidth, CGFLOAT_MAX)].height);
            CGFloat height = MAX(20, MAX(labelHeight, valueHeight));
            label.frame = NSMakeRect(0, rowY + (height - labelHeight) / 2, labelWidth, labelHeight);
            value.frame = NSMakeRect(width - valueWidth, rowY + (height - valueHeight) / 2, valueWidth, valueHeight);
            rowY += height;
        }
        self.summary.frame = NSMakeRect(inset, y, self.offerScroll ? width + 16 : width, rowY);
        y = NSMaxY(self.summary.frame) + 24;
        if (self.footerDivider) {
            self.footerDivider.frame = NSMakeRect(inset, y, width, 1);
            y += 17;
        }
        CGFloat gap = compact ? 8 : 12;
        CGFloat padding = compact ? 16 : 34;
        CGFloat cancelWidth = ceil([self.cancel.attributedTitle size].width) + padding;
        CGFloat confirmWidth = ceil([self.confirm.attributedTitle size].width) + padding;
        BOOL hasFee = [self.confirm.attributedTitle.string containsString:@"\n"];
        CGFloat buttonHeight = hasFee ? (compact ? 50 : 53) : 46;
        CGFloat extra = width - cancelWidth - confirmWidth - gap;
        if (extra < 0) {
            CGFloat confirmHeight = MAX(buttonHeight,
                ceil([self.confirm.cell cellSizeForBounds:NSMakeRect(0, 0, width, CGFLOAT_MAX)].height) + 16);
            self.cancel.frame = NSMakeRect(inset, y, width, buttonHeight);
            self.confirm.frame = NSMakeRect(inset, y + buttonHeight + gap, width, confirmHeight);
        } else {
            if (compact) {
                CGFloat extraConfirm = floor(extra * 0.6);
                confirmWidth += extraConfirm;
                cancelWidth += extra - extraConfirm;
            }
            self.cancel.frame = NSMakeRect(inset + width - cancelWidth - confirmWidth - gap, y, cancelWidth, buttonHeight);
            self.confirm.frame = NSMakeRect(inset + width - confirmWidth, y, confirmWidth, buttonHeight);
        }
        self.cancel.layer.cornerRadius = NSHeight(self.cancel.frame) / 2;
        self.confirm.layer.cornerRadius = NSHeight(self.confirm.frame) / 2;
        y = NSMaxY(self.confirm.frame);
        ((QSSecurityDialog *)self.owner).error.frame = NSMakeRect(inset, y + 8, width, 0);
        return y + 24;
    }
    CGFloat contentWidth = width - 32;
    CGFloat rowY = 16, kindHeight = QSTextHeight(self.kind.stringValue, contentWidth, 14);
    self.kind.frame = NSMakeRect(16, rowY, contentWidth, kindHeight);
    rowY += kindHeight + 20;
    for (NSUInteger index = 0; index < self.labels.count; index++) {
        NSTextField *label = self.labels[index], *value = self.values[index];
        NSButton *locate = [label.stringValue isEqualToString:@"Encrypted file"] ? self.locateFile : nil;
        BOOL stacked = locate || compact || value.stringValue.length > 40;
        if (stacked) {
            CGFloat labelHeight = QSTextHeight(label.stringValue, contentWidth, 12);
            CGFloat locateWidth = ceil(locate.cell.cellSize.width);
            CGFloat locateGap = 6;
            BOOL inlineLocate = locate && contentWidth - locateWidth - locateGap >= 80;
            CGFloat valueWidth = contentWidth;
            if (inlineLocate) {
                CGFloat textWidth = ceil([value.stringValue sizeWithAttributes:@{NSFontAttributeName:value.font}].width) + 6;
                valueWidth = MIN(textWidth, contentWidth - locateWidth - locateGap);
            }
            CGFloat valueHeight = QSTextHeight(value.stringValue, valueWidth, 13);
            label.frame = NSMakeRect(16, rowY, contentWidth, labelHeight);
            value.frame = NSMakeRect(16, rowY + labelHeight + 6, valueWidth, valueHeight);
            value.alignment = NSTextAlignmentLeft;
            rowY = NSMaxY(value.frame);
            if (locate) {
                locate.frame = NSMakeRect(inlineLocate ? NSMaxX(value.frame) + locateGap : 16,
                    inlineLocate ? NSMinY(value.frame) - 4 : rowY + 4, locateWidth, 24);
                rowY = MAX(rowY, NSMaxY(locate.frame));
            }
            rowY += 20;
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


void qs_update_transaction_listing(uintptr_t promptId, int listing) {
    [QSReviewOverlay performSelectorOnMainThread:@selector(updateActiveListing:) withObject:@[@(promptId), @(listing)]
        waitUntilDone:NO modes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode, NSEventTrackingRunLoopMode]];
}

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
            dialog.promptId = config[@"promptId"];
            dialog.callback = callback;
            dialog.callbackContext = callbackContext;
            dialog.timeoutChoice = -1;
            NSButton *cancel, *confirm;
            NSButton *close = nil;
            NSButton *locateFile = nil;
            NSButton *issuer = nil;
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
                locateFile = review.locateFile;
                issuer = review.issuer;
            }
            if (!overlay) return -1;
            overlay.backgroundView = transaction ? background : nil;
            dialog.overlay = overlay;
            NSMutableArray *focus = [NSMutableArray array];
            if (dialog.password) [focus addObject:dialog.password];
            if (close) [focus addObject:close];
            if (locateFile) [focus addObject:locateFile];
            if (issuer) [focus addObject:issuer];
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
