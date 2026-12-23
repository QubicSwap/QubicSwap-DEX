// Included after the shared native dialog views and style helpers.
@class QSSeedDialog;

@interface QSSeedEditor : NSTextView
@property(nonatomic, weak) QSSeedDialog *owner;
@end

@interface QSSeedCell : NSTextFieldCell
@property(nonatomic, weak) QSSeedEditor *seedEditor;
@end
@implementation QSSeedCell
- (NSTextView *)fieldEditorForView:(NSView *)view { (void)view; return self.seedEditor; }
@end

@interface QSSeedDialog : NSObject <NSTextFieldDelegate>
@property(nonatomic, strong) NSArray<NSTextField *> *letters;
@property(nonatomic, strong) QSSeedEditor *editor;
@property(nonatomic, strong) NSTextField *error;
@property(nonatomic, strong) NSTextField *mode;
@property(nonatomic, strong) NSButton *revealButton;
@property(nonatomic, strong) NSButton *verifyButton;
@property(nonatomic, weak) NSWindow *panel;
@property(nonatomic, weak) QSNativeOverlay *overlay;
@property(nonatomic) const uint8_t *initialSeed;
@property(nonatomic) BOOL revealed;
@property(nonatomic) BOOL cancelled;
@property(nonatomic) NSUInteger verificationIndex;
@property(nonatomic) int result;
- (void)verifyLetter:(NSString *)value;
- (void)focusVerification;
- (void)resetVerification;
- (void)copySeed:(NSButton *)sender;
- (void)accept:(id)sender;
- (void)cancel:(id)sender;
- (void)clearSecret;
+ (void)cancelActive:(id)sender;
@end

@interface QSSeedVerificationCell : QSSeedCell
@end
@implementation QSSeedVerificationCell
- (void)drawInteriorWithFrame:(NSRect)frame inView:(NSView *)view {
    if (self.isEditable) {
        [super drawInteriorWithFrame:frame inView:view];
        return;
    }
    // The text field's inset leaves too little room for a glyph in the compact grid.
    NSDictionary *attributes = @{NSFontAttributeName: self.font, NSForegroundColorAttributeName: self.textColor};
    NSString *letter = self.stringValue;
    NSSize size = [letter sizeWithAttributes:attributes];
    [letter drawAtPoint:NSMakePoint(NSMidX(frame) - size.width / 2, NSMidY(frame) - size.height / 2)
        withAttributes:attributes];
}
- (NSRect)drawingRectForBounds:(NSRect)bounds {
    NSRect rect = [super drawingRectForBounds:bounds];
    CGFloat height = ceil(self.font.ascender - self.font.descender + self.font.leading);
    return NSMakeRect(rect.origin.x, rect.origin.y + (rect.size.height - height) / 2, rect.size.width, height);
}
- (void)editWithFrame:(NSRect)frame inView:(NSView *)view editor:(NSText *)editor delegate:(id)delegate event:(NSEvent *)event {
    [super editWithFrame:[self drawingRectForBounds:frame] inView:view editor:editor delegate:delegate event:event];
}
- (void)selectWithFrame:(NSRect)frame inView:(NSView *)view editor:(NSText *)editor delegate:(id)delegate start:(NSInteger)start length:(NSInteger)length {
    [super selectWithFrame:[self drawingRectForBounds:frame] inView:view editor:editor delegate:delegate start:start length:length];
}
@end

static const CGFloat QSSeedRowHeight = 42;

@interface QSSeedGrid : QSDialogView
@end
@implementation QSSeedGrid
- (void)drawRect:(NSRect)dirtyRect {
    [super drawRect:dirtyRect];
    [QSColor(0x2b2f33) setFill];
    for (CGFloat y = 0; y < NSHeight(self.bounds); y += QSSeedRowHeight) {
        NSRectFill(NSMakeRect(0, y, NSWidth(self.bounds), 1));
    }
}
@end

static NSImage *QSCopyImage(BOOL copied, NSColor *stroke) {
    return [NSImage imageWithSize:NSMakeSize(18, 18) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        [stroke setStroke];
        NSBezierPath *path = [NSBezierPath bezierPath];
        if (copied) {
            [path moveToPoint:NSMakePoint(3, 9)];
            [path lineToPoint:NSMakePoint(7, 13)];
            [path lineToPoint:NSMakePoint(15, 5)];
        } else {
            [path appendBezierPathWithRoundedRect:NSMakeRect(7, 7, 9, 9) xRadius:1.5 yRadius:1.5];
            [path moveToPoint:NSMakePoint(12, 5)];
            [path lineToPoint:NSMakePoint(12, 4)];
            [path curveToPoint:NSMakePoint(10, 2) controlPoint1:NSMakePoint(12, 3) controlPoint2:NSMakePoint(11, 2)];
            [path lineToPoint:NSMakePoint(4, 2)];
            [path curveToPoint:NSMakePoint(2, 4) controlPoint1:NSMakePoint(3, 2) controlPoint2:NSMakePoint(2, 3)];
            [path lineToPoint:NSMakePoint(2, 10)];
            [path curveToPoint:NSMakePoint(4, 12) controlPoint1:NSMakePoint(2, 11) controlPoint2:NSMakePoint(3, 12)];
            [path lineToPoint:NSMakePoint(5, 12)];
        }
        path.lineWidth = 1.4;
        path.lineCapStyle = NSLineCapStyleRound;
        path.lineJoinStyle = NSLineJoinStyleRound;
        [path stroke];
        return YES;
    }];
}

@interface QSRecoverySeedOverlay : QSRecoveryOverlay
@property(nonatomic, strong) QSSeedGrid *grid;
@property(nonatomic, strong) NSButton *seedCopyButton;
@property(nonatomic, strong) NSImage *seedCopyIcon;
@property(nonatomic, strong) NSButton *confirm;
@property(nonatomic, strong) NSImage *eye;
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSeedDialog *)owner config:(NSDictionary *)config;
@end

@implementation QSRecoverySeedOverlay
- (instancetype)initWithParent:(NSWindow *)parent owner:(QSSeedDialog *)owner config:(NSDictionary *)config {
    self = [super initWithParent:parent owner:owner config:config];
    if (!self) return nil;
    self.grid = [[QSSeedGrid alloc] initWithFrame:NSZeroRect];
    [self.body addSubview:self.grid];
    NSMutableArray *letters = [NSMutableArray arrayWithCapacity:55];
    for (NSUInteger index = 0; index < 55; index++) {
        NSTextField *field = [[NSTextField alloc] initWithFrame:NSZeroRect];
        QSSeedVerificationCell *cell = [[QSSeedVerificationCell alloc] initTextCell:@""];
        cell.seedEditor = owner.editor;
        field.cell = cell;
        field.font = [NSFont fontWithName:@"Menlo" size:14];
        field.alignment = NSTextAlignmentCenter;
        field.bezeled = NO;
        field.bordered = NO;
        field.drawsBackground = NO;
        field.wantsLayer = YES;
        field.layer.cornerRadius = 4;
        field.focusRingType = NSFocusRingTypeNone;
        field.editable = NO;
        field.selectable = NO;
        field.target = nil;
        field.action = NULL;
        field.accessibilityLabel = [NSString stringWithFormat:@"Seed letter %lu", (unsigned long)index + 1];
        field.stringValue = @"•";
        [self.grid addSubview:field];
        [letters addObject:field];
    }
    owner.letters = letters;
    owner.mode = QSText(@"", NSZeroRect, 13, QSColor(0xced4da));
    owner.mode.font = [NSFont systemFontOfSize:13 weight:NSFontWeightSemibold];
    owner.error = QSText(@"", NSZeroRect, 12, QSColor(0xffb5b5));
    owner.revealButton = QSTextButton(@"Reveal seed", owner, @selector(reveal:), 13);
    owner.revealButton.imageHugsTitle = YES;
    owner.verifyButton = QSTextButton(@"Verify seed", owner, @selector(verify:), 13);
    self.confirm = QSWorkspacePrimaryButton(@"Done", owner, @selector(accept:));
    self.seedCopyIcon = QSCopyImage(NO, QSColor(0xadb5bd));
    self.seedCopyButton = [NSButton buttonWithImage:self.seedCopyIcon target:owner action:@selector(copySeed:)];
    self.seedCopyButton.bordered = NO;
    self.seedCopyButton.imagePosition = NSImageOnly;
    self.seedCopyButton.accessibilityLabel = @"Copy seed";
    self.seedCopyButton.toolTip = @"Copy seed";
    self.seedCopyButton.hidden = YES;
    for (NSView *view in @[owner.mode, owner.error, owner.revealButton, owner.verifyButton,
        self.confirm, self.seedCopyButton]) {
        [self.body addSubview:view];
    }
    self.eye = [NSImage imageWithSize:NSMakeSize(16, 16) flipped:YES drawingHandler:^BOOL(NSRect rect) {
        (void)rect;
        [QSColor(0xf8f9fa) setStroke];
        NSBezierPath *eye = [NSBezierPath bezierPath];
        [eye moveToPoint:NSMakePoint(1, 8)];
        [eye curveToPoint:NSMakePoint(15, 8) controlPoint1:NSMakePoint(5, 2) controlPoint2:NSMakePoint(11, 2)];
        [eye curveToPoint:NSMakePoint(1, 8) controlPoint1:NSMakePoint(11, 14) controlPoint2:NSMakePoint(5, 14)];
        [eye closePath];
        [eye appendBezierPathWithOvalInRect:NSMakeRect(6, 6, 4, 4)];
        eye.lineWidth = 1.3;
        [eye stroke];
        return YES;
    }];
    self.initialFocus = owner.revealButton;
    return self;
}
- (NSArray<NSView *> *)focusViews {
    QSSeedDialog *dialog = self.owner;
    if (dialog.verificationIndex < dialog.letters.count) {
        return @[self.back, dialog.letters[dialog.verificationIndex], self.confirm, dialog.revealButton, dialog.verifyButton];
    }
    if (dialog.revealed) {
        return @[self.back, self.seedCopyButton, self.confirm, dialog.revealButton, dialog.verifyButton];
    }
    if (dialog.verificationIndex != NSNotFound) {
        return @[self.back, self.confirm, dialog.revealButton, dialog.verifyButton];
    }
    return @[self.back, dialog.revealButton, self.confirm, dialog.verifyButton];
}
- (CGFloat)layoutContentAtY:(CGFloat)y inset:(CGFloat)inset width:(CGFloat)width {
    QSSeedDialog *dialog = self.owner;
    BOOL verifying = dialog.verificationIndex != NSNotFound;
    BOOL concealed = !verifying && !dialog.revealed;
    self.seedCopyButton.hidden = !dialog.revealed;
    if (self.seedCopyButton.hidden) {
        self.seedCopyButton.image = self.seedCopyIcon;
        self.seedCopyButton.toolTip = @"Copy seed";
    }
    dialog.mode.hidden = !verifying;
    dialog.error.hidden = !verifying;
    if (verifying) {
        dialog.mode.frame = NSMakeRect(inset, y, width, 20);
        y += 20;
        CGFloat feedbackHeight = QSTextHeight(@"Type one lowercase letter at a time. Your seed stays hidden.", width, 12);
        dialog.error.frame = NSMakeRect(inset, y, width, feedbackHeight);
        y += feedbackHeight + 8;
    } else {
        self.seedCopyButton.frame = NSMakeRect(inset + width - 28, y - 8, 28, 28);
        y = NSMaxY(self.seedCopyButton.frame) + 4;
    }
    NSUInteger columns = MIN(4, MAX(1, (NSUInteger)(width / 90)));
    NSUInteger groups = dialog.letters.count / 5;
    CGFloat groupWidth = width / columns;
    CGFloat letterStep = MIN(groupWidth / 5, verifying ? 18 : 13);
    CGFloat gridHeight = ((groups + columns - 1) / columns) * QSSeedRowHeight;
    self.grid.frame = NSMakeRect(inset, y, width, gridHeight + 1);
    self.grid.needsDisplay = YES;
    NSColor *letterColor = QSColor(concealed ? 0x5a5e61 : 0xf8f9fa);
    NSColor *letterBackground = verifying ? QSColor(0x14181c) : NSColor.clearColor;
    for (NSUInteger index = 0; index < dialog.letters.count; index++) {
        NSUInteger group = index / 5;
        CGFloat x = (group % columns) * groupWidth + (groupWidth - 5 * letterStep) / 2 + (index % 5) * letterStep;
        CGFloat rowY = (group / columns) * QSSeedRowHeight;
        NSTextField *letter = dialog.letters[index];
        letter.frame = NSMakeRect(x, rowY + 8, letterStep - (verifying ? 1 : 0), 26);
        letter.textColor = letterColor;
        letter.layer.backgroundColor = letterBackground.CGColor;
        letter.layer.borderWidth = verifying ? 1 : 0;
    }
    CGFloat actionsY = y + gridHeight + 18;
    BOOL stackActions = width < 225;
    CGFloat verifyWidth = 78, revealWidth = 76, gap = 12;
    CGFloat doneWidth = stackActions ? width : width - verifyWidth - gap - (concealed ? 0 : revealWidth + gap);
    self.confirm.frame = NSMakeRect(inset, actionsY, doneWidth, 42);
    if (stackActions) actionsY = NSMaxY(self.confirm.frame) + 4;
    dialog.verifyButton.frame = NSMakeRect(inset + width - verifyWidth, actionsY, verifyWidth, 42);

    NSButton *reveal = dialog.revealButton;
    NSString *title = dialog.revealed ? @"Hide seed" : @"Reveal seed";
    reveal.attributedTitle = [[NSAttributedString alloc] initWithString:title attributes:@{
        NSForegroundColorAttributeName: QSColor(concealed ? 0xf8f9fa : 0x9aa4ae), NSFontAttributeName: reveal.font
    }];
    reveal.image = concealed ? self.eye : nil;
    reveal.imagePosition = concealed ? NSImageLeft : NSNoImage;
    reveal.layer.backgroundColor = concealed ? QSColor(0x1f2730).CGColor : NSColor.clearColor.CGColor;
    reveal.layer.borderColor = QSColor(0x3f4750).CGColor;
    reveal.layer.borderWidth = concealed ? 1 : 0;
    reveal.layer.cornerRadius = 18;
    CGFloat pillWidth = MIN(132, width);
    CGFloat revealX = stackActions ? inset : NSMaxX(self.confirm.frame) + gap;
    reveal.frame = concealed ? NSMakeRect(inset + (width - pillWidth) / 2, y + (gridHeight - 36) / 2, pillWidth, 36)
        : NSMakeRect(revealX, actionsY, revealWidth, 42);
    return NSMaxY(dialog.verifyButton.frame);
}
@end

@implementation QSSeedEditor
- (void)mouseDown:(NSEvent *)event {
    [super mouseDown:event];
    [self selectAll:nil];
}
- (void)insertText:(id)value replacementRange:(NSRange)range {
    (void)range;
    [self.owner verifyLetter:[value isKindOfClass:NSAttributedString.class] ? [value string] : value];
}
- (void)paste:(id)sender {
    (void)sender;
    NSString *value = [NSPasteboard.generalPasteboard stringForType:NSPasteboardTypeString];
    if (value) [self.owner verifyLetter:value];
}
- (void)copy:(id)sender { (void)sender; }
- (void)cut:(id)sender { (void)sender; }
- (BOOL)writeSelectionToPasteboard:(NSPasteboard *)pasteboard type:(NSPasteboardType)type {
    (void)pasteboard; (void)type;
    return NO;
}
- (BOOL)writeSelectionToPasteboard:(NSPasteboard *)pasteboard types:(NSArray<NSPasteboardType> *)types {
    (void)pasteboard; (void)types;
    return NO;
}
- (void)deleteBackward:(id)sender { (void)sender; }
- (void)deleteForward:(id)sender { (void)sender; }
- (void)insertNewline:(id)sender { (void)sender; }
@end

// Rust lends fresh protected bytes only while the native cells are populated.
@implementation QSSeedDialog
+ (void)cancelActive:(id)sender {
    (void)sender;
    if ([QSActiveNativeDialog isKindOfClass:self]) [QSActiveNativeDialog cancel:nil];
}
- (void)reveal:(id)sender {
    (void)sender;
    if (self.cancelled || !self.initialSeed) return;
    [self resetVerification];
    self.revealed = !self.revealed;
    for (NSUInteger index = 0; index < self.letters.count; index++) {
        if (self.revealed) {
            unichar letter = self.initialSeed[index];
            self.letters[index].stringValue = [NSString stringWithCharacters:&letter length:1];
        } else {
            self.letters[index].stringValue = @"•";
        }
    }
    [self.overlay resizeSubviewsWithOldSize:self.overlay.bounds.size];
    [self.panel makeFirstResponder:self.revealButton];
}
- (void)copySeed:(NSButton *)sender {
    if (!self.revealed || self.cancelled || !self.initialSeed) return;
    @autoreleasepool {
        NSString *seed = [[NSString alloc] initWithBytes:self.initialSeed length:self.letters.count encoding:NSASCIIStringEncoding];
        NSPasteboard *pasteboard = NSPasteboard.generalPasteboard;
        [pasteboard clearContents];
        if ([pasteboard setString:seed forType:NSPasteboardTypeString]) {
            sender.image = QSCopyImage(YES, QSColor(0x66f6ff));
            sender.toolTip = @"Seed copied";
        } else {
            sender.toolTip = @"Could not copy seed";
            NSBeep();
        }
    }
}
// Checking a backup never changes a saved letter or returns seed bytes.
- (void)resetVerification {
    [self.panel makeFirstResponder:nil];
    self.editor.string = @"";
    self.verificationIndex = NSNotFound;
    for (NSTextField *field in self.letters) {
        field.editable = NO;
        field.selectable = NO;
        field.layer.borderColor = QSColor(0x353b40).CGColor;
    }
    self.mode.stringValue = @"";
    self.error.stringValue = @"";
}
- (void)verify:(id)sender {
    (void)sender;
    if (self.cancelled || !self.initialSeed) return;
    if (self.revealed) [self reveal:nil];
    else [self resetVerification];
    self.verificationIndex = 0;
    self.mode.stringValue = @"Verify your backup · 0 of 55 correct";
    self.error.textColor = QSColor(0xa6b9ce);
    self.error.stringValue = @"Type one lowercase letter at a time. Your seed stays hidden.";
    [self.overlay resizeSubviewsWithOldSize:self.overlay.bounds.size];
    [self focusVerification];
}
- (void)focusVerification {
    NSTextField *field = self.letters[self.verificationIndex];
    field.editable = YES;
    field.selectable = YES;
    field.layer.borderColor = QSColor(0x66f6ff).CGColor;
    [field scrollRectToVisible:field.bounds];
    [field selectText:nil];
}
- (void)verifyLetter:(NSString *)value {
    if (!self.initialSeed || self.verificationIndex >= self.letters.count) return;
    NSTextField *field = self.letters[self.verificationIndex];
    if ((id)self.editor.delegate != field) return;
    BOOL valid = value.length == 1 && [value characterAtIndex:0] >= 'a' && [value characterAtIndex:0] <= 'z';
    if (!valid || [value characterAtIndex:0] != self.initialSeed[self.verificationIndex]) {
        field.layer.borderColor = QSColor(0xff6b6b).CGColor;
        self.error.textColor = QSColor(0xffb5b5);
        self.error.stringValue = valid ? [NSString stringWithFormat:@"Letter %lu does not match. Try again.",
            (unsigned long)self.verificationIndex + 1] : @"Type one lowercase letter a–z at a time.";
        return;
    }
    [self.panel makeFirstResponder:nil];
    self.editor.string = @"";
    field.editable = NO;
    field.selectable = NO;
    field.layer.borderColor = QSColor(0x4ddb9f).CGColor;
    self.verificationIndex++;
    self.mode.stringValue = [NSString stringWithFormat:@"Verify your backup · %lu of 55 correct", (unsigned long)self.verificationIndex];
    if (self.verificationIndex == self.letters.count) {
        self.error.textColor = QSColor(0x82dfbb);
        self.error.stringValue = @"All 55 letters match this account’s recovery seed.";
        [self.panel makeFirstResponder:self.verifyButton];
    } else {
        self.error.textColor = QSColor(0xa6b9ce);
        self.error.stringValue = @"Correct. Type the next letter from your backup.";
        [self focusVerification];
    }
}
- (void)accept:(id)sender {
    (void)sender;
    if (self.cancelled) return;
    self.result = 1;
    [self clearSecret];
    [NSApp stopModal];
}
- (void)clearSecret {
    if (self.overlay.superview) [self.panel makeFirstResponder:nil];
    self.editor.string = @"";
    for (NSTextField *field in self.letters) {
        field.stringValue = @"";
        field.editable = NO;
        field.selectable = NO;
        field.layer.borderColor = QSColor(0x353b40).CGColor;
    }
    [self.editor.undoManager removeAllActions];
    self.initialSeed = NULL;
    self.revealed = NO;
    self.verificationIndex = NSNotFound;
}
- (void)cancel:(id)sender {
    (void)sender;
    self.cancelled = YES;
    [self clearSecret];
    [self.overlay finish];
    if (NSApp.modalWindow == self.panel) [NSApp abortModal];
}

@end

// Authority changes can arrive off-thread while AppKit runs its modal event loop.
void qs_cancel_seed_dialog(void) {
    if ([NSThread isMainThread]) [QSSeedDialog cancelActive:nil];
    else [QSSeedDialog performSelectorOnMainThread:@selector(cancelActive:) withObject:nil waitUntilDone:NO
                                           modes:@[NSModalPanelRunLoopMode, NSDefaultRunLoopMode, NSEventTrackingRunLoopMode]];
}

// Seeds are borrowed bytes; JSON carries only public presentation context.
int qs_seed_dialog(void *parentPointer, const uint8_t *initialSeed, size_t initialLength,
                   const char *publicJSON) {
    if (![NSThread isMainThread] || !parentPointer || !publicJSON ||
        initialLength != 55 || !initialSeed || QSActiveNativeDialog) return -1;
    for (size_t index = 0; index < initialLength; index++) {
        if (initialSeed[index] < 'a' || initialSeed[index] > 'z') return -1;
    }
    @autoreleasepool {
        QSSeedDialog *dialog = [[QSSeedDialog alloc] init];
        NSWindow *parent = (__bridge NSWindow *)parentPointer;
        QSNativeOverlay *overlay = nil;
        @try {
            NSData *data = [NSData dataWithBytes:publicJSON length:strlen(publicJSON)];
            NSDictionary *config = [NSJSONSerialization JSONObjectWithData:data options:0 error:NULL];
            if (![config isKindOfClass:NSDictionary.class]) return -1;
            dialog.panel = parent;
            dialog.verificationIndex = NSNotFound;
            dialog.initialSeed = initialSeed;
            dialog.editor = [[QSSeedEditor alloc] init];
            dialog.editor.fieldEditor = YES;
            dialog.editor.owner = dialog;
            dialog.editor.allowsUndo = NO;
            dialog.editor.automaticTextCompletionEnabled = NO;
            dialog.editor.automaticSpellingCorrectionEnabled = NO;
            dialog.editor.automaticTextReplacementEnabled = NO;
            dialog.editor.automaticQuoteSubstitutionEnabled = NO;
            dialog.editor.automaticDashSubstitutionEnabled = NO;
            dialog.editor.continuousSpellCheckingEnabled = NO;
            if (@available(macOS 14.0, *)) dialog.editor.inlinePredictionType = NSTextInputTraitTypeNo;
            overlay = [[QSRecoverySeedOverlay alloc] initWithParent:parent owner:dialog config:config];
            if (!overlay) return -1;
            dialog.overlay = overlay;
            QSActiveNativeDialog = dialog;
            [overlay begin];
            if (!dialog.cancelled) [NSApp runModalForWindow:parent];
        } @catch (NSException *exception) {
            dialog.result = -1;
        } @finally {
            QSActiveNativeDialog = nil;
            [dialog clearSecret];
            dialog.editor.owner = nil;
            [overlay finish];
        }
        return dialog.result;
    }
}
