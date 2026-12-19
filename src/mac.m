#import <AppKit/AppKit.h>

bool strata_icon(const char *key, uint8_t *pixels, int side) {
    @autoreleasepool {
        NSString *name = [NSString stringWithUTF8String:key];
        NSImage *image = [NSImage imageWithSystemSymbolName:name accessibilityDescription:nil];
        if (!image) return false;
        CGColorSpaceRef space = CGColorSpaceCreateDeviceRGB();
        CGContextRef bitmap = CGBitmapContextCreate(pixels, side, side, 8, side * 4, space,
            kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little);
        CGColorSpaceRelease(space);
        if (!bitmap) return false;
        [NSGraphicsContext saveGraphicsState];
        NSGraphicsContext.currentContext = [NSGraphicsContext graphicsContextWithCGContext:bitmap flipped:NO];
        NSSize size = image.size;
        CGFloat scale = side / MAX(size.width, size.height);
        NSRect rect = NSMakeRect((side - size.width * scale) / 2, (side - size.height * scale) / 2,
                                 size.width * scale, size.height * scale);
        [image drawInRect:rect fromRect:NSZeroRect operation:NSCompositingOperationCopy fraction:1];
        [NSGraphicsContext restoreGraphicsState];
        CGContextRelease(bitmap);
        return true;
    }
}

// GPUI draws into a single Metal view. Keep stable VoiceOver elements for the visible readings.
void strata_readout(const char *value, double x, double y, double width, double height) {
    static NSMutableArray *items;
    static NSUInteger next;
    NSView *view = (NSApp.mainWindow ?: NSApp.windows.firstObject).contentView;
    if (!view) return;
    if (!items) {
        items = [NSMutableArray array];
        view.accessibilityElement = YES;
        view.accessibilityRole = NSAccessibilityGroupRole;
        view.accessibilityLabel = @"Storage";
        view.accessibilityHelp = @"Command O chooses drives. Command R scans again. Command F filters. Use arrow keys to select and navigate. Command Shift R reveals the selection in Finder.";
    }
    if (!value) {
        if (items.count > next) [items removeObjectsInRange:NSMakeRange(next, items.count - next)];
        if (view.accessibilityChildren.count != next) view.accessibilityChildren = items.copy;
        next = 0;
        return;
    }
    if (items.count == next) {
        [items addObject:[NSAccessibilityElement accessibilityElementWithRole:NSAccessibilityStaticTextRole
                                        frame:NSZeroRect label:nil parent:view]];
    }
    NSAccessibilityElement *item = items[next++];
    item.accessibilityFrameInParentSpace = NSMakeRect(x, NSHeight(view.bounds) - y - height, width, height);
    item.accessibilityValue = [NSString stringWithUTF8String:value];
}

bool reduce_motion(void) {
    return NSWorkspace.sharedWorkspace.accessibilityDisplayShouldReduceMotion;
}

#include <sys/attr.h>
#include <unistd.h>
// Exclusive allocation is expensive. Request it only for large files.
uint64_t private_bytes(const char *path) {
    struct attrlist attrs = { .bitmapcount=ATTR_BIT_MAP_COUNT,
        .commonattr=ATTR_CMN_RETURNED_ATTRS, .forkattr=ATTR_CMNEXT_PRIVATESIZE };
    struct { uint32_t length; attribute_set_t valid; uint64_t bytes; } result = {0};
    if (getattrlist(path, &attrs, &result, sizeof result, FSOPT_ATTR_CMN_EXTENDED | FSOPT_NOFOLLOW_ANY)
        || !(result.valid.forkattr & ATTR_CMNEXT_PRIVATESIZE)) return UINT64_MAX;
    return result.bytes;
}

// A zero generation (including an mmap writer) cannot validate a previous digest.
uint32_t file_generation(int fd) {
    struct attrlist attrs = { .bitmapcount = ATTR_BIT_MAP_COUNT,
        .commonattr = ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_GEN_COUNT };
    struct { uint32_t length; attribute_set_t valid; uint32_t generation; } result = {0};
    if (fgetattrlist(fd, &attrs, &result, sizeof result, FSOPT_ATTR_CMN_EXTENDED)
        || !(result.valid.commonattr & ATTR_CMN_GEN_COUNT)) return 0;
    return result.generation;
}
